//! `MetadataRelay.SubDL.Client`: searches on the API host, which takes the
//! relay's key, and archive downloads from the download host, which takes no
//! credentials (so the key never leaves the relay and downloads never draw on
//! the daily search allowance). Neither retries (`retry: false`).

use axum::http::{HeaderMap, HeaderValue, header};
use bytes::Bytes;
use mydia_core::error::{Classify, ErrorKind};
use serde_json::Value;

use crate::AppState;
use crate::proxy::encode_query;
use crate::proxy::tmdb::{decode_error, is_json};
use crate::upstream::{UpstreamError, UpstreamReply};

/// A body as Req hands it over: decoded JSON for a JSON content type, else
/// the binary.
#[derive(Debug, Clone)]
pub enum Body {
    Json(Value),
    Binary(Bytes),
}

/// `Client`'s `{:error, reason}` terms.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// `:not_configured`: no (or a blank) `SUBDL_API_KEY`.
    #[error("SubDL is not configured")]
    NotConfigured,
    /// `{:rate_limited, retry_after}`: the upstream's `retry-after`, else `"60"`.
    #[error("SubDL rate limited the relay")]
    RateLimited(HeaderValue),
    /// `{:http_error, status, body}`.
    #[error("SubDL answered {status}")]
    HttpError { status: u16, body: Body },
    /// A JSON body Req could not decode (`%Jason.DecodeError{}`).
    #[error("SubDL body could not be decoded: {0}")]
    Decode(String),
    /// A transport error (`%Req.TransportError{}`).
    #[error(transparent)]
    Transport(#[from] UpstreamError),
}

impl Classify for ClientError {
    fn kind(&self) -> ErrorKind {
        match self {
            ClientError::NotConfigured
            | ClientError::RateLimited(_)
            | ClientError::Transport(_) => ErrorKind::Unavailable,
            ClientError::HttpError { status: 404, .. } => ErrorKind::NotFound,
            ClientError::HttpError { .. } | ClientError::Decode(_) => ErrorKind::Internal,
        }
    }
}

/// `Client.configured?/0`.
pub fn configured(state: &AppState) -> bool {
    state.config.subdl_api_key.is_some()
}

/// `Client.search/1`: `GET /api/v1/subtitles` with `api_key` first, then
/// `params` in order.
pub async fn search(state: &AppState, params: &[(&str, String)]) -> Result<Body, ClientError> {
    let Some(api_key) = state.config.subdl_api_key.as_deref() else {
        return Err(ClientError::NotConfigured);
    };
    let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(params.len() + 1);
    pairs.push(("api_key", api_key));
    pairs.extend(params.iter().map(|(k, v)| (*k, v.as_str())));
    let target = format!("/api/v1/subtitles?{}", encode_query(&pairs));
    let reply = state
        .upstreams
        .subdl_api
        .get(&target, &[], HeaderMap::new())
        .await?;
    let body = decode(&reply)?;
    handle_response(&reply, body)
}

/// `Client.fetch_archive/1`: `GET <path>` on the download host, body not
/// decoded. `path` has passed `FileId.decode/1`.
pub async fn fetch_archive(state: &AppState, path: &str) -> Result<Bytes, ClientError> {
    let reply = state
        .upstreams
        .subdl_dl
        .get(path, &[], HeaderMap::new())
        .await?;
    let body = Body::Binary(reply.body.clone());
    match handle_response(&reply, body)? {
        Body::Binary(bytes) => Ok(bytes),
        Body::Json(_) => Ok(reply.body),
    }
}

/// Req's `decode_body` step: JSON content types are decoded (a decode error
/// fails the request), anything else stays a binary.
fn decode(reply: &UpstreamReply) -> Result<Body, ClientError> {
    if reply.body.is_empty() || !is_json(reply) {
        return Ok(Body::Binary(reply.body.clone()));
    }
    serde_json::from_slice(&reply.body)
        .map(Body::Json)
        .map_err(|e| ClientError::Decode(decode_error(&reply.body, &e)))
}

/// `handle_response/1`.
fn handle_response(reply: &UpstreamReply, body: Body) -> Result<Body, ClientError> {
    match reply.status {
        200..=299 => Ok(body),
        429 => Err(ClientError::RateLimited(retry_after(&reply.headers))),
        status => Err(ClientError::HttpError { status, body }),
    }
}

/// `retry_after/1`: the first `retry-after` value, else `"60"`.
fn retry_after(headers: &HeaderMap) -> HeaderValue {
    headers
        .get(header::RETRY_AFTER)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("60"))
}
