use std::process::Command;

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
    assert_eq!(with(&["--min-likes", "2"]), "a.jpg\n");
    assert_eq!(with(&["--max-likes", "1"]), "b.png\nnature/c.png\n");
    assert_eq!(with(&["--search", "#water"]), "b.png\n");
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
