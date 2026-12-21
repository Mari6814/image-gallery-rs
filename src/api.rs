use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};

use crate::{
    db::Db,
    filter::{self, Target},
    gallery::Gallery,
};

/// Characters left untouched when building image URLs.
const PATH_SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

#[derive(Clone)]
pub struct AppState {
    pub gallery: Gallery,
    pub db: Arc<Db>,
}

impl AppState {
    pub fn new(gallery: Gallery, db: Db) -> Self {
        Self {
            gallery,
            db: Arc::new(db),
        }
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/app.js", get(app_js))
        .route("/style.css", get(style_css))
        .route("/favicon.svg", get(favicon))
        .route("/api/overview", get(overview))
        .route("/api/image", get(image_detail))
        .route("/api/like", post(like))
        .route("/api/unlike", post(unlike))
        .route("/api/tags", post(add_tag).delete(remove_tag))
        .route("/api/tags/bulk", post(add_tags_bulk))
        .route("/img/{*id}", get(serve_image))
        .route("/thumb/{*id}", get(serve_thumb))
        .layer(middleware::from_fn(log_requests))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct OverviewQuery {
    offset: Option<usize>,
    limit: Option<usize>,
    sort: Option<String>,
    q: Option<String>,
}

#[derive(Debug, Serialize)]
struct ImageSummary {
    id: String,
    name: String,
    dir: String,
    path: String,
    likes: i64,
    tags: Vec<String>,
    src: String,
    thumb: String,
    #[serde(skip_serializing)]
    modified: u128,
}

#[derive(Debug, Serialize)]
struct OverviewResponse {
    workspace: String,
    total: usize,
    offset: usize,
    limit: usize,
    sort: String,
    tags: Vec<String>,
    images: Vec<ImageSummary>,
}

async fn overview(
    State(state): State<AppState>,
    Query(query): Query<OverviewQuery>,
) -> Json<OverviewResponse> {
    let limit = query.limit.unwrap_or(24).clamp(1, 100);
    let offset = query.offset.unwrap_or(0);
    let sort = match query.sort.as_deref() {
        Some("likes") => "likes",
        Some("name") => "name",
        _ => "new",
    };

    let entries = state.db.snapshot();
    let mut images: Vec<ImageSummary> = state
        .gallery
        .list()
        .into_iter()
        .map(|image| {
            let entry = entries.images.get(&image.id).cloned().unwrap_or_default();
            let encoded = encode_path(&image.id);
            ImageSummary {
                path: image.path(),
                id: image.id,
                name: image.name,
                dir: image.dir,
                likes: entry.likes,
                tags: entry.tags,
                src: format!("/img/{encoded}"),
                thumb: format!("/thumb/{encoded}"),
                modified: image.modified,
            }
        })
        .collect();

    // Every tag in the workspace, for the filter input's hints. Collected
    // before filtering so hints do not shrink while a query is typed.
    let mut tags: Vec<String> = images
        .iter()
        .flat_map(|image| image.tags.iter().cloned())
        .collect();
    tags.sort_by_key(|tag| tag.to_lowercase());
    tags.dedup();

    let terms = filter::parse(query.q.as_deref().unwrap_or_default());
    if !terms.is_empty() {
        images.retain(|image| {
            let target = Target {
                name: &image.name,
                path: &image.path,
                tags: &image.tags,
                likes: image.likes,
            };
            filter::matches(&terms, &target)
        });
    }

    // The list arrives sorted by name, so the stable sorts keep that order
    // for ties.
    match sort {
        "likes" => images.sort_by(|a, b| b.likes.cmp(&a.likes)),
        "name" => {}
        _ => images.sort_by_key(|image| std::cmp::Reverse(image.modified)),
    }

    let total = images.len();
    let images = images.into_iter().skip(offset).take(limit).collect();

    Json(OverviewResponse {
        workspace: state.gallery.root().display().to_string(),
        total,
        offset,
        limit,
        sort: sort.to_string(),
        tags,
        images,
    })
}

#[derive(Debug, Deserialize)]
struct IdQuery {
    id: String,
}

#[derive(Debug, Serialize)]
struct DetailResponse {
    id: String,
    name: String,
    dir: String,
    path: String,
    likes: i64,
    tags: Vec<String>,
    src: String,
    thumb: String,
}

async fn image_detail(
    State(state): State<AppState>,
    Query(query): Query<IdQuery>,
) -> Result<Json<DetailResponse>, AppError> {
    state
        .gallery
        .resolve(&query.id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let entry = state.db.entry(&query.id);
    let encoded = encode_path(&query.id);
    let (dir, name) = split_id(&query.id);
    Ok(Json(DetailResponse {
        path: query.id.clone(),
        id: query.id,
        name,
        dir,
        likes: entry.likes,
        tags: entry.tags,
        src: format!("/img/{encoded}"),
        thumb: format!("/thumb/{encoded}?w=960"),
    }))
}

#[derive(Debug, Serialize)]
struct LikeResponse {
    likes: i64,
}

async fn like(
    State(state): State<AppState>,
    Query(query): Query<IdQuery>,
) -> Result<Json<LikeResponse>, AppError> {
    state
        .gallery
        .resolve(&query.id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let likes = state
        .db
        .like(&query.id)
        .map_err(|err| AppError::internal(err.to_string()))?;
    Ok(Json(LikeResponse { likes }))
}

async fn unlike(
    State(state): State<AppState>,
    Query(query): Query<IdQuery>,
) -> Result<Json<LikeResponse>, AppError> {
    state
        .gallery
        .resolve(&query.id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let likes = state
        .db
        .unlike(&query.id)
        .map_err(|err| AppError::internal(err.to_string()))?;
    Ok(Json(LikeResponse { likes }))
}

#[derive(Debug, Deserialize)]
struct TagBody {
    tag: String,
}

#[derive(Debug, Serialize)]
struct TagsResponse {
    tags: Vec<String>,
}

async fn add_tag(
    State(state): State<AppState>,
    Query(query): Query<IdQuery>,
    Json(body): Json<TagBody>,
) -> Result<Json<TagsResponse>, AppError> {
    state
        .gallery
        .resolve(&query.id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let tag = checked_tag(&body.tag)?;
    let tags = state
        .db
        .add_tag(&query.id, tag)
        .map_err(|err| AppError::internal(err.to_string()))?;
    Ok(Json(TagsResponse { tags }))
}

#[derive(Debug, Deserialize)]
struct BulkTagBody {
    ids: Vec<String>,
    tag: String,
}

#[derive(Debug, Serialize)]
struct BulkTagResponse {
    updated: usize,
}

async fn add_tags_bulk(
    State(state): State<AppState>,
    Json(body): Json<BulkTagBody>,
) -> Result<Json<BulkTagResponse>, AppError> {
    if body.ids.is_empty() {
        return Err(AppError::bad_request("no images selected"));
    }
    let tag = checked_tag(&body.tag)?;
    for id in &body.ids {
        state
            .gallery
            .resolve(id)
            .ok_or_else(|| AppError::not_found(format!("image not found: {id}")))?;
    }
    let updated = state
        .db
        .add_tags(&body.ids, tag)
        .map_err(|err| AppError::internal(err.to_string()))?;
    Ok(Json(BulkTagResponse { updated }))
}

fn checked_tag(tag: &str) -> Result<&str, AppError> {
    let tag = tag.trim();
    if tag.is_empty() || tag.chars().count() > 32 || tag.chars().any(char::is_control) {
        return Err(AppError::bad_request(
            "tags must be 1-32 printable characters",
        ));
    }
    Ok(tag)
}

#[derive(Debug, Deserialize)]
struct TagQuery {
    id: String,
    tag: String,
}

async fn remove_tag(
    State(state): State<AppState>,
    Query(query): Query<TagQuery>,
) -> Result<Json<TagsResponse>, AppError> {
    state
        .gallery
        .resolve(&query.id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let tags = state
        .db
        .remove_tag(&query.id, &query.tag)
        .map_err(|err| AppError::internal(err.to_string()))?;
    Ok(Json(TagsResponse { tags }))
}

// ---------------------------------------------------------------------------
// Image serving
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ThumbQuery {
    w: Option<u32>,
}

async fn serve_image(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let path = state
        .gallery
        .resolve(&id)
        .ok_or_else(|| AppError::not_found("image not found"))?;
    let meta = tokio::fs::metadata(&path).await?;
    let etag = etag(&meta);
    if not_modified(&headers, &etag) {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let bytes = tokio::fs::read(&path).await?;
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    Ok(file_response(bytes, mime.as_ref(), &etag, "no-cache"))
}

async fn serve_thumb(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<ThumbQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    let width = query.w.unwrap_or(480).clamp(64, 1600);
    let original = state
        .gallery
        .resolve(&id)
        .ok_or_else(|| AppError::not_found("image not found"))?;

    let gallery = state.gallery.clone();
    let task_id = id.clone();
    let thumb = tokio::task::spawn_blocking(move || gallery.thumbnail(&task_id, width))
        .await
        .map_err(|err| AppError::internal(err.to_string()))?;

    let Some(thumb) = thumb else {
        // Undecodable formats (e.g. SVG or AVIF without a codec) still work:
        // just send the original.
        let meta = tokio::fs::metadata(&original).await?;
        let etag = etag(&meta);
        if not_modified(&headers, &etag) {
            return Ok(StatusCode::NOT_MODIFIED.into_response());
        }
        let bytes = tokio::fs::read(&original).await?;
        let mime = mime_guess::from_path(&original).first_or_octet_stream();
        return Ok(file_response(bytes, mime.as_ref(), &etag, "no-cache"));
    };

    let meta = tokio::fs::metadata(&thumb).await?;
    let etag = etag(&meta);
    if not_modified(&headers, &etag) {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    let bytes = tokio::fs::read(&thumb).await?;
    Ok(file_response(
        bytes,
        "image/jpeg",
        &etag,
        "public, max-age=86400",
    ))
}

fn etag(meta: &std::fs::Metadata) -> String {
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("\"{:x}-{:x}\"", modified, meta.len())
}

fn not_modified(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .split(',')
                .any(|candidate| candidate.trim().trim_start_matches("W/") == etag)
        })
        .unwrap_or(false)
}

fn file_response(bytes: Vec<u8>, mime: &str, etag: &str, cache: &str) -> Response {
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    if let Ok(value) = HeaderValue::from_str(mime) {
        headers.insert(header::CONTENT_TYPE, value);
    }
    if let Ok(value) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, value);
    }
    if let Ok(value) = HeaderValue::from_str(cache) {
        headers.insert(header::CACHE_CONTROL, value);
    }
    response
}

// ---------------------------------------------------------------------------
// Embedded frontend
// ---------------------------------------------------------------------------

async fn index() -> Html<&'static str> {
    Html(include_str!("web/index.html"))
}

async fn app_js() -> Response {
    asset(include_str!("web/app.js"), "text/javascript; charset=utf-8")
}

async fn style_css() -> Response {
    asset(include_str!("web/style.css"), "text/css; charset=utf-8")
}

async fn favicon() -> Response {
    asset(include_str!("web/favicon.svg"), "image/svg+xml")
}

fn asset(body: &'static str, mime: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        body,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Percent-encode every segment of a workspace-relative id, keeping `/`.
pub fn encode_path(id: &str) -> String {
    id.split('/')
        .map(|segment| utf8_percent_encode(segment, PATH_SEGMENT).to_string())
        .collect::<Vec<_>>()
        .join("/")
}

fn split_id(id: &str) -> (String, String) {
    match id.rsplit_once('/') {
        Some((dir, name)) => (dir.to_string(), name.to_string()),
        None => (String::new(), id.to_string()),
    }
}

async fn log_requests(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let uri = request.uri().clone();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    eprintln!(
        "{method} {uri} -> {} ({} ms)",
        response.status().as_u16(),
        started.elapsed().as_millis()
    );
    response
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum AppError {
    NotFound(String),
    BadRequest(String),
    Internal(String),
}

impl AppError {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }
}

impl From<std::io::Error> for AppError {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            AppError::NotFound(message) => (StatusCode::NOT_FOUND, message),
            AppError::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            AppError::Internal(message) => {
                eprintln!("error: {message}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal error".to_string(),
                )
            }
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}
