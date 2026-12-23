//! CSRF protection for cookie sessions, enforced by the auth extractors:
//! unsafe methods authenticated by the session cookie must carry
//! `x-mydia-csrf: 1`. Bearer and API-key requests are exempt, and handlers
//! without an auth extractor are never affected by cookies.

use axum::http::Method;
use axum::http::request::Parts;
use mydia_core::auth::{AuthMethod, Principal};

/// The header the SPA client always sends.
pub const CSRF_HEADER: &str = "x-mydia-csrf";

/// True when the request is allowed to proceed as `principal`.
pub(crate) fn passes(parts: &Parts, principal: &Principal) -> bool {
    if principal.method != AuthMethod::Session
        || matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS)
    {
        return true;
    }
    parts
        .headers
        .get(CSRF_HEADER)
        .is_some_and(|v| v.as_bytes() == b"1")
}
