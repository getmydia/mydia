//! `MetadataRelay.Backup.Handler`: the HTTP surface of the end-to-end
//! encrypted player backup, mounted at `/backup/v1` (Elixir's `forward`).
//!
//! Bodies are read here, because the signature covers their exact bytes: JSON
//! requests use `application/vnd.mydia.backup` and slot bodies
//! `application/octet-stream`, both of which the parsers pass through unread.
//! A body the endpoint's parsers consumed (`application/json`, urlencoded,
//! multipart) reads as empty here, as a second `read_body` does in Elixir.
//! Request bodies are never logged.
//!
//! Authorization order for vault routes: the `Authorization` header is parsed
//! first, then the body is read under its cap, then the signature is verified
//! over the full request path (`conn.request_path`, `/backup/v1` included),
//! then the vault must exist (404 `vault_not_found`), then the signer must be
//! a member (403 `not_member`).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_MATCH, IF_NONE_MATCH, RETRY_AFTER,
};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt as _;
use serde_json::{Map, Value, json};

use super::auth::{self, AuthError, decode_b64url, encode_b64url};
use super::rules::{
    AddedMember, Backup, BackupError, MAX_SLOT_BYTES, Manifest, MemberChange, NewRecovery, NewVault,
};
use crate::AppState;
use crate::ops::body::{BodyParams, RequestPath};
use crate::ops::{ClientIp, bare_response, json_response};

/// `@max_json_bytes`: 64 KiB.
pub const MAX_JSON_BYTES: usize = 65_536;
/// `@max_slot_bytes`: 4 MiB.
pub const MAX_SLOT_BODY_BYTES: usize = MAX_SLOT_BYTES;
/// `@max_lookup_bytes`.
pub const MAX_LOOKUP_BYTES: usize = 1024;
const HOUR: Duration = Duration::from_hours(1);
/// `@create_limit` vault creations per address per hour.
const CREATE_LIMIT: u32 = 10;
/// `@lookup_limit` lookups per address per hour.
const LOOKUP_LIMIT: u32 = 30;
const BODY_METHODS: [Method; 4] = [Method::POST, Method::PUT, Method::PATCH, Method::DELETE];

/// Why a request was turned away: `reject/2`'s reasons.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reject {
    Auth(AuthError),
    Backup(BackupError),
}

impl From<AuthError> for Reject {
    fn from(error: AuthError) -> Self {
        Reject::Auth(error)
    }
}

impl From<BackupError> for Reject {
    fn from(error: BackupError) -> Self {
        Reject::Backup(error)
    }
}

/// Every method and path under `/backup/v1`: the handler's `Plug.Router`
/// routes, then its `match _` (404 `not_found`).
pub async fn dispatch(
    State(state): State<AppState>,
    ClientIp(address): ClientIp,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    // `conn.path_info` after the forward, each segment `URI.decode`d.
    let segments: Vec<String> = parts
        .uri
        .path()
        .split('/')
        .filter(|s| !s.is_empty())
        .skip(2)
        .map(uri_decode)
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let backup = Backup::from_state(&state);
    let call = Call {
        state: &state,
        backup: &backup,
        parts: &parts,
    };
    let result = match (&parts.method, segments.as_slice()) {
        (&Method::POST, ["vaults"]) => call.create(address, body).await,
        (&Method::POST, ["lookup"]) => call.lookup(address, body).await,
        (&Method::GET, ["vaults", id]) => call.manifest(id, body).await,
        (&Method::DELETE, ["vaults", id]) => call.delete(id, body).await,
        (&Method::PUT, ["vaults", id, "slots", slot]) => call.put_slot(id, slot, body).await,
        (&Method::GET, ["vaults", id, "slots", slot]) => call.get_slot(id, slot, body).await,
        (&Method::POST, ["vaults", id, "members"]) => call.members(id, body).await,
        _ => Err(Reject::Backup(BackupError::NotFound)),
    };
    result.unwrap_or_else(|reason| call.reject(&reason))
}

struct Call<'a> {
    state: &'a AppState,
    backup: &'a Backup,
    parts: &'a Parts,
}

impl Call<'_> {
    async fn create(&self, address: IpAddr, body: Body) -> Result<Response, Reject> {
        self.limit("create", CREATE_LIMIT, address)?;
        let body = read_body_capped(self.parts, body, MAX_JSON_BYTES).await?;
        let attrs = decode_create(&body)?;
        let vault_id = self.backup.create_vault(&attrs).await?;
        Ok(json(StatusCode::CREATED, &json!({ "vault_id": vault_id })))
    }

    /// The handle travels in the body, not the URL, so it stays out of
    /// access logs and proxy caches. Unsigned: the handle is the credential.
    async fn lookup(&self, address: IpAddr, body: Body) -> Result<Response, Reject> {
        self.limit("lookup", LOOKUP_LIMIT, address)?;
        let body = read_body_capped(self.parts, body, MAX_LOOKUP_BYTES).await?;
        let m = decode_json(&body)?;
        let handle = text(&m, "handle")?;
        // A handle that is not base64url finds nothing, like a miss.
        let raw = decode_b64url(&handle).ok_or(BackupError::NotFound)?;
        let vault_id = self.backup.lookup(&raw).await?;
        Ok(json(StatusCode::OK, &json!({ "vault_id": vault_id })))
    }

    async fn manifest(&self, id: &str, body: Body) -> Result<Response, Reject> {
        let (signer, _) = self.authorize(id, body, 0).await?;
        let (manifest, etag) = self.backup.manifest(id, &signer).await?;
        let mut resp = if etag_match(&self.parts.headers, &etag) {
            bare_response(StatusCode::NOT_MODIFIED, Body::empty())
        } else {
            json(StatusCode::OK, &encode_manifest(&manifest))
        };
        put_etag(&mut resp, &etag);
        Ok(resp)
    }

    async fn delete(&self, id: &str, body: Body) -> Result<Response, Reject> {
        self.authorize(id, body, 0).await?;
        // Elixir ignores the result; only a raised database error shows.
        match self.backup.delete_vault(id).await {
            Err(error @ BackupError::Db(_)) => Err(error.into()),
            _ => Ok(bare_response(StatusCode::NO_CONTENT, Body::empty())),
        }
    }

    async fn put_slot(&self, id: &str, slot: &str, body: Body) -> Result<Response, Reject> {
        let (signer, body) = self.authorize(id, body, MAX_SLOT_BODY_BYTES).await?;
        let if_match = parse_if_match(&self.parts.headers)?;
        let epoch = parse_epoch(&self.parts.headers)?;
        let seq = self
            .backup
            .put_slot(id, &signer, slot, body, if_match, epoch)
            .await?;
        let mut resp = json(StatusCode::OK, &json!({ "seq": seq }));
        put_etag(&mut resp, &etag_for(seq));
        Ok(resp)
    }

    async fn get_slot(&self, id: &str, slot: &str, body: Body) -> Result<Response, Reject> {
        self.authorize(id, body, 0).await?;
        let (body, seq) = self.backup.get_slot(id, slot).await?;
        let etag = etag_for(seq);
        let mut resp = if etag_match(&self.parts.headers, &etag) {
            bare_response(StatusCode::NOT_MODIFIED, Body::empty())
        } else {
            let mut resp = bare_response(StatusCode::OK, body);
            resp.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream; charset=utf-8"),
            );
            resp
        };
        put_etag(&mut resp, &etag);
        Ok(resp)
    }

    async fn members(&self, id: &str, body: Body) -> Result<Response, Reject> {
        let (signer, body) = self.authorize(id, body, MAX_JSON_BYTES).await?;
        let change = decode_change(&body)?;
        self.backup.charge_write(id)?;
        let epoch = self.backup.update_members(id, &signer, &change).await?;
        Ok(json(StatusCode::OK, &json!({ "epoch": epoch })))
    }

    /// `authorize/3`: the signer and the body read under `cap`.
    async fn authorize(
        &self,
        vault_id: &str,
        body: Body,
        cap: usize,
    ) -> Result<(auth::Signer, Bytes), Reject> {
        let header = self
            .parts
            .headers
            .get(AUTHORIZATION)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned());
        let parsed = auth::parse(header.as_deref())?;
        let body = read_body_capped(self.parts, body, cap).await?;
        let path = self.parts.extensions.get::<RequestPath>().map_or_else(
            || self.parts.uri.path().to_owned(),
            |RequestPath(raw)| raw.clone(),
        );
        parsed.verify(self.parts.method.as_str(), &path, &body, self.now_ms())?;
        if !self.backup.vault_exists(vault_id).await? {
            return Err(BackupError::VaultNotFound.into());
        }
        if !self.backup.is_member(vault_id, &parsed.signer).await? {
            return Err(BackupError::NotMember.into());
        }
        Ok((parsed.signer, body))
    }

    /// `limit/3`: off unless `RELAY_BACKUP_ADDRESS_LIMITS` is set (behind
    /// Cloudflare every install shares one address).
    fn limit(&self, name: &str, max: u32, address: IpAddr) -> Result<(), Reject> {
        if !self.state.config.backup_address_limits {
            return Ok(());
        }
        self.state
            .rate_limiter
            .check(&format!("backup:{name}:{address}"), max, HOUR)
            .map_err(|_| Reject::Backup(BackupError::RateLimited))
    }

    fn now_ms(&self) -> i64 {
        self.state.clock.now().timestamp_millis()
    }

    /// `reject/2`.
    fn reject(&self, reason: &Reject) -> Response {
        match reason {
            Reject::Auth(error) => {
                let mut resp = json_error(StatusCode::UNAUTHORIZED, error.code());
                if *error == AuthError::Skew {
                    resp.headers_mut()
                        .insert("x-backup-server-time", HeaderValue::from(self.now_ms()));
                }
                resp
            }
            Reject::Backup(BackupError::RateLimited) => {
                let mut resp = json_error(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
                resp.headers_mut()
                    .insert(RETRY_AFTER, HeaderValue::from_static("3600"));
                resp
            }
            Reject::Backup(error @ BackupError::Db(_)) => {
                tracing::error!("[Backup] database error: {error}");
                crate::proxy::tmdb::internal_server_error()
            }
            Reject::Backup(error) => json_error(
                StatusCode::from_u16(error.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                error.code(),
            ),
        }
    }
}

// ---- bodies ------------------------------------------------------------------

/// `read_body_capped/2`: at most `cap` bytes. A declared `Content-Length`
/// over the cap is refused without reading anything; otherwise the body is
/// read a frame at a time and abandoned as soon as it passes the cap. `cap`
/// 0 is for bodiless requests: any body at all is too large.
async fn read_body_capped(parts: &Parts, body: Body, cap: usize) -> Result<Bytes, BackupError> {
    if parts
        .headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|declared| declared_over(declared, cap))
    {
        return Err(BackupError::TooLarge);
    }
    if consumed_by_parsers(parts) {
        return Ok(Bytes::new());
    }
    let mut body = body;
    let mut buf: Vec<u8> = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| BackupError::Invalid)?;
        if let Ok(data) = frame.into_data() {
            if buf.len() + data.len() > cap {
                return Err(BackupError::TooLarge);
            }
            buf.extend_from_slice(&data);
        }
    }
    Ok(Bytes::from(buf))
}

/// The endpoint's `Plug.Parsers` read the body (a JSON, urlencoded or
/// multipart type on a body method): Elixir's handler then reads nothing.
fn consumed_by_parsers(parts: &Parts) -> bool {
    BODY_METHODS.contains(&parts.method)
        && parts.headers.contains_key(CONTENT_TYPE)
        && parts.extensions.get::<BodyParams>().is_some()
}

/// `over?/2`: `Integer.parse(declared)` with nothing left over, above `cap`.
fn declared_over(declared: &str, cap: usize) -> bool {
    match parse_integer(declared) {
        Some(n) => n > i128::try_from(cap).unwrap_or(i128::MAX),
        None => false,
    }
}

/// `Integer.parse/1` with nothing left over: an optional sign and decimal
/// digits, saturated past `i128`.
fn parse_integer(value: &str) -> Option<i128> {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(value.parse::<i128>().unwrap_or(if value.starts_with('-') {
        i128::MIN
    } else {
        i128::MAX
    }))
}

fn saturate(n: i128) -> i64 {
    i64::try_from(n).unwrap_or(if n < 0 { i64::MIN } else { i64::MAX })
}

/// `parse_if_match/1`: absent is `None`; otherwise trimmed, quotes stripped,
/// a non-negative integer, or `precondition_failed`.
fn parse_if_match(headers: &HeaderMap) -> Result<Option<i64>, BackupError> {
    let Some(value) = headers.get(IF_MATCH) else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(value.as_bytes());
    match parse_integer(text.trim().trim_matches('"')) {
        Some(n) if n >= 0 => Ok(Some(saturate(n))),
        _ => Err(BackupError::PreconditionFailed),
    }
}

/// `parse_epoch/1`: `x-backup-epoch`, trimmed, an integer, or `invalid`.
fn parse_epoch(headers: &HeaderMap) -> Result<i64, BackupError> {
    headers
        .get("x-backup-epoch")
        .and_then(|value| parse_integer(String::from_utf8_lossy(value.as_bytes()).trim()))
        .map(saturate)
        .ok_or(BackupError::Invalid)
}

// ---- request decoding --------------------------------------------------------

/// `decode_json/1`: a JSON object, or `invalid`.
fn decode_json(body: &[u8]) -> Result<Map<String, Value>, BackupError> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(BackupError::Invalid),
    }
}

/// `text/2`: a string value.
fn text(m: &Map<String, Value>, key: &str) -> Result<String, BackupError> {
    match m.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        _ => Err(BackupError::Invalid),
    }
}

/// `bin/2`: a base64url string value, decoded.
fn bin(m: &Map<String, Value>, key: &str) -> Result<Vec<u8>, BackupError> {
    match m.get(key) {
        Some(Value::String(s)) => b64(s),
        _ => Err(BackupError::Invalid),
    }
}

/// `decode_b64/1`.
fn b64(text: &str) -> Result<Vec<u8>, BackupError> {
    decode_b64url(text).ok_or(BackupError::Invalid)
}

/// `decode_b64/1` of any JSON value (a non-string is `invalid`).
fn b64_value(value: &Value) -> Result<Vec<u8>, BackupError> {
    match value {
        Value::String(s) => b64(s),
        _ => Err(BackupError::Invalid),
    }
}

/// `int/3`: an integer value, or `default` when absent or `null`.
fn int(m: &Map<String, Value>, key: &str, default: Option<i64>) -> Result<i64, BackupError> {
    match m.get(key) {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n
            .as_i64()
            .or_else(|| n.as_u64().map(|_| i64::MAX))
            .ok_or(BackupError::Invalid),
        None | Some(Value::Null) => default.ok_or(BackupError::Invalid),
        _ => Err(BackupError::Invalid),
    }
}

/// A field Elixir reads as `m[key]`: absent and `null` are both `nil`.
fn field<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    m.get(key).filter(|v| !v.is_null())
}

fn decode_create(body: &[u8]) -> Result<NewVault, BackupError> {
    let m = decode_json(body)?;
    // The order of Elixir's `with` (the first failure wins; all are invalid).
    let vault_id = text(&m, "vault_id")?;
    let signer = bin(&m, "signer")?;
    let envelope = bin(&m, "envelope")?;
    let box_pub = bin(&m, "box_pub")?;
    let recovery_signer = bin(&m, "recovery_signer")?;
    let recovery_envelope = bin(&m, "recovery_envelope")?;
    let recovery_box_pub = bin(&m, "recovery_box_pub")?;
    let slot_id = text(&m, "slot_id")?;
    let recovery_slot_id = text(&m, "recovery_slot_id")?;
    let lookup_hash = text(&m, "lookup_hash")?;
    Ok(NewVault {
        vault_id,
        signer,
        slot_id,
        envelope,
        box_pub,
        recovery_signer,
        recovery_slot_id,
        recovery_envelope,
        recovery_box_pub,
        lookup_hash,
    })
}

fn decode_change(body: &[u8]) -> Result<MemberChange, BackupError> {
    let m = decode_json(body)?;
    let expected_epoch = int(&m, "expected_epoch", None)?;
    let new_epoch = int(&m, "new_epoch", Some(expected_epoch))?;
    let add = list_of(field(&m, "add"), decode_added)?;
    let remove = list_of(field(&m, "remove"), b64_value)?;
    let envelopes = decode_envelopes(field(&m, "envelopes"))?;
    let recovery = decode_recovery(field(&m, "recovery"))?;
    Ok(MemberChange {
        expected_epoch,
        new_epoch,
        add,
        remove,
        envelopes,
        recovery,
    })
}

fn decode_added(value: &Value) -> Result<AddedMember, BackupError> {
    let Value::Object(m) = value else {
        return Err(BackupError::Invalid);
    };
    let signer = bin(m, "signer")?;
    let box_pub = bin(m, "box_pub")?;
    let slot_id = text(m, "slot_id")?;
    Ok(AddedMember {
        signer,
        slot_id,
        box_pub,
    })
}

fn decode_envelopes(value: Option<&Value>) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, BackupError> {
    match value {
        None => Ok(BTreeMap::new()),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| Ok((b64(k)?, b64_value(v)?)))
            .collect(),
        Some(_) => Err(BackupError::Invalid),
    }
}

fn decode_recovery(value: Option<&Value>) -> Result<Option<NewRecovery>, BackupError> {
    match value {
        None => Ok(None),
        Some(Value::Object(m)) => {
            let signer = bin(m, "signer")?;
            let envelope = bin(m, "envelope")?;
            let box_pub = bin(m, "box_pub")?;
            let slot_id = text(m, "slot_id")?;
            let lookup_hash = text(m, "lookup_hash")?;
            Ok(Some(NewRecovery {
                signer,
                slot_id,
                envelope,
                box_pub,
                lookup_hash,
            }))
        }
        Some(_) => Err(BackupError::Invalid),
    }
}

fn list_of<T>(
    value: Option<&Value>,
    f: impl Fn(&Value) -> Result<T, BackupError>,
) -> Result<Vec<T>, BackupError> {
    match value {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(f).collect(),
        Some(_) => Err(BackupError::Invalid),
    }
}

/// `URI.decode/1` of a path segment: a malformed escape is kept as is, as
/// Elixir 1.18's `URI.decode/1` keeps it (Plug 1.20.4's
/// `Plug.Router.Utils.decode_path_info!/1` no longer turns it into a 400).
fn uri_decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                bytes.get(i + 1).and_then(|b| hex(*b)),
                bytes.get(i + 2).and_then(|b| hex(*b)),
            )
        {
            out.push(u8::try_from(h * 16 + l).unwrap_or(0));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---- responses ---------------------------------------------------------------

fn encode_manifest(m: &Manifest) -> Value {
    let members: Vec<Value> = m
        .members
        .iter()
        .map(|member| {
            json!({
                "box_pub": encode_b64url(&member.box_pub),
                "recovery": member.recovery,
                "signer": encode_b64url(&member.signer),
                "slot_id": member.slot_id,
            })
        })
        .collect();
    let slots: Vec<Value> = m
        .slots
        .iter()
        .map(|s| {
            json!({
                "epoch": s.epoch,
                "seq": s.seq,
                "size": s.size,
                "slot_id": s.slot_id,
                "updated_at": s.updated_at.timestamp_millis(),
            })
        })
        .collect();
    json!({
        "envelope": encode_b64url(&m.envelope),
        "epoch": m.epoch,
        "members": members,
        "recovery_signer": encode_b64url(&m.recovery_signer),
        "slots": slots,
    })
}

fn etag_for(seq: i64) -> String {
    format!("\"{seq}\"")
}

fn put_etag(resp: &mut Response, etag: &str) {
    if let Ok(value) = HeaderValue::from_str(etag) {
        resp.headers_mut().insert(ETAG, value);
    }
}

/// `etag_match?/2`: any `If-None-Match` entry (weak prefix dropped) equal to
/// `etag`, or `*`.
fn etag_match(headers: &HeaderMap, etag: &str) -> bool {
    headers.get_all(IF_NONE_MATCH).iter().any(|value| {
        String::from_utf8_lossy(value.as_bytes())
            .split(',')
            .map(|tag| {
                let tag = tag.trim();
                tag.strip_prefix("W/").unwrap_or(tag)
            })
            .any(|tag| tag == etag || tag == "*")
    })
}

/// `json/3`: `Jason.encode!` of a map (keys in Elixir's sorted order).
fn json(status: StatusCode, body: &Value) -> Response {
    json_response(status, body.to_string())
}

fn json_error(status: StatusCode, code: &str) -> Response {
    json(status, &json!({ "error": code }))
}
