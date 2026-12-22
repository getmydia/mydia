//! The dashboards' CSRF guard (spec section 7), in place of Phoenix's
//! `protect_from_forgery`: the dashboard has no session, so no token.
//!
//! A `POST` passes when the browser says it is `Sec-Fetch-Site:
//! same-origin`, or when its `Origin` (else its `Referer`) names the
//! request's own origin. Anything else is a 403 with a plain-text body (this
//! response has no Elixir counterpart). Other methods pass untouched.
//!
//! The request's own origin is its `Host` (else the URI authority): TLS ends
//! in front of the relay, so the scheme is not known here. The `Origin`'s
//! host must equal it, ignoring case, and so must its port: a `Host` without
//! one takes only the default port of the `Origin`'s scheme.

use std::str::FromStr as _;

use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, HOST, ORIGIN, REFERER};
use axum::http::uri::Authority;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;

/// The refusal's body.
pub const REFUSED: &str = "Cross-site request refused\n";

/// The layer.
pub async fn guard(req: Request, next: Next) -> Response {
    if req.method() != Method::POST || same_origin(req.headers(), req.uri()) {
        next.run(req).await
    } else {
        forbidden()
    }
}

/// Whether a `POST` comes from the dashboard's own pages.
pub fn same_origin(headers: &HeaderMap, uri: &Uri) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"same-origin"))
    {
        return true;
    }
    let Some(source) = headers.get(ORIGIN).or_else(|| headers.get(REFERER)) else {
        return false;
    };
    let Some(own) = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| Authority::from_str(v).ok())
        .or_else(|| uri.authority().cloned())
    else {
        return false;
    };
    let Some(url) = source.to_str().ok().and_then(|s| url::Url::parse(s).ok()) else {
        return false;
    };
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return false;
    };
    let port_matches = match own.port_u16() {
        Some(own_port) => own_port == port,
        // `url` drops a port that is its scheme's default.
        None => url.port().is_none(),
    };
    host.eq_ignore_ascii_case(own.host()) && port_matches
}

/// 403, `text/plain`, [`REFUSED`].
pub fn forbidden() -> Response {
    let mut resp = Response::new(REFUSED.into());
    *resp.status_mut() = StatusCode::FORBIDDEN;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}
