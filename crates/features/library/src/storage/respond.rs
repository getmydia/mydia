//! Ranged HTTP responses for a [`Source`] (`RangeHelper.send_source_ranged/2`).
//! A local file goes through `mydia_media::range::respond`; an object is
//! stat'ed and its range proxied through Mydia (clients are never
//! redirected to a presigned URL), with the same 200/206/416/404 answers.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use futures::StreamExt as _;
use mydia_media::range::{self, RangeSpec};

use super::{Source, StorageErrorKind};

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

/// Serves `source` honouring a single-range `Range` header. `extra`
/// headers are added first; the range, length and `Accept-Ranges` headers
/// always win, and `Content-Type` is the extension's MIME type unless
/// `extra` sets one. HEAD answers from the stat and never reads the object.
pub async fn respond(
    source: &Source,
    method: &Method,
    headers: &HeaderMap,
    extra: HeaderMap,
) -> Response {
    if let Some(path) = source.local_path() {
        return range::respond(&path, method, headers, extra).await;
    }
    let size = match source.stat().await {
        Ok(entry) => entry.size,
        Err(e) if e.kind == StorageErrorKind::NotFound => {
            return json_error(StatusCode::NOT_FOUND, "File not found");
        }
        Err(e) => {
            tracing::warn!(path = %source.path, error = %e, "could not stat media object");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, "File could not be read");
        }
    };
    let range_header = headers.get(header::RANGE).map(|v| v.to_str().unwrap_or(""));
    let (status, start, len) = match range::parse(range_header, size) {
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
        match source.stream_range(start, len).await {
            Ok(stream) => {
                let path = source.path.clone();
                Body::from_stream(stream.map(move |chunk| {
                    chunk.map_err(|e| {
                        tracing::warn!(path = %path, error = %e, "media object stream failed");
                        std::io::Error::other(e.message)
                    })
                }))
            }
            Err(e) if e.kind == StorageErrorKind::NotFound => {
                return json_error(StatusCode::NOT_FOUND, "File not found");
            }
            Err(e) => {
                tracing::warn!(path = %source.path, error = %e, "could not read media object");
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, "File could not be read");
            }
        }
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let out = response.headers_mut();
    *out = extra;
    if !out.contains_key(header::CONTENT_TYPE) {
        out.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(mydia_media::mime::for_path(std::path::Path::new(
                &source.path,
            ))),
        );
    }
    out.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    if status == StatusCode::PARTIAL_CONTENT {
        let end = start + len - 1;
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")) {
            out.insert(header::CONTENT_RANGE, value);
        }
    }
    response
}
