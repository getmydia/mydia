//! `GET /tvdb/**`: `MetadataRelay.TVDB.Handler`, `TVDB.Client` and
//! `Router.handle_tvdb_request`.
//!
//! Each route forwards to one TVDB v4 path with the bearer token of
//! [`TvdbAuth`](super::tvdb_auth::TvdbAuth). Which query parameters go along
//! is the handler's: `search`, `.../extended` forward them all (including an
//! `api_key`, which is not special here), `series/:id/episodes` takes only
//! `page` (into the path, default 0), and the plain detail routes none.
//!
//! The answer is TVDB's status (any 2xx is sent as 200) and body. A 401 from
//! TVDB makes the client log in again and send the request again, once (Elixir
//! loops without a bound; see [`client_get`]); a login that fails is a 401
//! answer from the relay.
//!
//! Bodies are relayed as raw bytes with the same deviation as the TMDB
//! routes (see `tmdb.rs`). Without a running `TvdbAuth` every route answers
//! 500 `{"error":"Internal Server Error"}`, as an exit from the missing
//! process does, and counts no metric.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use serde_json::json;

use super::tmdb::{
    answer, caller_params, error_body, internal_server_error, param_text, segment, transport_reason,
};
use super::tvdb_auth::{TvdbAuth, TvdbError};
use crate::AppState;
use crate::boot::tvdb_enabled;
use crate::jobs::Jobs;
use crate::ops::body::parse_urlencoded;
use crate::ops::json_response;
use crate::upstream::Upstream;

/// How a handler turns the request into the TVDB query.
#[derive(Clone, Copy)]
enum Params {
    /// None of the caller's.
    None,
    /// All of them.
    All,
}

/// `(route, TVDB path before the id, after it, params)`; `search` has no id.
const BY_ID: &[(&str, &str, &str, Params)] = &[
    ("/tvdb/series/{id}", "/series/", "", Params::None),
    (
        "/tvdb/series/{id}/extended",
        "/series/",
        "/extended",
        Params::All,
    ),
    ("/tvdb/seasons/{id}", "/seasons/", "", Params::None),
    (
        "/tvdb/seasons/{id}/extended",
        "/seasons/",
        "/extended",
        Params::All,
    ),
    ("/tvdb/episodes/{id}", "/episodes/", "", Params::None),
    (
        "/tvdb/episodes/{id}/extended",
        "/episodes/",
        "/extended",
        Params::All,
    ),
    ("/tvdb/artwork/{id}", "/artwork/", "", Params::None),
];

pub fn routes() -> Router<AppState> {
    let mut router = Router::new().route(
        "/tvdb/search",
        get(|State(state): State<AppState>, uri: Uri| async move {
            let target = with_params("/search".to_owned(), &uri, Params::All);
            forward(&state, target).await
        }),
    );
    for &(route, before, after, params) in BY_ID {
        router = router.route(route, by_id(before, after, params));
    }
    router.route(
        "/tvdb/series/{id}/episodes",
        get(
            |State(state): State<AppState>, Path(id): Path<String>, uri: Uri| async move {
                forward(&state, episodes_path(&id, &uri)).await
            },
        ),
    )
}

/// Registers `job:tvdb_token_refresh`: only when `maybe_tvdb_auth/0` starts
/// the Auth process.
pub fn register_jobs(state: &AppState, jobs: &mut Jobs) {
    if tvdb_enabled(&state.config) {
        jobs.spawn("tvdb_token_refresh", Arc::clone(&state.tvdb_auth).run());
    }
}

fn by_id(before: &'static str, after: &'static str, params: Params) -> MethodRouter<AppState> {
    get(
        move |State(state): State<AppState>, Path(id): Path<String>, uri: Uri| async move {
            let path = format!("{before}{}{after}", segment(&id));
            forward(&state, with_params(path, &uri, params)).await
        },
    )
}

/// The path with the caller's query when the handler forwards it
/// (`None`: Elixir raises encoding it).
fn with_params(path: String, uri: &Uri, params: Params) -> Option<String> {
    match params {
        Params::None => Some(path),
        Params::All => {
            let query = caller_params(uri, false)?;
            Some(if query.is_empty() {
                path
            } else {
                format!("{path}?{query}")
            })
        }
    }
}

/// `get_series_episodes/2`: `Map.get(params, "page", 0)` interpolated.
fn episodes_path(id: &str, uri: &Uri) -> Option<String> {
    let page = match uri.query() {
        Some(q) if !q.is_empty() => {
            let params = parse_urlencoded(q).ok()?;
            match params.as_object()?.get("page") {
                Some(value) => param_text(value)?,
                None => "0".to_owned(),
            }
        }
        _ => "0".to_owned(),
    };
    Some(format!(
        "/series/{}/episodes/default/page/{}",
        segment(id),
        segment(&page)
    ))
}

/// What `Client.get/2` returns for an answer: `{:ok, body}` or
/// `{:error, {:http_error, status, body}}`.
#[derive(Debug)]
pub struct Reply {
    /// Whether TVDB answered 2xx.
    pub ok: bool,
    /// The status the relay sends (2xx is 200).
    pub status: u16,
    pub body: Vec<u8>,
}

/// `Client.get/2`: `path` (with its query) against the TVDB base.
///
/// Deviation (review R41): Elixir refreshes and retries every 401 without a
/// bound; here a 401 is refreshed and retried once, and a second 401 is
/// relayed like any other TVDB error. A client cannot tell the difference
/// (only the first retry with a fresh token can succeed), and a TVDB that
/// keeps answering 401 no longer spins logins inside one request.
pub async fn client_get(
    auth: &TvdbAuth,
    upstream: &Upstream,
    path: &str,
) -> Result<Reply, TvdbError> {
    let mut refreshed = false;
    loop {
        let token = auth.token().await?;
        let mut headers = HeaderMap::new();
        headers.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) {
            headers.insert(header::AUTHORIZATION, value);
        }
        let reply = upstream.get(path, &[], headers).await.map_err(|e| {
            TvdbError::Transport(format!("{{:transport_error, {}}}", transport_reason(&e)))
        })?;
        let (status, body) = match answer(&reply) {
            Ok(answer) => answer,
            Err(reason) if reason.is_empty() => return Err(TvdbError::Raised),
            Err(reason) => return Err(TvdbError::Transport(reason)),
        };
        match reply.status {
            200..=299 => {
                return Ok(Reply {
                    ok: true,
                    status,
                    body,
                });
            }
            // The token may have expired: log in again and ask again, once.
            401 if !refreshed => {
                refreshed = true;
                if let Err(reason) = auth.refresh_stale(&token).await {
                    return Err(TvdbError::AuthenticationFailed(Box::new(reason)));
                }
            }
            _ => {
                return Ok(Reply {
                    ok: false,
                    status,
                    body,
                });
            }
        }
    }
}

/// `handle_tvdb_request/2`.
async fn forward(state: &AppState, target: Option<String>) -> Response {
    let Some(target) = target else {
        return internal_server_error();
    };
    let (status, body, ok) =
        match client_get(&state.tvdb_auth, &state.upstreams.tvdb, &target).await {
            Ok(reply) => (reply.status, reply.body, reply.ok),
            Err(TvdbError::NotRunning | TvdbError::Raised | TvdbError::MissingKey) => {
                return internal_server_error();
            }
            Err(TvdbError::AuthenticationFailed(reason)) => {
                let body = json!({
                    "error": "Authentication failed",
                    "message": format!("Failed to authenticate with TVDB: {}", reason.inspect()),
                });
                (401, body.to_string().into_bytes(), false)
            }
            Err(reason) => (500, error_body(&reason.inspect()), false),
        };
    state.metrics.inc(
        "metadata_relay_requests_total",
        &[
            ("service", "tvdb"),
            ("status", if ok { "ok" } else { "error" }),
        ],
    );
    match StatusCode::from_u16(status) {
        Ok(code) => json_response(code, body),
        Err(_) => internal_server_error(),
    }
}
