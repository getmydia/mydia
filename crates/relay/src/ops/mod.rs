//! Operational routes and the HTTP middleware every area shares: the HTTP
//! server's own refusals ([`bandit`]), the endpoint stack ([`middleware`]), bodies ([`body`]), caller identity
//! ([`client_ip`], [`trusted_proxy`]), [`rate_limit`] and [`metrics`].

pub mod bandit;
pub mod body;
pub mod client_ip;
pub mod compression;
pub mod metrics;
pub mod middleware;
pub mod rate_limit;
pub mod routes;
pub mod trusted_proxy;

use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;

pub use client_ip::ClientIp;

/// `MetadataRelay.Plug.Cache.public_cache_control/1`.
pub fn public_cache_control(max_age_seconds: u64) -> String {
    format!(
        "public, max-age={max_age_seconds}, stale-while-revalidate=86400, stale-if-error=604800"
    )
}

/// Marks a response shareable for `max_age_seconds`. `PrivateByDefault`
/// leaves a response alone only when its single `cache-control` value starts
/// with `public`, which this sets.
pub fn mark_public(resp: &mut Response, max_age_seconds: u64) {
    if let Ok(value) = HeaderValue::from_str(&public_cache_control(max_age_seconds)) {
        resp.headers_mut().insert(CACHE_CONTROL, value);
    }
}

/// `put_resp_content_type("application/json") |> send_resp(status, body)`.
pub fn json_response(status: StatusCode, body: impl Into<Body>) -> Response {
    with_content_type(status, "application/json; charset=utf-8", body)
}

/// `put_resp_content_type("text/plain") |> send_resp(status, body)`.
pub fn text_response(status: StatusCode, body: impl Into<Body>) -> Response {
    with_content_type(status, "text/plain; charset=utf-8", body)
}

/// `send_resp(status, body)` without a content type, as Plug sends it.
pub fn bare_response(status: StatusCode, body: impl Into<Body>) -> Response {
    let mut resp = Response::new(body.into());
    *resp.status_mut() = status;
    resp
}

fn with_content_type(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Body>,
) -> Response {
    let mut resp = bare_response(status, body);
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp
}
