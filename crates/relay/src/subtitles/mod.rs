//! `/api/v1/subtitles/*` (`SubDL`): `SubDL.Client`, `SubDL.FileId`,
//! `SubDL.Handler`, `Subtitles.Archive` and the router's subtitle routes
//! (`handle_subtitles_request/2`, `send_upstream_error/3`, the download
//! route's own branches, `relay_base_url/1`).
//!
//! The search is the one `POST` the response cache stores (Task 9 layer):
//! only a 2xx is cached, and a search that found nothing (`{"subtitles":
//! []}`) is kept for an hour. An upstream anomaly is therefore a 500 here,
//! never an empty 200. `download-url` and `download` are never cached.
//!
//! An `id` path segment with a malformed percent escape is an invalid id
//! (400 `Invalid subtitle id`). Elixir's `URI.decode/1` keeps such an escape
//! as is (Plug 1.20.4 no longer raises on it), and `%` is never part of a
//! valid file id, so the pinned relay answers the same 400.

pub mod archive;
pub mod client;
pub mod file_id;
pub mod handler;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, HOST, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use serde_json::json;

use self::client::ClientError;
use self::handler::SubtitleError;
use crate::AppState;
use crate::ops::body::BodyParams;
use crate::ops::{bare_response, json_response};
use crate::proxy::tmdb::internal_server_error;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/subtitles/search", post(search))
        .route("/api/v1/subtitles/download-url/{id}", get(download_url))
        .route("/api/v1/subtitles/download/{id}", get(download))
}

async fn search(State(state): State<AppState>, req: Request) -> Response {
    // A passed-through body (octet-stream, ndjson) leaves `body_params`
    // unfetched, and reading a key from it raises.
    let Some(BodyParams(params)) = req.extensions().get::<BodyParams>().cloned() else {
        return internal_server_error();
    };
    let result = handler::search(&state, &params).await;
    subtitles_response(&state, result)
}

async fn download_url(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let id = path_id(&uri);
    let base = relay_base_url(&state, &uri, &headers);
    let result = match id {
        Some(id) => handler::get_download_url(&id, &base),
        None => Err(SubtitleError::InvalidFileId),
    };
    subtitles_response(&state, result)
}

async fn download(State(state): State<AppState>, uri: Uri) -> Response {
    let result = match path_id(&uri) {
        Some(id) => handler::download(&state, &id).await,
        None => Err(SubtitleError::InvalidFileId),
    };
    match result {
        Ok((name, content)) => {
            count(&state, "ok");
            let mut resp = bare_response(StatusCode::OK, content);
            let headers = resp.headers_mut();
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream; charset=utf-8"),
            );
            // `safe_name/1` leaves only `[A-Za-z0-9._-]`.
            if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}\"")) {
                headers.insert(CONTENT_DISPOSITION, value);
            }
            resp
        }
        Err(SubtitleError::InvalidFileId) => {
            count(&state, "error");
            invalid_id()
        }
        Err(SubtitleError::Client(ClientError::RateLimited(retry_after))) => {
            count(&state, "error");
            rate_limited(retry_after)
        }
        // A subtitle pulled from SubDL after it was indexed: gone, not broken.
        Err(SubtitleError::Client(ClientError::HttpError { status: 404, .. })) => {
            count(&state, "error");
            json_response(
                StatusCode::NOT_FOUND,
                json!({
                    "error": "Subtitle not found",
                    "message": "This subtitle is no longer available from the provider."
                })
                .to_string(),
            )
        }
        Err(reason) => {
            count(&state, "error");
            // Logged rather than echoed: it can carry an upstream body.
            tracing::warn!(reason = %reason_text(&reason), "Subtitle download failed");
            json_response(
                StatusCode::BAD_GATEWAY,
                json!({
                    "error": "Subtitle unavailable",
                    "message": "The subtitle could not be retrieved from the provider."
                })
                .to_string(),
            )
        }
    }
}

/// `handle_subtitles_request/2`.
fn subtitles_response(
    state: &AppState,
    result: Result<serde_json::Value, SubtitleError>,
) -> Response {
    let reason = match result {
        Ok(body) => {
            count(state, "ok");
            return json_response(StatusCode::OK, body.to_string());
        }
        // Elixir raises before answering: Plug's 500, no metric.
        Err(SubtitleError::Raise) => return internal_server_error(),
        Err(reason) => reason,
    };
    count(state, "error");
    match reason {
        SubtitleError::Client(ClientError::NotConfigured) => json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({
                "error": "Service not configured",
                "message": "SubDL integration is not configured. Please set the SUBDL_API_KEY environment variable."
            })
            .to_string(),
        ),
        SubtitleError::InvalidFileId => invalid_id(),
        SubtitleError::InsufficientSearchCriteria => json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "Insufficient search criteria"}).to_string(),
        ),
        SubtitleError::Client(ClientError::RateLimited(retry_after)) => rate_limited(retry_after),
        SubtitleError::Client(ClientError::HttpError { status, body }) => {
            send_upstream_error(status, &body)
        }
        reason => {
            tracing::error!(reason = %reason_text(&reason), "SubDL request failed");
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "Internal server error"}).to_string(),
            )
        }
    }
}

/// `send_upstream_error/3`: the upstream body is logged, never forwarded
/// (the API host is where the relay's key goes, so its error text could
/// echo it), and the client gets a fixed message.
fn send_upstream_error(status: u16, body: &client::Body) -> Response {
    let detail: String = match body {
        client::Body::Json(value) => crate::inspect::value_with_limit(value, 20),
        client::Body::Binary(bytes) => format!("{:?}", String::from_utf8_lossy(bytes)),
    }
    .chars()
    .take(500)
    .collect();
    tracing::warn!(status, body = %detail, "SubDL returned an error status");
    let code = StatusCode::from_u16(client_status(status)).unwrap_or(StatusCode::BAD_GATEWAY);
    json_response(
        code,
        json!({
            "error": "Subtitle provider error",
            "message": "The subtitle provider returned an error."
        })
        .to_string(),
    )
}

/// `client_status/1`: a rejected key is the relay's problem (502), any other
/// error status is kept, anything else is a 502.
fn client_status(status: u16) -> u16 {
    match status {
        401 | 403 => 502,
        400..=599 => status,
        _ => 502,
    }
}

fn invalid_id() -> Response {
    json_response(
        StatusCode::BAD_REQUEST,
        json!({"error": "Invalid subtitle id"}).to_string(),
    )
}

fn rate_limited(retry_after: HeaderValue) -> Response {
    let mut resp = json_response(
        StatusCode::TOO_MANY_REQUESTS,
        json!({
            "error": "Too many requests",
            "message": "Rate limit exceeded. Please try again later."
        })
        .to_string(),
    );
    resp.headers_mut().insert(RETRY_AFTER, retry_after);
    resp
}

fn count(state: &AppState, status: &str) {
    state.metrics.inc(
        "metadata_relay_requests_total",
        &[("service", "subdl"), ("status", status)],
    );
}

fn reason_text(reason: &SubtitleError) -> String {
    match reason {
        SubtitleError::Client(ClientError::Decode(text)) => text.clone(),
        SubtitleError::Client(ClientError::Transport(e)) => crate::proxy::tmdb::transport_reason(e),
        SubtitleError::Archive(e) => format!(":{}", e.atom()),
        SubtitleError::UnexpectedUpstreamResponse => ":unexpected_upstream_response".to_owned(),
        SubtitleError::Client(ClientError::HttpError { status, .. }) => {
            format!("{{:http_error, {status}, ...}}")
        }
        other => other.to_string(),
    }
}

/// The `:id` path parameter (the last segment of the normalized path, still
/// escaped), percent-decoded once as Plug decodes path segments, to bytes
/// that need not be UTF-8; `None` for a malformed escape. axum's
/// `RawPathParams` would decode it already and refuse a non-UTF-8 result.
fn path_id(uri: &Uri) -> Option<Vec<u8>> {
    let raw = uri.path().rsplit('/').next()?;
    percent_decode(raw)
}

fn percent_decode(raw: &str) -> Option<Vec<u8>> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            out.push(u8::from_str_radix(text, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `relay_base_url/1`: `https://<PHX_HOST>` when set, else the request's own
/// `scheme://host:port` as Bandit derives them (an absolute request target,
/// else the `Host` header, with the scheme's default port).
fn relay_base_url(state: &AppState, uri: &Uri, headers: &HeaderMap) -> String {
    if let Some(host) = &state.config.phx_host {
        return format!("https://{host}");
    }
    let scheme = uri.scheme_str().unwrap_or("http");
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = if let Some(authority) = uri.authority() {
        (authority.host().to_owned(), authority.port_u16())
    } else {
        match headers.get(HOST) {
            Some(value) => parse_host_header(&String::from_utf8_lossy(value.as_bytes())),
            None => (String::new(), None),
        }
    };
    format!("{scheme}://{host}:{}", port.unwrap_or(default_port))
}

/// `Bandit.Headers.parse_hostlike_header!/1`. Bandit refuses a bad port with
/// a 400 before the router runs; here such a header is all host.
pub(crate) fn parse_host_header(value: &str) -> (String, Option<u16>) {
    let split = if value.starts_with('[') {
        value
            .split_once("]:")
            .map(|(host, port)| (format!("{host}]"), port))
    } else {
        value
            .split_once(':')
            .map(|(host, port)| (host.to_owned(), port))
    };
    match split {
        Some((host, port)) => match port.parse::<u16>() {
            Ok(port) => (host, Some(port)),
            Err(_) => (value.to_owned(), None),
        },
        None => (value.to_owned(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_header_parsing_matches_bandit() {
        assert_eq!(
            parse_host_header("localhost:4001"),
            ("localhost".into(), Some(4001))
        );
        assert_eq!(
            parse_host_header("relay.example"),
            ("relay.example".into(), None)
        );
        assert_eq!(parse_host_header("[::1]:80"), ("[::1]".into(), Some(80)));
        assert_eq!(parse_host_header("[::1]"), ("[::1]".into(), None));
    }

    #[test]
    fn percent_decoding_of_path_segments() {
        assert_eq!(percent_decode("a%2Fb").unwrap(), b"a/b");
        assert_eq!(percent_decode("abc").unwrap(), b"abc");
        assert!(percent_decode("a%zz").is_none());
        assert!(percent_decode("a%2").is_none());
    }
}
