//! `MetadataRelay.Plug.Cache`: the API router's response cache.
//!
//! Which requests it touches, on the raw request path ([`RequestPath`]):
//!
//! - `GET` of anything but `/health`, `/stats`, `/metrics`, `/client-config`,
//!   `/ip` and the prefixes `/backup/v1`, `/pairing`,
//!   `/api/v1/subtitles/download/`, `/api/v1/subtitles/download-url/`, keyed
//!   `GET:<path>:<raw query string>`;
//! - `POST` of exactly [`CACHEABLE_POST`] with parsed body params, keyed on
//!   the path plus the wire-format version and a sha256 of the canonicalised
//!   params ([`subtitle_search_cache_key`]); a body that was not parsed (a
//!   pass-through content type) goes upstream uncached.
//!
//! A hit answers here with the stored status and body, the stored headers
//! (only `content-type`, `content-disposition` and `etag` are stored), and for
//! a `GET` a public `cache-control` whose `max-age` is the entry's remaining
//! lifetime. A miss runs the rest of the stack; a 2xx answer is stored with
//! the route's TTL (the settling TTL for episode data still being filled in,
//! an hour for a subtitle search that found nothing) and, for a `GET`, made
//! public with that full TTL. Anything else passes through untouched, so it
//! leaves `private, no-store`.

use std::fmt::Write as _;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Cache, CachedResponse, etf, settling, ttl};
use crate::AppState;
use crate::ops::body::{BodyParams, RequestPath};
use crate::ops::mark_public;

/// The only cacheable POST: matched by literal path equality.
pub const CACHEABLE_POST: &str = "/api/v1/subtitles/search";

/// `@subtitle_wire_format_version`: bump when the search response's shape
/// changes, so the old entries stop matching.
pub const SUBTITLE_WIRE_FORMAT_VERSION: u32 = 1;

/// `@empty_result_ttl`: a search that found nothing is kept for an hour.
const EMPTY_RESULT_TTL: Duration = Duration::from_hours(1);

/// GETs answered from local state, never cached.
const SKIPPED_GETS: [&str; 5] = ["/health", "/stats", "/metrics", "/client-config", "/ip"];

/// GET prefixes never cached: signed backup reads, pairing, subtitle
/// downloads and their locally computed URLs.
const SKIPPED_GET_PREFIXES: [&str; 4] = [
    "/backup/v1",
    "/pairing",
    "/api/v1/subtitles/download/",
    "/api/v1/subtitles/download-url/",
];

/// The response headers a cached entry keeps.
const KEPT_HEADERS: [&str; 3] = ["content-type", "content-disposition", "etag"];

/// `subtitle_search_cache_key/2`: `POST:/api/v1/subtitles/search:v<version>:<fingerprint>`.
pub fn subtitle_search_cache_key(fingerprint: &str, version: u32) -> String {
    Cache::build_key("POST", CACHEABLE_POST, &format!("v{version}:{fingerprint}"))
}

/// `body_fingerprint/1` of parsed params: lowercase hex sha256 of
/// `:erlang.term_to_binary/1` of the canonicalised params (object keys
/// sorted, list order kept), so serializers that differ in key order or
/// whitespace share an entry, and the key matches the Elixir relay's.
pub fn body_fingerprint(params: &Value) -> String {
    let digest = Sha256::digest(etf::encode_canonical(params));
    digest.iter().fold(String::with_capacity(64), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

/// What the request is to the cache.
enum Plan {
    Get(String),
    Search(String),
}

fn plan(req: &Request, path: &str) -> Option<Plan> {
    if req.method() == Method::GET {
        // The path the router matches: `//backup/v1/..` reaches the backup
        // routes too, and its answer is as private.
        let routed = req.uri().path();
        if SKIPPED_GETS.contains(&routed)
            || SKIPPED_GET_PREFIXES.iter().any(|p| routed.starts_with(p))
        {
            return None;
        }
        let query = req.uri().query().unwrap_or("");
        return Some(Plan::Get(Cache::build_key("GET", path, query)));
    }
    if req.method() == Method::POST && path == CACHEABLE_POST {
        // No parsed body, nothing to fingerprint: uncached rather than a
        // shared key.
        let BodyParams(params) = req.extensions().get::<BodyParams>()?;
        let key =
            subtitle_search_cache_key(&body_fingerprint(params), SUBTITLE_WIRE_FORMAT_VERSION);
        return Some(Plan::Search(key));
    }
    None
}

/// The response cache middleware (`plug MetadataRelay.Plug.Cache`).
pub async fn cache(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let path = req
        .extensions()
        .get::<RequestPath>()
        .map_or_else(|| req.uri().path().to_owned(), |p| p.0.clone());
    let Some(plan) = plan(&req, &path) else {
        return next.run(req).await;
    };
    let (key, public) = match &plan {
        Plan::Get(key) => (key.as_str(), true),
        Plan::Search(key) => (key.as_str(), false),
    };

    if let Some(entry) = state.cache.get(key).await
        && let Some(resp) = serve_cached(&state, &entry, &path, public)
    {
        return resp;
    }

    let resp = next.run(req).await;
    if !resp.status().is_success() {
        return resp;
    }
    store(&state, key, &plan, resp).await
}

fn serve_cached(
    state: &AppState,
    entry: &CachedResponse,
    path: &str,
    public: bool,
) -> Option<Response> {
    let status = u16::try_from(entry.status)
        .ok()
        .and_then(|s| StatusCode::from_u16(s).ok())?;
    state.metrics.inc("metadata_relay_cache_hits_total", &[]);
    if let Some(service) = service_from_path(path) {
        state.metrics.inc(
            "metadata_relay_requests_total",
            &[("service", service), ("status", "ok")],
        );
    }
    let mut resp = Response::new(Body::from(entry.body.clone()));
    *resp.status_mut() = status;
    // merge_resp_headers: one value per name, the last one wins.
    for (name, value) in &entry.headers {
        if let (Ok(n), Ok(v)) = (HeaderName::from_bytes(name), HeaderValue::from_bytes(value)) {
            resp.headers_mut().insert(n, v);
        }
    }
    if public {
        let elapsed = state.clock.now().timestamp_millis() - entry.stored_at_ms;
        let remaining = i128::from(entry.ttl_ms) - i128::from(elapsed);
        let remaining = u64::try_from(remaining.max(0)).unwrap_or(u64::MAX);
        mark_public(&mut resp, remaining / 1000);
    }
    Some(resp)
}

/// `cache_response/2` for a 2xx: store, then (GET) make it public.
async fn store(state: &AppState, key: &str, plan: &Plan, resp: Response) -> Response {
    let (parts, body) = resp.into_parts();
    let body = match axum::body::to_bytes(body, usize::MAX).await {
        Ok(body) => body,
        Err(e) => {
            tracing::warn!("Could not read the response body to cache it: {e}");
            return Response::from_parts(parts, Body::empty());
        }
    };
    state.metrics.inc("metadata_relay_cache_misses_total", &[]);

    let ttl = match plan {
        Plan::Search(_) => empty_result(&body).then_some(EMPTY_RESULT_TTL),
        Plan::Get(_) => settling::ttl(key, &body, state.clock.now().date_naive()),
    }
    .unwrap_or_else(|| ttl::auto_ttl(key));
    let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);

    let headers = parts
        .headers
        .iter()
        .filter(|(name, _)| KEPT_HEADERS.contains(&name.as_str()))
        .map(|(name, value)| (name.as_str().as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect();
    let entry = CachedResponse {
        status: u32::from(parts.status.as_u16()),
        headers,
        body: body.clone(),
        ttl_ms,
        stored_at_ms: state.clock.now().timestamp_millis(),
    };
    state.cache.put(key, &entry, Some(ttl)).await;

    let mut resp = Response::from_parts(parts, Body::from(body));
    if matches!(plan, Plan::Get(_)) {
        mark_public(&mut resp, ttl_ms / 1000);
    }
    resp
}

/// `{:ok, %{"subtitles" => []}}` from decoding the search response.
fn empty_result(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("subtitles").cloned())
        .is_some_and(|s| s.as_array().is_some_and(Vec::is_empty))
}

/// The `service` label of `metadata_relay_requests_total` for a hit.
fn service_from_path(path: &str) -> Option<&'static str> {
    [
        ("/tmdb/", "tmdb"),
        ("/tvdb/", "tvdb"),
        ("/music/", "music"),
        ("/openlibrary/", "openlibrary"),
        ("/api/v1/subtitles/", "subdl"),
    ]
    .into_iter()
    .find_map(|(prefix, service)| path.starts_with(prefix).then_some(service))
}
