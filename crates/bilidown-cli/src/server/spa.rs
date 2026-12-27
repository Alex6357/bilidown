use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "webui/"]
struct WebUiAssets;

pub async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let asset = if path.is_empty() {
        WebUiAssets::get("index.html")
    } else if path.contains("..") {
        None
    } else {
        WebUiAssets::get(path).or_else(|| {
            (!path.rsplit('/').next().unwrap_or_default().contains('.'))
                .then(|| WebUiAssets::get("index.html"))
                .flatten()
        })
    };
    let Some(asset) = asset else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    let served_path = if path.is_empty() || WebUiAssets::get(path).is_none() {
        "index.html"
    } else {
        path
    };
    let content_type = mime_guess::from_path(served_path)
        .first_raw()
        .unwrap_or("application/octet-stream");
    let mut response = Response::new(axum::body::Body::from(asset.data.into_owned()));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, content_type.parse().unwrap());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-cache".parse().unwrap());
    response
}
