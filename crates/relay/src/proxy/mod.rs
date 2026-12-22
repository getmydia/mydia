//! The metadata proxy routes (TMDB, TVDB, music, `OpenLibrary`; Tasks 10-12)
//! and the proxy rate limit that guards the TMDB/TVDB ones.

pub mod music;
pub mod openlibrary;
pub mod proxy_rate_limit;
pub mod tmdb;
pub mod tvdb;
pub mod tvdb_auth;

use axum::Router;

pub use proxy_rate_limit::proxy_rate_limit;

use crate::AppState;

/// The proxy routes.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(tmdb::routes())
        .merge(tvdb::routes())
        .merge(music::routes())
        .merge(openlibrary::routes())
}

/// `URI.encode_query/1` of ordered pairs (what Req does with `params:`).
pub(crate) fn encode_query(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (i, (key, value)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        tmdb::encode_www_form(key, &mut out);
        out.push('=');
        tmdb::encode_www_form(value, &mut out);
    }
    out
}

/// `handle_music_request/2` and `handle_openlibrary_request/2`: the upstream's
/// status (2xx as 200) and body, or a 500 with the `inspect/1` of the error.
pub(crate) async fn relay_json(
    state: &AppState,
    service: &str,
    upstream: &crate::upstream::Upstream,
    target: &str,
) -> axum::response::Response {
    use axum::http::{HeaderMap, StatusCode};

    let (status, body, ok) = match upstream.get(target, &[], HeaderMap::new()).await {
        Ok(reply) => match tmdb::answer(&reply) {
            Ok((status, body)) => (status, body, (200..300).contains(&reply.status)),
            // `Jason.encode!` of a non-UTF-8 binary raises.
            Err(reason) if reason.is_empty() => return tmdb::internal_server_error(),
            Err(reason) => (500, tmdb::error_body(&reason), false),
        },
        Err(e) => (500, tmdb::error_body(&tmdb::transport_reason(&e)), false),
    };
    state.metrics.inc(
        "metadata_relay_requests_total",
        &[
            ("service", service),
            ("status", if ok { "ok" } else { "error" }),
        ],
    );
    match StatusCode::from_u16(status) {
        Ok(code) => crate::ops::json_response(code, body),
        Err(_) => tmdb::internal_server_error(),
    }
}
