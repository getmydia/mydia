//! The embedded single-page app (`web/dist`).

use axum::body::Body;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web/dist"]
struct Dist;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";

fn file_response(path: &str, cache_control: &'static str, head: bool) -> Option<Response> {
    let file = Dist::get(path)?;
    let body = if head {
        Body::empty()
    } else {
        Body::from(file.data.into_owned())
    };
    Some(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, file.metadata.mimetype())
            .header(header::CACHE_CONTROL, cache_control)
            .body(body)
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response()),
    )
}

fn wants_html(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"))
}

/// Router fallback: an exact embedded file, else `index.html` for browser
/// navigations, else 404. `/api` paths are never served here.
pub async fn serve(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let head = method == Method::HEAD;
    if method != Method::GET && !head {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !path.is_empty() {
        let cache = if path.starts_with("assets/") {
            IMMUTABLE
        } else {
            NO_CACHE
        };
        if let Some(response) = file_response(path, cache, head) {
            return response;
        }
    }
    if wants_html(&headers)
        && let Some(response) = file_response("index.html", NO_CACHE, head)
    {
        return response;
    }
    StatusCode::NOT_FOUND.into_response()
}

/// Paths of every embedded file, for tests.
pub fn embedded_paths() -> Vec<String> {
    Dist::iter().map(std::borrow::Cow::into_owned).collect()
}
