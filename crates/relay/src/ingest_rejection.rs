//! `MetadataRelay.IngestRejection`: records why an ingest request
//! (`POST /crashes/report`, `POST /feedback`) was turned away, as a counter
//! plus one log line saying who sent it.
//!
//! The counter is `metadata_relay_ingest_rejected_total{endpoint, reason}`,
//! both labels from closed sets: `endpoint` is `crash_reports`, `feedback`, or
//! `other` for any other path whose JSON body failed to parse; `reason` is a
//! [`Reason`].
//!
//! The log line is one `[Ingest] rejected` line per rejection, at warning
//! (error for `store_failed`); a `rate_limited` rejection is counted but not
//! logged. It carries the body's size (`Content-Length`), content type, user
//! agent, the `CF-Connecting-IP` header, the resolved client address, and the
//! body's `source` and `version` fields when they are strings, each quoted by
//! Elixir's `inspect` so a caller-chosen value cannot break the line or forge
//! a field. Absent values are left out. Never the body itself.

use std::net::IpAddr;

use axum::http::HeaderMap;
use axum::http::request::Parts;
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::AppState;
use crate::inspect;
use crate::ops::body::BodyParams;
use crate::ops::client_ip;
use crate::ops::middleware::ParserError;

/// The counter's name.
pub const METRIC: &str = "metadata_relay_ingest_rejected_total";

/// Why a request was rejected (`@reasons`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Validation,
    MessageTooLong,
    NotJson,
    TooLarge,
    RateLimited,
    StoreFailed,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Validation => "validation",
            Reason::MessageTooLong => "message_too_long",
            Reason::NotJson => "not_json",
            Reason::TooLarge => "too_large",
            Reason::RateLimited => "rate_limited",
            Reason::StoreFailed => "store_failed",
        }
    }
}

/// The `detail` argument: a short server-written explanation.
#[derive(Debug, Clone, Copy)]
pub enum Detail<'a> {
    /// A string, logged as `inspect(String.slice(value, 0, 300))`.
    Text(&'a str),
    /// Any other term, logged as `inspect(value, limit: 20)`.
    Term(&'a Value),
    /// A term already rendered the way `inspect` would (an error the caller
    /// formatted itself); logged as is.
    Inspected(&'a str),
}

/// What `record` reads from the conn.
#[derive(Debug, Clone, Copy)]
pub struct Caller<'a> {
    /// `conn.request_path`: the raw path.
    pub path: &'a str,
    pub headers: &'a HeaderMap,
    /// `MetadataRelay.ClientIp.resolve(conn)`.
    pub client_ip: IpAddr,
    /// `conn.body_params`, when the body was parsed.
    pub body: Option<&'a BodyParams>,
}

impl<'a> Caller<'a> {
    /// The caller of a request, as its parts stand (`body_params` from the
    /// [`BodyParams`] extension, if any).
    pub fn from_parts(state: &AppState, parts: &'a Parts) -> Caller<'a> {
        Caller {
            path: parts.uri.path(),
            headers: &parts.headers,
            client_ip: client_ip::resolve(
                client_ip::peer(parts),
                &parts.headers,
                &state.config.trusted_proxy_cidrs,
            ),
            body: parts.extensions.get::<BodyParams>(),
        }
    }
}

/// `IngestRejection.record/4`: counts and logs one rejection.
pub fn record(
    state: &AppState,
    caller: &Caller<'_>,
    reason: Reason,
    status: u16,
    detail: Option<Detail<'_>>,
) {
    let endpoint = endpoint(caller.path);
    state.metrics.inc(
        METRIC,
        &[("endpoint", endpoint), ("reason", reason.as_str())],
    );
    if reason == Reason::RateLimited {
        return;
    }
    let line = log_line(caller, endpoint, reason, status, detail);
    if reason == Reason::StoreFailed {
        tracing::error!("{line}");
    } else {
        tracing::warn!("{line}");
    }
}

/// `IngestRejection.record_parser_error/2`: a body the endpoint's parser
/// refused. A malformed JSON body is `not_json` (400), one over the limit
/// `too_large` (413); any other parser error is ignored. The body was never
/// parsed, so the line has no `source` or `version`.
pub fn record_parser_error(state: &AppState, parts: &Parts, error: ParserError) {
    let (reason, status) = match error {
        ParserError::Parse => (Reason::NotJson, 400),
        ParserError::TooLarge => (Reason::TooLarge, 413),
        _ => return,
    };
    let mut caller = Caller::from_parts(state, parts);
    caller.body = None;
    record(state, &caller, reason, status, None);
}

fn endpoint(path: &str) -> &'static str {
    match path {
        "/crashes/report" => "crash_reports",
        "/feedback" => "feedback",
        _ => "other",
    }
}

/// The `[Ingest] rejected` line.
pub fn log_line(
    caller: &Caller<'_>,
    endpoint: &str,
    reason: Reason,
    status: u16,
    detail: Option<Detail<'_>>,
) -> String {
    let client_ip = caller.client_ip.to_string();
    let fields = [
        Some("[Ingest] rejected".to_owned()),
        Some(format!("endpoint={endpoint}")),
        Some(format!("status={status}")),
        Some(format!("reason={}", reason.as_str())),
        field("path", Some(caller.path), 100),
        detail.map(|detail| format!("detail={}", detail_text(detail))),
        field(
            "bytes",
            header(caller.headers, "content-length").as_deref(),
            20,
        ),
        field(
            "content_type",
            header(caller.headers, "content-type").as_deref(),
            100,
        ),
        field(
            "user_agent",
            header(caller.headers, "user-agent").as_deref(),
            200,
        ),
        field(
            "cf_connecting_ip",
            header(caller.headers, "cf-connecting-ip").as_deref(),
            64,
        ),
        field("client_ip", Some(&client_ip), 64),
        field("source", body_field(caller.body, "source"), 40),
        field("version", body_field(caller.body, "version"), 40),
    ];
    fields.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

fn detail_text(detail: Detail<'_>) -> String {
    match detail {
        Detail::Text(text) => quoted(text, 300),
        Detail::Term(value) => inspect::value_with_limit(value, 20),
        Detail::Inspected(text) => text.to_owned(),
    }
}

fn field(name: &str, value: Option<&str>, limit: usize) -> Option<String> {
    value.map(|value| format!("{name}={}", quoted(value, limit)))
}

/// `inspect(String.slice(value, 0, limit))`.
fn quoted(value: &str, limit: usize) -> String {
    let sliced: String = value.graphemes(true).take(limit).collect();
    inspect::value(&Value::String(sliced))
}

/// The first value of a request header. A value that is not UTF-8 is read
/// lossily (Elixir would inspect it as a binary).
fn header(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
}

fn body_field<'a>(body: Option<&'a BodyParams>, key: &str) -> Option<&'a str> {
    body.and_then(|params| params.get(key))
        .and_then(Value::as_str)
}
