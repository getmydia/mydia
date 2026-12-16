//! The parts of the `:browser` pipeline the dashboards keep:
//! `accepts(["html"])` and `put_secure_browser_headers` (Phoenix 1.8.17).

use axum::extract::Request;
use axum::http::header::ACCEPT;
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;

use super::error_page;
use crate::ops::body::parse_urlencoded;
use crate::ops::middleware::prefers_html;

/// `put_secure_defaults/1`'s headers.
const SECURE_HEADERS: [(&str, &str); 4] = [
    ("referrer-policy", "strict-origin-when-cross-origin"),
    (
        "content-security-policy",
        "base-uri 'self'; frame-ancestors 'self';",
    ),
    ("x-content-type-options", "nosniff"),
    ("x-permitted-cross-domain-policies", "none"),
];

/// `accepts(conn, ["html"])`: a request that cannot take HTML raises
/// `Phoenix.NotAcceptableError`, rendered as a 406 error.
pub async fn accepts_html(req: Request, next: Next) -> Response {
    if accepts(&req) {
        next.run(req).await
    } else {
        error_page(
            StatusCode::NOT_ACCEPTABLE,
            prefers_html(req.headers().get(ACCEPT)),
        )
    }
}

/// `put_secure_browser_headers/1`: each header the route did not set
/// itself.
pub async fn secure_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    for (name, value) in SECURE_HEADERS {
        if !headers.contains_key(name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    resp
}

/// Whether `accepts/2` settles on `html`: a `_format` parameter must be
/// `html`; otherwise no `accept`, or a first `accept` header naming `*/*`
/// anywhere, takes HTML, and so does any media range in it (whatever its
/// `q`) that is `text/html` or `text/*`.
fn accepts(req: &Request) -> bool {
    if let Some(format) = req
        .uri()
        .query()
        .and_then(|q| parse_urlencoded(q).ok())
        .and_then(|params| params.get("_format").cloned())
    {
        return format == Value::String("html".to_owned());
    }
    let Some(header) = req.headers().get(ACCEPT) else {
        return true;
    };
    let header = String::from_utf8_lossy(header.as_bytes());
    if header.contains("*/*") {
        return true;
    }
    header.split(',').any(|range| {
        let media = range.split(';').next().unwrap_or("").trim();
        let Some((kind, subtype)) = media.split_once('/') else {
            return false;
        };
        kind.eq_ignore_ascii_case("text")
            && (subtype.eq_ignore_ascii_case("html") || subtype == "*")
    })
}
