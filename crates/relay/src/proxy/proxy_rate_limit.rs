//! `MetadataRelay.Plug.ProxyRateLimit`: one per-client-IP bucket of 300
//! requests a minute across `/configuration`, `/tmdb/**` and `/tvdb/**`.
//!
//! Off unless `RELAY_PROXY_RATE_LIMIT` is truthy: behind Cloudflare the only
//! client identity the relay can trust is a shared edge address (see the
//! Elixir moduledoc). It sits after the response cache, so a cache hit never
//! reaches it and never counts.

use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

use crate::AppState;
use crate::ops::body::RequestPath;
use crate::ops::{client_ip, json_response};

/// `@limit` requests per `@window_ms`.
pub const LIMIT: u32 = 300;
pub const WINDOW: Duration = Duration::from_mins(1);

/// `Jason.encode!(%{error: .., message: ..})`.
const BODY: &str =
    r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#;

/// `proxied_route?/1` on the raw request path.
fn proxied_route(path: &str) -> bool {
    path == "/configuration" || path.starts_with("/tmdb/") || path.starts_with("/tvdb/")
}

/// The proxy rate limit middleware (`plug MetadataRelay.Plug.ProxyRateLimit`).
pub async fn proxy_rate_limit(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let proxied = req
        .extensions()
        .get::<RequestPath>()
        .map_or_else(|| proxied_route(req.uri().path()), |p| proxied_route(&p.0));
    if !state.config.proxy_rate_limit_enabled || !proxied {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let ip = client_ip::resolve(
        client_ip::peer(&parts),
        &parts.headers,
        &state.config.trusted_proxy_cidrs,
    );
    match state
        .rate_limiter
        .check(&format!("proxy:{ip}"), LIMIT, WINDOW)
    {
        Ok(()) => next.run(Request::from_parts(parts, body)).await,
        Err(retry) => {
            state.metrics.inc("metadata_relay_rate_limited_total", &[]);
            let mut resp = json_response(StatusCode::TOO_MANY_REQUESTS, BODY);
            resp.headers_mut()
                .insert("retry-after", HeaderValue::from(retry.seconds()));
            resp
        }
    }
}
