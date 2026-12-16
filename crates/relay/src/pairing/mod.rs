//! `MetadataRelay.Pairing`, `Pairing.Handler`, `PairingStore` and the router's
//! `/pairing` routes: short-lived claims a mydia server publishes so a client
//! can find it.
//!
//! v1 stores a node address under a generated six-character code
//! (`pairing:<CODE>`); v2 stores a sealed blob under a blinded lookup key the
//! server derived (`pairing:v2:<lookup_key>`). Both are raw strings written
//! with `SETEX` and a 300 second TTL, byte-compatible with the Elixir relay.
//! The relay never derives lookup keys: at the pin it only checks their shape,
//! so `RENDEZVOUS_MASTER_PEPPER` plays no part here.
//!
//! Without Redis, or when a Redis command fails, claims live in a process
//! memory map with an absolute expiry in seconds, which is `ETS` fallback's
//! behaviour: an entry is checked (and dropped when stale) only when it is
//! looked up.
//!
//! Deviation: Elixir answers a failed `SETEX` with a 500 and a failed `GET`
//! with a 404; here a failing Redis falls back to the memory map for all three
//! operations, so pairing survives a Redis outage. So that the outage leaves
//! no trace once Redis is back, a Redis miss also looks in memory (a claim
//! stored during the outage stays visible), and a key whose `DEL` failed is
//! remembered as a tombstone for the longest claim TTL, which hides any copy
//! Redis still holds (a consumed claim never reappears).

pub mod handler;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use chrono::{DateTime, SubsecRound, Utc};
use mydia_core::clock::Clock;
use rand::RngCore;
use serde_json::Value;

use self::handler::ClaimError;
use crate::AppState;
use crate::cache::RedisHandle;
use crate::ops::body::BodyParams;
use crate::ops::{ClientIp, bare_response, json_response};
use crate::proxy::tmdb::internal_server_error;

const KEY_PREFIX: &str = "pairing:";
const SEALED_KEY_PREFIX: &str = "pairing:v2:";
/// `@default_ttl_seconds`.
pub const DEFAULT_TTL_SECONDS: u64 = 300;
/// Claim code alphabet: no `0`, `O`, `I`, `1` or `L`.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

/// A claim `create_claim` stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    pub code: String,
    pub node_addr: String,
    pub expires_at: DateTime<Utc>,
}

/// `create_claim/2` options (`:ttl_seconds`, `:code`).
#[derive(Debug, Clone, Default)]
pub struct ClaimOpts {
    pub ttl_seconds: Option<u64>,
    pub code: Option<String>,
}

/// The ETS fallback table: key to value and absolute expiry (unix seconds).
#[derive(Debug, Default)]
pub struct MemoryClaims {
    entries: Mutex<HashMap<String, (Vec<u8>, i64)>>,
}

impl MemoryClaims {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Vec<u8>, i64)>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `store_in_ets/3` with an explicit expiry.
    pub fn insert(&self, key: &str, value: &[u8], expires_at: i64) {
        self.lock()
            .insert(key.to_owned(), (value.to_vec(), expires_at));
    }

    /// `fetch_from_ets/1`: a stale entry is deleted and reads as missing.
    fn fetch(&self, key: &str, now: i64) -> Option<Vec<u8>> {
        let mut entries = self.lock();
        match entries.get(key) {
            Some((value, expires_at)) if now < *expires_at => Some(value.clone()),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    fn delete(&self, key: &str) {
        self.lock().remove(key);
    }
}

pub struct Pairing {
    redis: Option<RedisHandle>,
    memory: MemoryClaims,
    /// Keys whose Redis `DEL` failed, with their expiry (unix seconds).
    tombstones: Mutex<HashMap<String, i64>>,
    /// The longest TTL stored so far, the tombstones' lifetime.
    max_ttl: std::sync::atomic::AtomicU64,
    clock: Arc<dyn Clock>,
}

impl Pairing {
    pub fn new(redis: Option<RedisHandle>, clock: Arc<dyn Clock>) -> Pairing {
        Pairing {
            redis,
            memory: MemoryClaims::default(),
            tombstones: Mutex::default(),
            max_ttl: std::sync::atomic::AtomicU64::new(DEFAULT_TTL_SECONDS),
            clock,
        }
    }

    /// The fallback table, for tests that plant an entry.
    #[doc(hidden)]
    pub fn memory(&self) -> &MemoryClaims {
        &self.memory
    }

    fn now_secs(&self) -> i64 {
        self.clock.now().timestamp()
    }

    /// `create_claim/2`.
    pub async fn create_claim(&self, node_addr: &str, opts: ClaimOpts) -> Claim {
        let code = opts.code.unwrap_or_else(|| generate_code(6)).to_uppercase();
        let ttl = opts.ttl_seconds.unwrap_or(DEFAULT_TTL_SECONDS);
        let expires_at =
            (self.clock.now() + chrono::Duration::seconds(ttl_i64(ttl))).trunc_subsecs(0);
        self.store(&format!("{KEY_PREFIX}{code}"), node_addr.as_bytes(), ttl)
            .await;
        tracing::info!("Pairing claim created");
        Claim {
            code,
            node_addr: node_addr.to_owned(),
            expires_at,
        }
    }

    /// `get_claim/1`: the node address, or `None` for an unknown or expired
    /// code.
    pub async fn get_claim(&self, code: &str) -> Option<Vec<u8>> {
        let found = self
            .fetch(&format!("{KEY_PREFIX}{}", normalize_code(code)))
            .await;
        if found.is_some() {
            tracing::info!("Pairing claim lookup successful");
        } else {
            tracing::warn!(reason = "not_found", "Pairing claim lookup failed");
        }
        found
    }

    /// `delete_claim/1`; deleting an unknown code is fine.
    pub async fn delete_claim(&self, code: &str) {
        self.delete(&format!("{KEY_PREFIX}{}", normalize_code(code)))
            .await;
        tracing::info!("Pairing claim deleted");
    }

    /// `store_sealed/2`.
    pub async fn store_sealed(&self, lookup_key: &str, sealed: &str) {
        self.store(
            &format!("{SEALED_KEY_PREFIX}{lookup_key}"),
            sealed.as_bytes(),
            DEFAULT_TTL_SECONDS,
        )
        .await;
    }

    /// `fetch_sealed/1`.
    pub async fn fetch_sealed(&self, lookup_key: &str) -> Option<Vec<u8>> {
        self.fetch(&format!("{SEALED_KEY_PREFIX}{lookup_key}"))
            .await
    }

    /// `delete_sealed/1`.
    pub async fn delete_sealed(&self, lookup_key: &str) {
        self.delete(&format!("{SEALED_KEY_PREFIX}{lookup_key}"))
            .await;
    }

    fn tombstones(&self) -> std::sync::MutexGuard<'_, HashMap<String, i64>> {
        self.tombstones
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether `key` was deleted while Redis could not take the `DEL`.
    fn tombstoned(&self, key: &str) -> bool {
        let now = self.now_secs();
        let mut tombstones = self.tombstones();
        tombstones.retain(|_, expires_at| now < *expires_at);
        tombstones.contains_key(key)
    }

    async fn store(&self, key: &str, value: &[u8], ttl: u64) {
        self.max_ttl
            .fetch_max(ttl, std::sync::atomic::Ordering::Relaxed);
        // A new value under the key replaces whatever a failed DEL left.
        self.tombstones().remove(key);
        if let Some(redis) = &self.redis {
            match redis.setex_raw(key, ttl, value).await {
                Ok(()) => return,
                Err(error) => {
                    tracing::warn!("Redis unavailable for pairing, using memory: {error}");
                }
            }
        }
        self.memory
            .insert(key, value, self.now_secs() + ttl_i64(ttl));
    }

    async fn fetch(&self, key: &str) -> Option<Vec<u8>> {
        if let Some(redis) = &self.redis {
            if self.tombstoned(key) {
                // Retry the DEL; once it lands the tombstone is not needed.
                if redis.del(key).await.is_ok() {
                    self.tombstones().remove(key);
                }
                return None;
            }
            match redis.get_raw(key).await {
                Ok(Some(found)) => return Some(found),
                // A claim stored in memory during an outage is still valid.
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!("Redis unavailable for pairing, using memory: {error}");
                }
            }
        }
        self.memory.fetch(key, self.now_secs())
    }

    async fn delete(&self, key: &str) {
        if let Some(redis) = &self.redis
            && let Err(error) = redis.del(key).await
        {
            tracing::warn!("Redis unavailable for pairing, using memory: {error}");
            let ttl = self.max_ttl.load(std::sync::atomic::Ordering::Relaxed);
            self.tombstones()
                .insert(key.to_owned(), self.now_secs() + ttl_i64(ttl));
        }
        self.memory.delete(key);
    }
}

fn ttl_i64(ttl: u64) -> i64 {
    i64::try_from(ttl).unwrap_or(i64::MAX / 2)
}

/// `generate_code/1`: `length` characters of the unambiguous alphabet, each
/// from one random byte modulo the alphabet size, as Elixir.
pub fn generate_code(length: usize) -> String {
    let mut bytes = vec![0u8; length];
    rand::rng().fill_bytes(&mut bytes);
    bytes
        .into_iter()
        .map(|b| char::from(ALPHABET[usize::from(b) % ALPHABET.len()]))
        .collect()
}

/// `normalize_code/1`: uppercased, with dashes and whitespace removed.
pub fn normalize_code(code: &str) -> String {
    code.to_uppercase()
        .chars()
        .filter(|c| *c != '-' && !matches!(c, ' ' | '\t' | '\n' | '\u{b}' | '\u{c}' | '\r'))
        .collect()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/pairing/claim", post(create_claim))
        .route(
            "/pairing/claim/{code}",
            get(get_claim).delete(delete_claim).options(preflight),
        )
        .route("/pairing/v2/claim", post(store_sealed))
        .route(
            "/pairing/v2/claim/{lookup_key}",
            get(get_sealed).delete(delete_sealed).options(preflight),
        )
}

// -- responses ---------------------------------------------------------------

/// `allow_web_player/1`.
fn allow_web_player(resp: &mut Response) {
    resp.headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
}

/// `check_pairing_rate_limit/2`: the identity is shared by every pairing
/// route; each route brings its own limit.
fn check_rate_limit(state: &AppState, ip: ClientIp, limit: u32) -> Result<(), Response> {
    state
        .rate_limiter
        .check(
            &format!("pairing:{}", ip.0),
            limit,
            std::time::Duration::from_mins(1),
        )
        .map_err(|retry| rate_limited(state, retry.seconds()))
}

/// `send_rate_limited/2`.
fn rate_limited(state: &AppState, retry_after: u64) -> Response {
    state.metrics.inc("metadata_relay_rate_limited_total", &[]);
    let body = format!(
        r#"{{"error":"rate_limited","message":"Too many requests. Please try again later.","retry_after":{retry_after}}}"#
    );
    let mut resp = json_response(StatusCode::TOO_MANY_REQUESTS, body);
    resp.headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from(retry_after));
    resp
}

/// Jason's string encoding: `"` `\` and the control characters escaped
/// (`\b\t\n\f\r`, else `\u00XX` in upper case), everything else as is.
pub(crate) fn json_string(s: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn error_body(error: &str, message: &str) -> String {
    format!(
        r#"{{"error":{},"message":{}}}"#,
        json_string(error),
        json_string(message)
    )
}

/// The error half of `handle_pairing_request/2` and
/// `handle_pairing_no_content/2`.
fn claim_error(error: &ClaimError) -> Response {
    match error {
        ClaimError::NotFound => json_response(
            StatusCode::NOT_FOUND,
            error_body("Not found", "Claim code not found or expired"),
        ),
        ClaimError::Validation(message) => json_response(
            StatusCode::BAD_REQUEST,
            error_body("Validation error", message),
        ),
    }
}

/// `handle_pairing_request/2`: a JSON body on success.
fn ok_json(state: &AppState, body: String) -> Response {
    state
        .metrics
        .inc("metadata_relay_pairing_requests_total", &[]);
    json_response(StatusCode::OK, body)
}

/// `handle_pairing_no_content/2`: 204 on success.
fn ok_no_content(state: &AppState) -> Response {
    state
        .metrics
        .inc("metadata_relay_pairing_requests_total", &[]);
    bare_response(StatusCode::NO_CONTENT, "")
}

/// The body params the router's `Plug.Parsers` left, or `None` when the body
/// was passed through unread (Elixir raises reading a key from them).
fn body_params(req: &Request) -> Option<Value> {
    req.extensions()
        .get::<BodyParams>()
        .map(|BodyParams(value)| value.clone())
}

/// A stored value as Jason would encode it: invalid UTF-8 raises.
fn utf8(value: Vec<u8>) -> Option<String> {
    String::from_utf8(value).ok()
}

// -- v1 ----------------------------------------------------------------------

async fn create_claim(State(state): State<AppState>, ip: ClientIp, req: Request) -> Response {
    if let Err(resp) = check_rate_limit(&state, ip, 10) {
        return resp;
    }
    let Some(params) = body_params(&req) else {
        return internal_server_error();
    };
    match handler::create_claim(&state.pairing, &params).await {
        Ok(code) => ok_json(
            &state,
            format!(r#"{{"claim_code":{}}}"#, json_string(&code)),
        ),
        Err(error) => claim_error(&error),
    }
}

async fn get_claim(
    State(state): State<AppState>,
    ip: ClientIp,
    Path(code): Path<String>,
) -> Response {
    let mut resp = match check_rate_limit(&state, ip, 30) {
        Err(resp) => resp,
        Ok(()) => match handler::get_claim(&state.pairing, &code).await {
            Ok(node_addr) => match utf8(node_addr) {
                Some(node_addr) => ok_json(
                    &state,
                    format!(r#"{{"node_addr":{}}}"#, json_string(&node_addr)),
                ),
                None => internal_server_error(),
            },
            Err(error) => claim_error(&error),
        },
    };
    allow_web_player(&mut resp);
    resp
}

async fn delete_claim(
    State(state): State<AppState>,
    ip: ClientIp,
    Path(code): Path<String>,
) -> Response {
    let mut resp = if let Err(resp) = check_rate_limit(&state, ip, 30) {
        resp
    } else {
        handler::delete_claim(&state.pairing, &code).await;
        ok_no_content(&state)
    };
    allow_web_player(&mut resp);
    resp
}

/// `options "/pairing/claim/:code"` and its v2 twin.
async fn preflight() -> Response {
    let mut resp = bare_response(StatusCode::NO_CONTENT, "");
    allow_web_player(&mut resp);
    resp.headers_mut().insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, DELETE"),
    );
    resp
}

// -- v2 ----------------------------------------------------------------------

async fn store_sealed(State(state): State<AppState>, ip: ClientIp, req: Request) -> Response {
    if let Err(resp) = check_rate_limit(&state, ip, 10) {
        return resp;
    }
    let Some(params) = body_params(&req) else {
        return internal_server_error();
    };
    match handler::store_sealed_claim(&state.pairing, &params).await {
        Ok(()) => ok_no_content(&state),
        Err(error) => claim_error(&error),
    }
}

async fn get_sealed(
    State(state): State<AppState>,
    ip: ClientIp,
    Path(lookup_key): Path<String>,
) -> Response {
    let mut resp = match check_rate_limit(&state, ip, 30) {
        Err(resp) => resp,
        Ok(()) => match handler::get_sealed_claim(&state.pairing, &lookup_key).await {
            Ok(sealed) => match utf8(sealed) {
                Some(sealed) => {
                    ok_json(&state, format!(r#"{{"sealed":{}}}"#, json_string(&sealed)))
                }
                None => internal_server_error(),
            },
            Err(error) => claim_error(&error),
        },
    };
    allow_web_player(&mut resp);
    resp
}

async fn delete_sealed(
    State(state): State<AppState>,
    ip: ClientIp,
    Path(lookup_key): Path<String>,
) -> Response {
    let mut resp = match check_rate_limit(&state, ip, 30) {
        Err(resp) => resp,
        Ok(()) => match handler::delete_sealed_claim(&state.pairing, &lookup_key).await {
            Ok(()) => ok_no_content(&state),
            Err(error) => claim_error(&error),
        },
    };
    allow_web_player(&mut resp);
    resp
}
