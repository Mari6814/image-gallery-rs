use std::{
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

use image_gallery::db::Db;

fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("nature")).unwrap();
    let image = image::RgbImage::from_pixel(4, 3, image::Rgb([30, 60, 90]));
    image.save(root.join("a.jpg")).unwrap();
    image.save(root.join("b.png")).unwrap();
    image.save(root.join("nature/c.png")).unwrap();

    let db_path = root.join("gallery.json");
    let db = Db::open(db_path.clone()).unwrap();
    db.like("a.jpg").unwrap();
    db.like("a.jpg").unwrap();
    db.like("nature/c.png").unwrap();
    db.add_tag("b.png", "water").unwrap();
    db.unlike("b.png").unwrap();
    (dir, db_path)
}

fn run(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_image-gallery"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run_with_input(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_image-gallery"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn saved(db_path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(db_path).unwrap()).unwrap()
}

#[test]
fn find_filters_by_likes_and_search() {
    let (dir, db_path) = setup();
    let workspace = dir.path().to_str().unwrap();
    let db = db_path.to_str().unwrap();
    let base = ["find", workspace, "--db", db];

    let all = run(&base);
    assert_eq!(all, "a.jpg\nb.png\nnature/c.png\n");

    let with = |extra: &[&str]| {
        let mut args: Vec<&str> = base.to_vec();
        args.extend_from_slice(extra);
        run(&args)
    };

    assert_eq!(with(&["--liked"]), "a.jpg\nnature/c.png\n");
    assert_eq!(with(&["--not-liked"]), "b.png\n");
    assert_eq!(with(&["--disliked"]), "b.png\n");
    assert_eq!(with(&["--min-likes", "-1"]), "a.jpg\nb.png\nnature/c.png\n");
    assert_eq!(with(&["--min-likes", "2"]), "a.jpg\n");
    assert_eq!(with(&["--max-likes", "1"]), "b.png\nnature/c.png\n");
    assert_eq!(with(&["--search", "#water"]), "b.png\n");
    assert_eq!(with(&["--search", "#liked"]), "a.jpg\nnature/c.png\n");
    assert_eq!(with(&["--search", "#disliked"]), "b.png\n");
    assert_eq!(with(&["--search", "/nature"]), "nature/c.png\n");
    assert_eq!(with(&["--search", "@a"]), "a.jpg\n");
    assert_eq!(with(&["--search", "-@a"]), "b.png\nnature/c.png\n");
    assert_eq!(with(&["--liked", "--search", "-@c"]), "a.jpg\n");

    let absolute = with(&["--absolute"]);
    assert!(
        absolute.starts_with(workspace),
        "absolute paths: {absolute}"
    );
    assert_eq!(absolute.lines().count(), 3);
}

#[test]
fn find_chains_actions_and_updates_the_database() {
    let (dir, db_path) = setup();
    let workspace = dir.path().to_str().unwrap();
    let db = db_path.to_str().unwrap();
    let moved = dir.path().join("moved");
    std::fs::create_dir(&moved).unwrap();
    let moved = moved.to_str().unwrap();

    // Dry run prints the plan and touches nothing.
    let out = run(&[
        "find",
        workspace,
        "--db",
        db,
        "--search",
        "@a",
        "--rename",
        "z.jpg",
        "--dry-run",
    ]);
    assert_eq!(out, "a.jpg -> z.jpg\n");
    assert!(dir.path().join("a.jpg").exists());
    assert!(saved(&db_path)["images"]["a.jpg"].is_object());

    // Interactive "no" keeps the file.
    let output = run_with_input(
        &[
            "find",
            workspace,
            "--db",
            db,
            "--search",
            "@a",
            "--rename",
            "z.jpg",
            "--interactive",
        ],
        b"n\n",
    );
    assert!(output.status.success());
    assert!(dir.path().join("a.jpg").exists());

    // "yes" renames the file and moves its database entry.
    let output = run_with_input(
        &[
            "find",
            workspace,
            "--db",
            db,
            "--search",
            "@a",
            "--rename",
            "z.jpg",
            "--interactive",
        ],
        b"y\n",
    );
    assert!(output.status.success());
    assert!(output.stdout.is_empty(), "quiet unless --verbose");
    assert!(dir.path().join("z.jpg").exists());
    assert!(!dir.path().join("a.jpg").exists());
    let database = saved(&db_path);
    assert_eq!(database["images"]["z.jpg"]["likes"], 2);
    assert!(database["images"]["a.jpg"].is_null());

    // Move into a directory, with verbose output.
    let out = run(&[
        "find",
        workspace,
        "--db",
        db,
        "--search",
        "@c",
        "--mv",
        moved,
        "--verbose",
    ]);
    assert_eq!(out, "nature/c.png -> moved/c.png\n");
    assert!(dir.path().join("moved/c.png").exists());
    assert_eq!(saved(&db_path)["images"]["moved/c.png"]["likes"], 1);

    // rm honours --dry-run ...
    run(&[
        "find",
        workspace,
        "--db",
        db,
        "--search",
        "@b",
        "--rm",
        "--dry-run",
    ]);
    assert!(dir.path().join("b.png").exists());
    assert!(saved(&db_path)["images"]["b.png"].is_object());

    // ... and removes both the file and its entry when confirmed.
    let output = run_with_input(
        &[
            "find",
            workspace,
            "--db",
            db,
            "--search",
            "@b",
            "--rm",
            "--interactive",
        ],
        b"y\n",
    );
    assert!(output.status.success());
    assert!(!dir.path().join("b.png").exists());
    assert!(saved(&db_path)["images"]["b.png"].is_null());
}

#[test]
fn mv_to_a_directory_refuses_name_collisions() {
    let (dir, db_path) = setup();
    std::fs::create_dir_all(dir.path().join("other")).unwrap();
    std::fs::copy(dir.path().join("b.png"), dir.path().join("other/b.png")).unwrap();
    let moved = dir.path().join("moved");
    std::fs::create_dir(&moved).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_image-gallery"))
        .args([
            "find",
            dir.path().to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
            "--search",
            "@b",
            "--mv",
            moved.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("overwrite"));
    assert!(dir.path().join("b.png").exists());
    assert!(dir.path().join("other/b.png").exists());
}

#[test]
fn rename_requires_a_single_match() {
    let (dir, db_path) = setup();
    let output = Command::new(env!("CARGO_BIN_EXE_image-gallery"))
        .args([
            "find",
            dir.path().to_str().unwrap(),
            "--db",
            db_path.to_str().unwrap(),
            "--rename",
            "only.jpg",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("exactly one"));
}
