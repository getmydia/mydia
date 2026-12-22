//! Single-range file responses, ported from `MydiaWeb.Api.RangeHelper`.

use std::io::SeekFrom;
use std::path::Path;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

use crate::mime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeSpec {
    /// No `Range` header: the whole file.
    Full,
    /// An inclusive byte range, already clamped to the file.
    Partial { start: u64, end: u64 },
    /// A header that is present but unusable.
    Unsatisfiable,
}

/// How much of the file each body chunk carries (`ReaderStream`'s 4 KiB
/// default means a syscall and a frame per 4 KiB of video).
pub const READ_CHUNK: usize = 64 * 1024;

/// Parses a `Range` header against a file of `size` bytes. Only a single
/// range is supported: `bytes=a-b` (`b` clamped to EOF), `bytes=a-` and
/// `bytes=-N` (the last N bytes, the whole file when N exceeds it). Anything
/// else, a multi-range header, an empty header, and any range on an empty
/// file are unsatisfiable.
pub fn parse(header: Option<&str>, size: u64) -> RangeSpec {
    let Some(header) = header else {
        return RangeSpec::Full;
    };
    parse_bytes(header, size).map_or(RangeSpec::Unsatisfiable, |(start, end)| {
        RangeSpec::Partial { start, end }
    })
}

fn number(text: &str) -> Option<u64> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn parse_bytes(header: &str, size: u64) -> Option<(u64, u64)> {
    if size == 0 {
        return None;
    }
    let spec = header.strip_prefix("bytes=")?;
    let parts: Vec<&str> = spec.split('-').collect();
    let last = size - 1;
    match parts.as_slice() {
        ["", length] => {
            let length = number(length).filter(|n| *n > 0)?;
            Some((size.saturating_sub(length), last))
        }
        [start, ""] => {
            let start = number(start).filter(|s| *s < size)?;
            Some((start, last))
        }
        [start, end] => {
            let (start, end) = (number(start)?, number(end)?);
            (start <= end && start < size).then_some((start, end.min(last)))
        }
        _ => None,
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    let mut response = Response::new(Body::from(
        serde_json::json!({ "error": message }).to_string(),
    ));
    *response.status_mut() = status;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

fn number_header(value: u64) -> HeaderValue {
    HeaderValue::from(value)
}

/// Serves `path` honouring a single-range `Range` header: 200 with the whole
/// file, 206 for a range, 416 (`Content-Range: bytes */<size>`) for an
/// unusable one, 404 when the file is gone. The file is stat'ed now, so a
/// file that changed since it was probed is served as it is. HEAD sends the
/// same headers without a body. `extra` headers are added first; the
/// range, length and `Accept-Ranges` headers always win, and `Content-Type`
/// is the extension's MIME type unless `extra` sets one.
pub async fn respond(
    path: &Path,
    method: &Method,
    headers: &HeaderMap,
    extra: HeaderMap,
) -> Response {
    let mut file = match tokio::fs::File::open(path).await {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return json_error(StatusCode::NOT_FOUND, "File not found");
        }
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not open media file");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "File could not be read");
        }
    };
    let size = match file.metadata().await {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return json_error(StatusCode::NOT_FOUND, "File not found"),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "could not stat media file");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "File could not be read");
        }
    };

    let range = match headers.get(header::RANGE) {
        None => None,
        Some(value) => Some(value.to_str().unwrap_or("")),
    };
    let (status, start, len) = match parse(range, size) {
        RangeSpec::Full => (StatusCode::OK, 0, size),
        RangeSpec::Partial { start, end } => (StatusCode::PARTIAL_CONTENT, start, end - start + 1),
        RangeSpec::Unsatisfiable => {
            let mut response =
                json_error(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range request");
            if let Ok(value) = HeaderValue::from_str(&format!("bytes */{size}")) {
                response.headers_mut().insert(header::CONTENT_RANGE, value);
            }
            return response;
        }
    };

    let body = if *method == Method::HEAD || len == 0 {
        Body::empty()
    } else {
        if start > 0 && file.seek(SeekFrom::Start(start)).await.is_err() {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "File could not be read");
        }
        Body::from_stream(ReaderStream::with_capacity(file.take(len), READ_CHUNK))
    };

    let mut response = Response::new(body);
    *response.status_mut() = status;
    let out = response.headers_mut();
    *out = extra;
    if !out.contains_key(header::CONTENT_TYPE) {
        out.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(mime::for_path(path)),
        );
    }
    out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out.insert(header::CONTENT_LENGTH, number_header(len));
    if status == StatusCode::PARTIAL_CONTENT {
        let end = start + len - 1;
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")) {
            out.insert(header::CONTENT_RANGE, value);
        }
    }
    response
}
