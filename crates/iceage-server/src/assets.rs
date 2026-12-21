use axum::body::Body;
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
pub struct WebAssets;

pub async fn serve_index() -> Response {
    serve_asset("index.html")
}

pub async fn static_or_spa_fallback(uri: Uri) -> Response {
    let raw_path = uri.path().trim_start_matches('/');
    if raw_path == "api" || raw_path.starts_with("api/") {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "error": format!("API endpoint '/{}' not found", raw_path),
                "code": "NOT_FOUND"
            })),
        )
            .into_response();
    }

    if !raw_path.is_empty() {
        if let Some(file) = WebAssets::get(raw_path) {
            return build_asset_response(raw_path, file.data.into_owned());
        }
        // If requesting an asset file with an explicit extension under assets/, return 404
        if raw_path.starts_with("assets/") {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({
                    "error": format!("Asset '{}' not found", raw_path),
                    "code": "NOT_FOUND"
                })),
            )
                .into_response();
        }
    }

    serve_asset("index.html")
}

fn serve_asset(path: &str) -> Response {
    if let Some(file) = WebAssets::get(path) {
        return build_asset_response(path, file.data.into_owned());
    }
    // Minimal HTML fallback when `web/dist` has not yet been built (e.g. `cargo test`).
    let html = r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>IceAge</title></head>
<body><div id="root">IceAge API server running (run <code>cd web &amp;&amp; npm run build</code> to embed UI).</div></body>
</html>"#;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
        .body(Body::from(html))
        .unwrap()
}

fn build_asset_response(path: &str, bytes: Vec<u8>) -> Response {
    let mime = mime_for_path(path);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .body(Body::from(bytes))
        .unwrap()
}

pub fn mime_for_path(path: &str) -> &'static str {
    let ext = path
        .rsplit('.')
        .next()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "json" | "map" => "application/json; charset=utf-8",
        "wasm" => "application/wasm",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
