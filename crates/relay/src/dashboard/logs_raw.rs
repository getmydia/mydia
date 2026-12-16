//! `GET /logs/raw` (`MetadataRelayWeb.LogsRawController`): a device's or a
//! report's logs as plain text, for curl, grep and agents. See
//! [`crate::player_logs::query`] for the parameters.
//!
//! The answer is chunked (`send_chunked`, so [`Chunked`]) and built one
//! stored file at a time: a blocking task reads one file's lines and sends
//! the matching ones in batches of 500 through a channel of one batch, so
//! memory stays flat whatever the window. The header line is the first chunk;
//! `-- truncated --` follows the last line when `max_lines` cut the output.
//! A file the index names but the disk lacks is skipped; one that fails
//! mid-read ends the response abruptly, as Elixir's raise does once the
//! chunked answer has started. A client that goes away stops the reading.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io;

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::header::{ACCEPT, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::Response;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

use super::error_page;
use crate::AppState;
use crate::inspect;
use crate::ops::body::parse_urlencoded;
use crate::ops::compression::Chunked;
use crate::ops::middleware::prefers_html;
use crate::ops::text_response;
use crate::player_logs::query::{self, ChunkRef, LEVEL_ERROR, Query, QueryError};
use crate::player_logs::{PlayerLogs, Store};

/// `@batch_lines`.
pub const BATCH_LINES: usize = 500;

const TRUNCATED: &str = "-- truncated --\n";

type Chunk = Result<Bytes, io::Error>;

/// `show/2`.
pub async fn show(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let html = prefers_html(headers.get(ACCEPT));
    let params = uri
        .query()
        .and_then(|q| parse_urlencoded(q).ok())
        .unwrap_or(Value::Null);
    match parse(&params, state.clock.now().timestamp_millis()) {
        Ok(query) => stream(&state, query, html).await,
        Err(error) => refusal(&error, html),
    }
}

/// `Query.parse/2` on the request's parameters as Plug decodes them, where
/// a value may be a list or a map: a `since`, `until` or `level` that is not
/// a string is refused as Elixir's clauses refuse it, in the same order; any
/// other non-string reads as absent (`target/1`, `tags/1` and
/// `blank_to_nil/1` ignore it).
pub fn parse(params: &Value, now_ms: i64) -> Result<Query, QueryError> {
    let strings: HashMap<String, String> = params
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
        .collect();
    let has_target = ["code", "device"]
        .iter()
        .any(|k| strings.get(*k).is_some_and(|v| !v.is_empty()));
    if has_target {
        for key in ["since", "until"] {
            match params.get(key) {
                Some(Value::String(value)) => {
                    query::time(Some(value), now_ms)?;
                }
                Some(other) => {
                    return Err(QueryError::Invalid(format!(
                        "Could not read {} as a time",
                        inspect::value(other)
                    )));
                }
                None => {}
            }
        }
        if params.get("level").is_some_and(|v| !v.is_string()) {
            return Err(QueryError::Invalid(LEVEL_ERROR.to_owned()));
        }
    }
    Query::parse(&strings, now_ms)
}

/// The answer to a query that parsed: its source's refusal, or the chunked
/// lines. Public so tests can set `max_lines` (Elixir's `raw_max_lines`).
pub async fn stream(state: &AppState, query: Query, html: bool) -> Response {
    let logs = PlayerLogs::from_state(state);
    let (header, chunks) = match query::source(&logs, &query).await {
        Ok(found) => found,
        Err(error) => return refusal(&error, html),
    };
    let (tx, rx) = mpsc::channel::<Chunk>(1);
    let store = logs.store().clone();
    tokio::spawn(produce(store, header, chunks, query, tx));
    let mut resp = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp.extensions_mut().insert(Chunked);
    resp
}

/// The error mapping of `show/2` (and the 500 of a raise).
fn refusal(error: &QueryError, html: bool) -> Response {
    match error {
        QueryError::Invalid(message) => {
            text_response(StatusCode::BAD_REQUEST, format!("{message}\n"))
        }
        QueryError::NotFound => {
            text_response(StatusCode::NOT_FOUND, "No logs for that device or code\n")
        }
        QueryError::Ambiguous(devices) => {
            let mut body = String::from("Several devices have that name; pass one of these IDs:\n");
            for device in devices {
                let _ = writeln!(
                    body,
                    "  {}  last seen {}",
                    device.device_id,
                    device.last_seen_at.get().format("%Y-%m-%dT%H:%M:%SZ")
                );
            }
            text_response(StatusCode::CONFLICT, body)
        }
        QueryError::Db(db) => {
            tracing::error!(error = %db, "GET /logs/raw failed");
            error_page(StatusCode::INTERNAL_SERVER_ERROR, html)
        }
    }
}

/// Where the output stands after a file.
enum Step {
    /// Lines written so far.
    Cont(usize),
    Truncated,
    /// The client went away, or a file failed mid-read.
    Stop,
}

/// `stream_chunks/3` after the header.
async fn produce(
    store: Store,
    header: String,
    chunks: Vec<ChunkRef>,
    query: Query,
    tx: mpsc::Sender<Chunk>,
) {
    if tx.send(Ok(Bytes::from(header))).await.is_err() {
        return;
    }
    let query = std::sync::Arc::new(query);
    let mut count = 0;
    for chunk in chunks {
        let (store, query, sender) = (store.clone(), query.clone(), tx.clone());
        let step = tokio::task::spawn_blocking(move || {
            send_file(&store, &chunk.path, &query, count, &sender)
        })
        .await
        .unwrap_or(Step::Stop);
        match step {
            Step::Cont(n) => count = n,
            Step::Truncated => {
                let _ = tx.send(Ok(Bytes::from_static(TRUNCATED.as_bytes()))).await;
                return;
            }
            Step::Stop => return,
        }
    }
}

/// `send_chunk/4`: one file's matching lines, in batches of
/// [`BATCH_LINES`], until `max_lines`.
fn send_file(
    store: &Store,
    path: &str,
    query: &Query,
    count: usize,
    tx: &mpsc::Sender<Chunk>,
) -> Step {
    // `File.Error`: an index row whose file is gone is skipped.
    let Ok(lines) = store.stream_lines(path) else {
        return Step::Cont(count);
    };
    let mut count = count;
    let mut batch: Vec<Value> = Vec::with_capacity(BATCH_LINES);
    for line in lines {
        let line = match line {
            Ok(line) => line,
            Err(error) => {
                tracing::error!(%error, path, "GET /logs/raw could not read a log file");
                let _ = tx.blocking_send(Err(error));
                return Step::Stop;
            }
        };
        let record = serde_json::from_slice::<Value>(&line).ok();
        if !query.matches(record.as_ref()) {
            continue;
        }
        if let Some(record) = record {
            batch.push(record);
        }
        if batch.len() == BATCH_LINES {
            match emit(&mut batch, query, count, tx) {
                Step::Cont(n) => count = n,
                stop => return stop,
            }
        }
    }
    if batch.is_empty() {
        return Step::Cont(count);
    }
    emit(&mut batch, query, count, tx)
}

/// One batch: as much of it as `max_lines` leaves room for.
fn emit(batch: &mut Vec<Value>, query: &Query, count: usize, tx: &mpsc::Sender<Chunk>) -> Step {
    let room = query.max_lines.saturating_sub(count);
    let truncated = batch.len() > room;
    let taken = batch.len().min(room);
    let text: String = batch[..taken].iter().map(query::format_line).collect();
    batch.clear();
    if !text.is_empty() && tx.blocking_send(Ok(Bytes::from(text))).is_err() {
        return Step::Stop;
    }
    if truncated {
        Step::Truncated
    } else {
        Step::Cont(count + taken)
    }
}
