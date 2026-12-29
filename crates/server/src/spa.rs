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

/// Where plugin pages load the app's stylesheet from. Published plugins link
/// it, so it keeps this name whatever hash the build gives the real file.
const PLUGIN_STYLESHEET: &str = "assets/css/app.css";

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

/// The embedded path of the stylesheet `index.html` links.
fn stylesheet_path() -> Option<String> {
    let index = Dist::get("index.html")?;
    let html = std::str::from_utf8(&index.data).ok()?;
    let (_, link) = html.split_once("<link rel=\"stylesheet\"")?;
    let (_, href) = link.split_once("href=\"/")?;
    href.split('"').next().map(str::to_owned)
}

/// Whether a path without a file of its own is a page of the app. A browser
/// navigation always is. A client that takes anything (curl, an uptime
/// monitor) gets the page too, unless it names a file: scripts and images are
/// also fetched with `*/*`, and a missing one has to fail.
fn wants_page(path: &str, headers: &HeaderMap) -> bool {
    let accept = match headers.get(header::ACCEPT).map(|v| v.to_str()) {
        None => "*/*",
        Some(Ok(accept)) => accept,
        Some(Err(_)) => return false,
    };
    if accept.contains("text/html") {
        return true;
    }
    let names_file = path.rsplit('/').next().is_some_and(|n| n.contains('.'));
    accept.contains("*/*") && !names_file
}

/// Router fallback: an exact embedded file, else `index.html` for a page of
/// the app, else 404. `/api` paths are never served here.
pub async fn serve(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    let head = method == Method::HEAD;
    if method != Method::GET && !head {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let path = uri.path().trim_start_matches('/');
    if path == "api" || path.starts_with("api/") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if path == PLUGIN_STYLESHEET
        && let Some(stylesheet) = stylesheet_path()
        && let Some(response) = file_response(&stylesheet, NO_CACHE, head)
    {
        return response;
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
    if wants_page(path, &headers)
        && let Some(response) = file_response("index.html", NO_CACHE, head)
    {
        return response;
    }
    StatusCode::NOT_FOUND.into_response()
}

/// `/service-worker.js`: the worker that removes the one the Elixir web UI
/// installed. Keep serving it: a browser may come back after any time.
pub async fn retired_service_worker() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, NO_CACHE),
        ],
        include_str!("service-worker.js"),
    )
        .into_response()
}

/// Paths of every embedded file, for tests.
pub fn embedded_paths() -> Vec<String> {
    Dist::iter().map(std::borrow::Cow::into_owned).collect()
}
