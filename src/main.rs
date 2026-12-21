use std::{
    io::{BufWriter, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
};

use clap::{Parser, Subcommand};
use image_gallery::{api::AppState, db::Db, filter, gallery::Gallery};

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
    #[arg(long)]
    cache: Option<PathBuf>,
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

    /// Only images with at least one like
    #[arg(long)]
    liked: bool,

    /// Only images with no likes
    #[arg(long, visible_alias = "unliked", conflicts_with = "liked")]
    not_liked: bool,

    /// Minimum number of likes
    #[arg(long, value_name = "N")]
    min_likes: Option<u64>,

    /// Maximum number of likes
    #[arg(long, value_name = "N")]
    max_likes: Option<u64>,

    /// Filter expression: #tag /path @name (a leading - negates a term)
    #[arg(long, short = 's', value_name = "QUERY", allow_hyphen_values = true)]
    search: Option<String>,

    /// Print absolute paths instead of workspace-relative ones
    #[arg(long)]
    absolute: bool,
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

    let cache_dir = serve
        .cache
        .unwrap_or_else(|| std::env::temp_dir().join("image-gallery-thumbs"));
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

/// Print one matching path per line, ready for pipes.
fn print_matches(args: Find) -> Result<(), Box<dyn std::error::Error>> {
    let workspace = resolve_workspace(args.common.workspace)?;
    let db_path = args
        .common
        .db
        .unwrap_or_else(|| PathBuf::from("gallery.json"));
    let db = open_db(&db_path)?;
    let gallery = Gallery::with_depth(
        workspace,
        std::env::temp_dir().join("image-gallery-thumbs"),
        args.common.depth,
    )?;
    let entries = db.snapshot();
    let terms = args
        .search
        .as_deref()
        .map(filter::parse)
        .unwrap_or_default();

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    for image in gallery.list() {
        let entry = entries.images.get(&image.id).cloned().unwrap_or_default();
        if args.liked && entry.likes == 0 {
            continue;
        }
        if args.not_liked && entry.likes > 0 {
            continue;
        }
        if args.min_likes.is_some_and(|min| entry.likes < min) {
            continue;
        }
        if args.max_likes.is_some_and(|max| entry.likes > max) {
            continue;
        }
        if !terms.is_empty() {
            let path = image.path();
            let target = filter::Target {
                name: &image.name,
                path: &path,
                tags: &entry.tags,
            };
            if !filter::matches(&terms, &target) {
                continue;
            }
        }
        let path = if args.absolute {
            gallery.root().join(&image.id)
        } else {
            PathBuf::from(&image.id)
        };
        writeln!(out, "{}", path.display())?;
    }
    out.flush()?;
    Ok(())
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
