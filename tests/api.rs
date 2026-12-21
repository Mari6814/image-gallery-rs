use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use http_body_util::BodyExt;
use image_gallery::{
    api::{AppState, router},
    db::Db,
    gallery::Gallery,
};
use tower::ServiceExt;

struct Fixture {
    dir: tempfile::TempDir,
    app: Router,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("nature")).unwrap();
    let image = image::RgbImage::from_fn(16, 10, |x, y| {
        image::Rgb([(x * 12) as u8, (y * 20) as u8, 90])
    });
    image.save(root.join("nature/lake.png")).unwrap();
    image.save(root.join("beach.jpg")).unwrap();
    std::fs::write(root.join("notes.txt"), "not an image").unwrap();

    let gallery = Gallery::new(root.to_path_buf(), root.join(".cache")).unwrap();
    let db = Db::open(root.join("gallery.json")).unwrap();
    Fixture {
        app: router(AppState::new(gallery, db)),
        dir,
    }
}

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    json: Option<&str>,
) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match json {
        Some(json) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(json.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (status, headers, bytes)
}

fn json(bytes: &[u8]) -> serde_json::Value {
    serde_json::from_slice(bytes).unwrap()
}

#[tokio::test]
async fn overview_is_chunked_and_sorted() {
    let fixture = fixture();
    let app = fixture.app;

    let (status, _, body) = call(
        &app,
        "GET",
        "/api/overview?offset=0&limit=1&sort=name",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let page = json(&body);
    assert_eq!(page["total"], 2);
    assert_eq!(page["images"].as_array().unwrap().len(), 1);
    assert_eq!(page["images"][0]["id"], "beach.jpg");
    assert_eq!(page["images"][0]["dir"], "");
    assert_eq!(page["images"][0]["path"], "beach.jpg");
    assert_eq!(
        page["workspace"],
        fixture
            .dir
            .path()
            .canonicalize()
            .unwrap()
            .display()
            .to_string()
    );

    let (_, _, body) = call(
        &app,
        "GET",
        "/api/overview?offset=1&limit=5&sort=name",
        None,
    )
    .await;
    let page = json(&body);
    assert_eq!(page["images"].as_array().unwrap().len(), 1);
    assert_eq!(page["images"][0]["id"], "nature/lake.png");
    assert_eq!(page["images"][0]["dir"], "nature");

    // The default sort is newest-first by file modification time.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(fixture.dir.path().join("beach.jpg"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    let (_, _, default_body) = call(&app, "GET", "/api/overview?limit=5", None).await;
    let (_, _, new_body) = call(&app, "GET", "/api/overview?limit=5&sort=new", None).await;
    assert_eq!(json(&default_body)["sort"], "new");
    assert_eq!(json(&default_body)["images"], json(&new_body)["images"]);
    assert_eq!(json(&default_body)["images"][0]["id"], "nature/lake.png");

    // Likes are priorities: the liked image moves to the front.
    call(&app, "POST", "/api/like?id=nature/lake.png", None).await;
    let (_, _, body) = call(&app, "GET", "/api/overview?sort=likes", None).await;
    let page = json(&body);
    assert_eq!(page["images"][0]["id"], "nature/lake.png");
    assert_eq!(page["images"][0]["likes"], 1);
}

#[tokio::test]
async fn likes_accumulate_and_tags_round_trip() {
    let fixture = fixture();
    let app = fixture.app;
    let id = "nature/lake.png";

    for expected in 1..=3 {
        let (status, _, body) = call(&app, "POST", &format!("/api/like?id={id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["likes"], expected);
    }

    // The broken-heart endpoint removes likes and may go negative.
    for expected in [2, 1, 0, -1] {
        let (status, _, body) = call(&app, "POST", &format!("/api/unlike?id={id}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(json(&body)["likes"], expected);
    }
    call(&app, "POST", &format!("/api/like?id={id}"), None).await;
    call(&app, "POST", &format!("/api/like?id={id}"), None).await;

    let (_, _, body) = call(&app, "GET", &format!("/api/image?id={id}"), None).await;
    let detail = json(&body);
    assert_eq!(detail["likes"], 1);
    assert_eq!(detail["name"], "lake.png");
    assert_eq!(detail["dir"], "nature");

    let (status, _, body) = call(
        &app,
        "POST",
        &format!("/api/tags?id={id}"),
        Some(r#"{"tag":"cat"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["tags"], serde_json::json!(["cat"]));

    let (_, _, body) = call(
        &app,
        "POST",
        &format!("/api/tags?id={id}"),
        Some(r#"{"tag":"cute"}"#),
    )
    .await;
    assert_eq!(json(&body)["tags"], serde_json::json!(["cat", "cute"]));

    let (status, _, body) = call(&app, "DELETE", &format!("/api/tags?id={id}&tag=cat"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["tags"], serde_json::json!(["cute"]));

    // Everything is in the single JSON database.
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture.dir.path().join("gallery.json")).unwrap())
            .unwrap();
    assert_eq!(saved["images"][id]["likes"], 1);
    assert_eq!(saved["images"][id]["tags"], serde_json::json!(["cute"]));

    // Unknown images are rejected.
    let (status, _, _) = call(&app, "POST", "/api/like?id=missing.png", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn filters_by_tag_location_and_name() {
    let fixture = fixture();
    let app = fixture.app;
    call(
        &app,
        "POST",
        "/api/tags?id=nature/lake.png",
        Some(r#"{"tag":"water"}"#),
    )
    .await;
    call(
        &app,
        "POST",
        "/api/tags?id=beach.jpg",
        Some(r#"{"tag":"sand"}"#),
    )
    .await;

    let ids = |body: &[u8]| -> Vec<String> {
        json(body)["images"]
            .as_array()
            .unwrap()
            .iter()
            .map(|image| image["id"].as_str().unwrap().to_string())
            .collect()
    };

    let cases = [
        ("q=%23water", vec!["nature/lake.png"]),
        ("q=-%23water", vec!["beach.jpg"]),
        ("q=%2Fnature", vec!["nature/lake.png"]),
        ("q=%40beach", vec!["beach.jpg"]),
        ("q=lake", vec!["nature/lake.png"]),
        ("q=water", vec!["nature/lake.png"]),
        ("q=nature", vec!["nature/lake.png"]),
        ("q=%23water%20%2Fnature", vec!["nature/lake.png"]),
        ("q=%23water%20%23sand", vec![]),
        ("q=%23water%20beach", vec![]),
    ];
    for (query, expected) in cases {
        let (status, _, body) = call(&app, "GET", &format!("/api/overview?{query}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(ids(&body), expected, "filter {query}");
    }

    // #liked / #disliked are implied by the like counter.
    call(&app, "POST", "/api/like?id=beach.jpg", None).await;
    let (_, _, body) = call(&app, "GET", "/api/overview?q=%23liked", None).await;
    assert_eq!(ids(&body), vec!["beach.jpg"]);
    call(&app, "POST", "/api/unlike?id=beach.jpg", None).await;
    call(&app, "POST", "/api/unlike?id=beach.jpg", None).await;
    let (_, _, body) = call(&app, "GET", "/api/overview?q=%23disliked", None).await;
    assert_eq!(ids(&body), vec!["beach.jpg"]);
}

#[tokio::test]
async fn bulk_tags_update_every_selected_image() {
    let fixture = fixture();
    let app = fixture.app;
    let (status, _, body) = call(
        &app,
        "POST",
        "/api/tags/bulk",
        Some(r#"{"ids":["beach.jpg","nature/lake.png"],"tag":"trip"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json(&body)["updated"], 2);

    for id in ["beach.jpg", "nature/lake.png"] {
        let (_, _, body) = call(&app, "GET", &format!("/api/image?id={id}"), None).await;
        assert_eq!(json(&body)["tags"], serde_json::json!(["trip"]));
    }

    let (status, _, _) = call(
        &app,
        "POST",
        "/api/tags/bulk",
        Some(r#"{"ids":["missing.jpg"],"tag":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/tags/bulk",
        Some(r#"{"ids":[],"tag":"x"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn image_routes_reject_traversal_and_symlink_escapes() {
    let fixture = fixture();
    let app = fixture.app;

    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.jpg");
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]))
            .save(&secret)
            .unwrap();
        std::os::unix::fs::symlink(&secret, fixture.dir.path().join("escape.jpg")).unwrap();
        let (status, _, _) = call(&app, "GET", "/img/escape.jpg", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    for uri in [
        "/img/..%2F..%2Fetc%2Fpasswd",
        "/img/%2e%2e%2f%2e%2e%2fetc%2fpasswd",
        "/img/nature%2F..%2F..%2Fetc%2Fpasswd",
        "/img/%252e%252e%252fetc%252fpasswd",
        "/img/%00.png",
        "/img//etc/passwd",
        "/img/%5C..%5C..%5Cetc%5Cpasswd",
        "/img/notes.txt",
        "/thumb/..%2F..%2Fetc%2Fpasswd",
        "/thumb/%2e%2e%2fbeach.jpg",
    ] {
        let (status, _, _) = call(&app, "GET", uri, None).await;
        assert!(
            status == StatusCode::NOT_FOUND || status == StatusCode::BAD_REQUEST,
            "{uri} should be rejected, got {status}"
        );
    }

    // The legitimate nested path still works.
    let (status, _, _) = call(&app, "GET", "/img/nature/lake.png", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn images_and_thumbnails_are_served() {
    let fixture = fixture();
    let app = fixture.app;

    let (status, headers, body) = call(&app, "GET", "/img/nature/lake.png", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(&body[..4], b"\x89PNG");

    let (status, headers, body) = call(&app, "GET", "/thumb/nature/lake.png?w=64", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "image/jpeg");
    assert_eq!(&body[..2], &[0xff, 0xd8]);

    // ETag revalidation.
    let (_, headers, _) = call(&app, "GET", "/img/beach.jpg", None).await;
    let etag = headers[header::ETAG].to_str().unwrap().to_string();
    let request = Request::builder()
        .uri("/img/beach.jpg")
        .header(header::IF_NONE_MATCH, etag)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

    // Only images inside the workspace are reachable.
    let (status, _, _) = call(&app, "GET", "/img/notes.txt", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "GET", "/img/..%2F..%2Fetc%2Fpasswd", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "GET", "/img/missing.png", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Embedded templates are served from the binary.
    let (status, headers, body) = call(&app, "GET", "/", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(String::from_utf8_lossy(&body).contains("id=\"detail\""));
    let (status, headers, _) = call(&app, "GET", "/app.js", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
}
