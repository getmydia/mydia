//! `MetadataRelay.PlayerLogs.Handler`: `POST /player-logs`, where players
//! upload their logs. Unauthenticated, so the checks run cheapest first:
//!
//! 1. the per-address rate limit (120 a minute), before a byte of the body is
//!    read;
//! 2. the 1 MiB compressed cap, while reading;
//! 3. decompression, bounded at 8 MiB, and validation ([`super::ingest`]);
//! 4. the per-device rate limit (30 a minute), now that the device is known;
//! 5. for a report batch only, the per-address daily report budget
//!    ([`super::ReportBudget`]), released again if storing then fails;
//! 6. the daily per-device quota and storage ([`super::PlayerLogs::ingest`]).
//!
//! Steps 5 and 6 run in a task of their own that the handler awaits: hyper
//! drops a handler whose client went away (Bandit lets it finish), and a
//! batch half done would keep its budget or quota charge without its file.

use std::net::IpAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::RETRY_AFTER;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};

use super::ingest::{self, Batch, DecodeError};
use super::{IngestError, Ingested, PlayerLogs};
use crate::AppState;
use crate::ops::body::read_limited;
use crate::ops::{ClientIp, bare_response, json_response};
use crate::pairing::json_string;

/// The compressed body cap (`@max_compressed_bytes`).
pub const MAX_COMPRESSED_BYTES: usize = 1_048_576;
/// The decompressed cap (`@max_decompressed_bytes`).
pub const MAX_DECOMPRESSED_BYTES: usize = 8 * 1_048_576;
const WINDOW: Duration = Duration::from_mins(1);
const IP_LIMIT: u32 = 120;
const DEVICE_LIMIT: u32 = 30;

/// Why the handler turned a batch away.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Rejection {
    RateLimited,
    TooLarge,
    InvalidGzip,
    InvalidMeta,
    NoRecords,
    ReportBudgetExceeded(u64),
    Ingest(IngestError),
}

impl From<DecodeError> for Rejection {
    fn from(error: DecodeError) -> Self {
        match error {
            DecodeError::TooLarge => Rejection::TooLarge,
            DecodeError::InvalidGzip => Rejection::InvalidGzip,
            DecodeError::InvalidMeta => Rejection::InvalidMeta,
            DecodeError::NoRecords => Rejection::NoRecords,
        }
    }
}

pub async fn post_player_logs(
    State(state): State<AppState>,
    ClientIp(address): ClientIp,
    req: Request,
) -> Response {
    let now = state.clock.now();
    match accept(&state, address, now, req.into_body()).await {
        Ok((kind, result)) => {
            state.metrics.inc(
                "metadata_relay_player_logs_batches_total",
                &[("kind", &kind)],
            );
            match result {
                Ingested::Stream => bare_response(StatusCode::NO_CONTENT, Body::empty()),
                Ingested::Report(code) => json_response(
                    StatusCode::CREATED,
                    format!("{{\"code\":{}}}", json_string(&code)),
                ),
            }
        }
        Err(rejection) => reject(&state, &rejection),
    }
}

async fn accept(
    state: &AppState,
    address: IpAddr,
    now: DateTime<Utc>,
    body: Body,
) -> Result<(String, Ingested), Rejection> {
    limit(state, &format!("player_logs:ip:{address}"), IP_LIMIT)?;
    let body = read_limited(body, MAX_COMPRESSED_BYTES)
        .await
        .map_err(|_| Rejection::TooLarge)?;
    let now_ms = now.timestamp_millis();
    let batch =
        tokio::task::spawn_blocking(move || ingest::decode(&body, MAX_DECOMPRESSED_BYTES, now_ms))
            .await
            .map_err(|_| Rejection::InvalidGzip)??;
    limit(
        state,
        &format!("player_logs:device:{}", batch.meta.device_id),
        DEVICE_LIMIT,
    )?;
    let state = state.clone();
    match tokio::spawn(async move { commit(&state, address, now, batch).await }).await {
        Ok(result) => result,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(e) => Err(Rejection::Ingest(IngestError::Storage(e.to_string()))),
    }
}

/// The budget, quota and storage of an accepted batch, run to the end even
/// when the client is gone.
async fn commit(
    state: &AppState,
    address: IpAddr,
    now: DateTime<Utc>,
    batch: Batch,
) -> Result<(String, Ingested), Rejection> {
    let is_report = batch.meta.kind == "report";
    if is_report {
        state
            .report_budget
            .reserve(address, batch.size, now)
            .map_err(|e| Rejection::ReportBudgetExceeded(e.retry_after))?;
    }
    let result = store(state, &batch).await;
    if result.is_err() && is_report {
        state.report_budget.release(address, batch.size, now);
    }
    Ok((batch.meta.kind.clone(), result.map_err(Rejection::Ingest)?))
}

async fn store(state: &AppState, batch: &Batch) -> Result<Ingested, IngestError> {
    PlayerLogs::from_state(state)
        .ingest(batch, state.clock.now())
        .await
}

fn limit(state: &AppState, key: &str, max: u32) -> Result<(), Rejection> {
    state
        .rate_limiter
        .check(key, max, WINDOW)
        .map_err(|_| Rejection::RateLimited)
}

fn reject(state: &AppState, rejection: &Rejection) -> Response {
    state.metrics.inc(
        "metadata_relay_player_logs_rejected_total",
        &[("reason", label(rejection))],
    );
    if let Rejection::Ingest(IngestError::Storage(detail)) = rejection {
        tracing::error!("[PlayerLogs] Could not store a batch: {detail}");
    }
    let (status, message, retry_after) = describe(rejection);
    let mut resp = json_response(status, format!("{{\"error\":{}}}", json_string(message)));
    if let Some(seconds) = retry_after {
        resp.headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from(seconds));
    }
    resp
}

fn describe(rejection: &Rejection) -> (StatusCode, &'static str, Option<u64>) {
    match rejection {
        Rejection::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "Too many requests", Some(60)),
        Rejection::Ingest(IngestError::QuotaExceeded(seconds))
        | Rejection::ReportBudgetExceeded(seconds) => (
            StatusCode::TOO_MANY_REQUESTS,
            "Daily log quota reached",
            Some(*seconds),
        ),
        Rejection::TooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "Body too large", None),
        Rejection::InvalidGzip => (
            StatusCode::BAD_REQUEST,
            "The body must be gzipped NDJSON",
            None,
        ),
        Rejection::InvalidMeta => (
            StatusCode::BAD_REQUEST,
            "The first line must be a valid meta object",
            None,
        ),
        Rejection::NoRecords => (StatusCode::BAD_REQUEST, "No valid log records", None),
        Rejection::Ingest(IngestError::UnknownReport) => (
            StatusCode::BAD_REQUEST,
            "Unknown or expired report code",
            None,
        ),
        Rejection::Ingest(IngestError::Storage(_)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Could not store the logs",
            None,
        ),
    }
}

fn label(rejection: &Rejection) -> &'static str {
    match rejection {
        Rejection::RateLimited => "rate_limited",
        Rejection::TooLarge => "too_large",
        Rejection::InvalidGzip => "invalid_gzip",
        Rejection::InvalidMeta => "invalid_meta",
        Rejection::NoRecords => "no_records",
        Rejection::ReportBudgetExceeded(_) => "report_budget_exceeded",
        Rejection::Ingest(IngestError::QuotaExceeded(_)) => "quota_exceeded",
        Rejection::Ingest(IngestError::UnknownReport) => "unknown_report",
        Rejection::Ingest(IngestError::Storage(_)) => "storage",
    }
}
