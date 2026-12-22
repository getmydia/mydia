//! `GET /health`, `/stats`, `/metrics`, `/client-config` and `/ip`, and the
//! API router's catch-all 404, as `MetadataRelay.Router` serves them.

use std::net::IpAddr;

use axum::Router;
use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::get;

use super::{ClientIp, bare_response, json_response, mark_public, text_response};
use crate::{AppState, client_config};

/// `MetadataRelay.version/0`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/stats", get(stats))
        .route("/metrics", get(metrics))
        .route("/client-config", get(client_config_route))
        .route("/ip", get(ip))
}

/// `match _ do send_resp(conn, 404, "Not found") end`: no content type.
pub async fn not_found() -> Response {
    bare_response(StatusCode::NOT_FOUND, "Not found")
}

fn json_string(s: &str) -> String {
    serde_json::Value::from(s).to_string()
}

/// The key order is the one Jason gave at the pin (an Elixir small map's
/// order), not sorted.
async fn health(State(state): State<AppState>) -> Response {
    let body = format!(
        r#"{{"status":"ok","version":{},"service":"metadata-relay","subtitles_configured":{}}}"#,
        json_string(VERSION),
        state.config.subdl_api_key.is_some()
    );
    json_response(StatusCode::OK, body)
}

async fn stats(State(state): State<AppState>) -> Response {
    let body = format!(
        r#"{{"version":{},"cache":{},"service":"metadata-relay"}}"#,
        json_string(VERSION),
        state.cache.stats().await
    );
    json_response(StatusCode::OK, body)
}

async fn metrics(State(state): State<AppState>) -> Response {
    text_response(StatusCode::OK, state.metrics.render())
}

/// Shared at the edge for an hour.
async fn client_config_route(State(state): State<AppState>) -> Response {
    let mut resp = json_response(StatusCode::OK, client_config::document_json(&state.config));
    mark_public(&mut resp, 3600);
    resp
}

/// The caller's public address: `cf-connecting-ip` from any peer when it
/// parses as an address (trimmed), else the resolved client address. The
/// route's own `no-store` leaves the endpoint as `private, no-store`.
async fn ip(ClientIp(resolved): ClientIp, headers: HeaderMap) -> Response {
    let ip = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .unwrap_or(resolved);
    let mut resp = json_response(
        StatusCode::OK,
        serde_json::json!({"ip": ip.to_string()}).to_string(),
    );
    resp.headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}
