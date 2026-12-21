use std::{
    io::{BufWriter, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
};

use clap::{Parser, Subcommand};
use image_gallery::{
    api::AppState,
    db::Db,
    filter,
    gallery::{Gallery, ImageEntry, is_image_path},
};

/// A tiny self-hosted image gallery.
#[derive(Debug, Parser)]
#[command(name = "image-gallery", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    #[command(flatten)]
    common: Common,

    #[command(flatten)]
    serve: Serve,
}

#[derive(Debug, clap::Args)]
struct Common {
    /// Workspace directory containing images (defaults to the current directory)
    workspace: Option<PathBuf>,

    /// JSON database file (defaults to ./gallery.json)
    #[arg(long, visible_alias = "config")]
    db: Option<PathBuf>,

    /// How many directory levels below the workspace to scan
    #[arg(long, default_value_t = 3)]
    depth: usize,
}

#[derive(Debug, clap::Args)]
struct Serve {
    /// Address to listen on, e.g. 127.0.0.1:8080 or just 8080
    #[arg(long, default_value = "127.0.0.1:8080")]
    addr: String,

    /// Directory used to cache generated thumbnails
    #[arg(long, default_value_os_t = default_cache_dir())]
    cache: PathBuf,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Print image paths matching like/search filters and exit
    Find(Find),
}

#[derive(Debug, clap::Args)]
struct Find {
    #[command(flatten)]
    common: Common,

    /// Only images with a positive like count
    #[arg(long)]
    liked: bool,

    /// Only images that are not liked (zero or negative)
    #[arg(long, visible_alias = "unliked", conflicts_with = "liked")]
    not_liked: bool,

    /// Only disliked images (negative like count)
    #[arg(long, conflicts_with = "liked")]
    disliked: bool,

    /// Minimum number of likes
    #[arg(long, value_name = "N", allow_hyphen_values = true)]
    min_likes: Option<i64>,

    /// Maximum number of likes
    #[arg(long, value_name = "N", allow_hyphen_values = true)]
    max_likes: Option<i64>,

    /// Filter expression: #tag /path @name (a leading - negates a term)
    #[arg(long, short = 's', value_name = "QUERY", allow_hyphen_values = true)]
    search: Option<String>,

    /// Print absolute paths instead of workspace-relative ones
    #[arg(long)]
    absolute: bool,

    /// Delete every matching image (and its database entry)
    #[arg(long, group = "action")]
    rm: bool,

    /// Move every matching image to DEST (a directory, or a file path for one match)
    #[arg(long, value_name = "DEST", group = "action")]
    mv: Option<PathBuf>,

    /// Rename a single matching image within its directory
    #[arg(long, value_name = "NAME", group = "action")]
    rename: Option<String>,

    /// Show each operation
    #[arg(long, short = 'v')]
    verbose: bool,

    /// Ask before touching each image
    #[arg(long, short = 'i')]
    interactive: bool,

    /// Show what would happen without changing anything
    #[arg(long, short = 'n')]
    dry_run: bool,
}

#[derive(Debug)]
enum Action {
    Remove,
    Move(PathBuf),
    Rename(String),
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Cli {
        command,
        common,
        serve,
    } = Cli::parse();
    match command {
        Some(Command::Find(find)) => print_matches(find),
        None => run_server(common, serve).await,
    }
}

async fn run_server(common: Common, serve: Serve) -> Result<(), Box<dyn std::error::Error>> {
    let workspace = resolve_workspace(common.workspace)?;
    let db_path = common.db.unwrap_or_else(|| PathBuf::from("gallery.json"));
    let db = open_db(&db_path)?;

    let cache_dir = serve.cache;
    std::fs::create_dir_all(&cache_dir)?;

    let gallery = Gallery::with_depth(workspace, cache_dir, common.depth)?;
    let state = AppState::new(gallery, db);

    let addr = if serve.addr.contains(':') {
        serve.addr.clone()
    } else {
        format!("127.0.0.1:{}", serve.addr)
    };
    let addr: SocketAddr = addr
        .parse()
        .map_err(|err| format!("invalid address {}: {err}", serve.addr))?;

    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!(
        "image-gallery: serving {} on http://{} (database: {})",
        state.gallery.root().display(),
        listener.local_addr()?,
        db_path.display()
    );

    axum::serve(listener, image_gallery::api::router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

/// Print matching paths, or apply one chained action to each match.
fn print_matches(args: Find) -> Result<(), Box<dyn std::error::Error>> {
    let workspace = resolve_workspace(args.common.workspace)?;
    let db_path = args
        .common
        .db
        .unwrap_or_else(|| PathBuf::from("gallery.json"));
    let db = open_db(&db_path)?;
    let gallery = Gallery::with_depth(workspace, default_cache_dir(), args.common.depth)?;
    let entries = db.snapshot();
    let terms = args
        .search
        .as_deref()
        .map(filter::parse)
        .unwrap_or_default();

    let matches: Vec<ImageEntry> = gallery
        .list()
        .into_iter()
        .filter(|image| {
            let entry = entries.images.get(&image.id).cloned().unwrap_or_default();
            if args.liked && entry.likes <= 0 {
                return false;
            }
            if args.not_liked && entry.likes > 0 {
                return false;
            }
            if args.disliked && entry.likes >= 0 {
                return false;
            }
            if args.min_likes.is_some_and(|min| entry.likes < min) {
                return false;
            }
            if args.max_likes.is_some_and(|max| entry.likes > max) {
                return false;
            }
            if terms.is_empty() {
                return true;
            }
            let path = image.path();
            let target = filter::Target {
                name: &image.name,
                path: &path,
                tags: &entry.tags,
                likes: entry.likes,
            };
            filter::matches(&terms, &target)
        })
        .collect();

    let action = if args.rm {
        Some(Action::Remove)
    } else if let Some(dest) = args.mv {
        Some(Action::Move(dest))
    } else if let Some(name) = args.rename {
        Some(Action::Rename(name))
    } else {
        None
    };

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    let Some(action) = action else {
        for image in &matches {
            let path = if args.absolute {
                gallery.root().join(&image.id)
            } else {
                PathBuf::from(&image.id)
            };
            writeln!(out, "{}", path.display())?;
        }
        out.flush()?;
        return Ok(());
    };

    if matches.is_empty() {
        return Ok(());
    }
    validate_action(&action, &matches)?;

    let mut accept_all = false;
    let mut failures = 0;
    for image in &matches {
        let plan = match plan_action(&action, image, &gallery) {
            Ok(plan) => plan,
            Err(err) => {
                eprintln!("{}: {err}", image.id);
                failures += 1;
                continue;
            }
        };

        if args.interactive && !accept_all {
            match confirm(&plan, &gallery)? {
                Decision::Yes => {}
                Decision::All => accept_all = true,
                Decision::No => continue,
                Decision::Quit => break,
            }
        }

        if args.verbose || args.dry_run {
            writeln!(out, "{}", plan.describe(&gallery))?;
            out.flush()?;
        }

        if args.dry_run {
            continue;
        }

        if let Err(err) = plan.apply(&gallery, &db) {
            eprintln!("{}: {err}", image.id);
            failures += 1;
        }
    }
    out.flush()?;

    if failures > 0 {
        return Err(format!("{failures} operation(s) failed").into());
    }
    Ok(())
}

#[derive(Debug)]
enum Plan {
    Remove {
        id: String,
        source: PathBuf,
    },
    Move {
        id: String,
        source: PathBuf,
        target: PathBuf,
    },
}

impl Plan {
    fn describe(&self, gallery: &Gallery) -> String {
        match self {
            Plan::Remove { source, .. } => {
                format!("rm {}", display_path(source, gallery, false))
            }
            Plan::Move { source, target, .. } => format!(
                "{} -> {}",
                display_path(source, gallery, false),
                display_path(target, gallery, false)
            ),
        }
    }

    fn apply(self, gallery: &Gallery, db: &Db) -> Result<(), Box<dyn std::error::Error>> {
        match self {
            Plan::Remove { id, source } => {
                std::fs::remove_file(&source)?;
                db.remove(&id)?;
            }
            Plan::Move { id, source, target } => {
                std::fs::rename(&source, &target)?;
                let target = std::fs::canonicalize(&target)?;
                match relative_image_id(&target, gallery) {
                    Some(new_id) => db.move_entry(&id, &new_id)?,
                    None => db.remove(&id)?,
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Yes,
    No,
    All,
    Quit,
}

fn validate_action(
    action: &Action,
    matches: &[ImageEntry],
) -> Result<(), Box<dyn std::error::Error>> {
    match action {
        Action::Rename(name) => {
            if matches.len() != 1 {
                return Err("--rename needs exactly one matching image".into());
            }
            let path = Path::new(name);
            if name.is_empty() || path.file_name().is_none() || path.components().count() != 1 {
                return Err("--rename takes a plain file name (use --mv to move)".into());
            }
        }
        Action::Move(dest) => {
            if !dest.is_dir() && matches.len() != 1 {
                return Err(
                    "--mv to a file path needs exactly one match; use a directory to move many"
                        .into(),
                );
            }
            if dest.is_dir() {
                let mut targets = std::collections::HashSet::new();
                for image in matches {
                    let target = dest.join(&image.name);
                    if !targets.insert(target.clone()) {
                        return Err(format!(
                            "--mv would overwrite {} (two matches share a file name); rename or move them separately",
                            target.display()
                        )
                        .into());
                    }
                }
            }
        }
        Action::Remove => {}
    }
    Ok(())
}

fn plan_action(
    action: &Action,
    image: &ImageEntry,
    gallery: &Gallery,
) -> Result<Plan, Box<dyn std::error::Error>> {
    let source = gallery.root().join(&image.id);
    match action {
        Action::Remove => Ok(Plan::Remove {
            id: image.id.clone(),
            source,
        }),
        Action::Move(dest) => {
            let target = if dest.is_dir() {
                dest.join(&image.name)
            } else {
                dest.clone()
            };
            check_parent(&target)?;
            Ok(Plan::Move {
                id: image.id.clone(),
                source,
                target,
            })
        }
        Action::Rename(name) => {
            let target = source.parent().unwrap_or_else(|| Path::new(".")).join(name);
            check_parent(&target)?;
            Ok(Plan::Move {
                id: image.id.clone(),
                source,
                target,
            })
        }
    }
}

fn check_parent(target: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            return Err(
                format!("destination directory does not exist: {}", parent.display()).into(),
            );
        }
    }
    Ok(())
}

fn confirm(plan: &Plan, gallery: &Gallery) -> Result<Decision, Box<dyn std::error::Error>> {
    eprint!("{}? [y/N/a/q] ", plan.describe(gallery));
    std::io::stderr().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(match line.trim().to_lowercase().as_str() {
        "y" | "yes" => Decision::Yes,
        "a" | "all" => Decision::All,
        "q" | "quit" => Decision::Quit,
        _ => Decision::No,
    })
}

fn display_path(path: &Path, gallery: &Gallery, absolute: bool) -> String {
    if absolute {
        return path.display().to_string();
    }
    path.strip_prefix(gallery.root())
        .unwrap_or(path)
        .display()
        .to_string()
}

/// Workspace-relative id for a file, or None when it is no longer a gallery
/// image (outside the workspace, or no longer an image extension).
fn relative_image_id(path: &Path, gallery: &Gallery) -> Option<String> {
    let relative = path.strip_prefix(gallery.root()).ok()?;
    if !is_image_path(relative) {
        return None;
    }
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn default_cache_dir() -> PathBuf {
    std::env::temp_dir().join("image-gallery-thumbs")
}

fn resolve_workspace(input: Option<PathBuf>) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let workspace = match input {
        Some(path) => path,
        None => std::env::current_dir()?,
    };
    let workspace = std::fs::canonicalize(&workspace)
        .map_err(|err| format!("workspace {}: {err}", workspace.display()))?;
    if !workspace.is_dir() {
        return Err(format!("workspace is not a directory: {}", workspace.display()).into());
    }
    Ok(workspace)
}

fn open_db(path: &Path) -> Result<Db, Box<dyn std::error::Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)?;
    }
    Ok(Db::open(path.to_path_buf())?)
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    println!("\nimage-gallery: bye");
}
