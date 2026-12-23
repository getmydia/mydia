//! Response compression as Bandit 1.15 does it (`Bandit.Compression`, called
//! from `Bandit.Adapter.send_resp/4` and `send_chunked/3`). The relay's
//! endpoint sets no `http:` compression option, so every default applies.
//!
//! This is the outermost layer of the endpoint stack, outside the response
//! cache, so cached bodies stay as stored.
//!
//! # What Bandit does
//!
//! * The client's `accept-encoding` (the first header line) is parsed per
//!   RFC 9110 with q-values (`q=0` refuses a coding, `*` covers the rest, a
//!   malformed or overlong q reads as 1) and matched against the response
//!   encodings in Bandit's own order: `zstd` (present on OTP 28, which the
//!   relay image runs), `gzip`, `x-gzip`, `deflate`. The first one the client
//!   accepts is used. `identity` and `br` are not response encodings.
//! * Every response but a 204 gets `vary: accept-encoding` appended (a
//!   second `vary` line when one exists) unless a `vary` already names the
//!   token, compressed or not, with or without an `accept-encoding` request.
//!   A chunked response that declared a `content-length` is left entirely
//!   alone (no `vary` either), as is a file sent with `send_file`.
//! * A response is compressed unless its status is 204, 206 or 304, it has a
//!   `content-encoding`, a strong `etag` (anything not starting `W/`), a
//!   `cache-control` token `no-transform`, a body under 300 bytes (an empty
//!   one never) or an incompressible media type (the parameters cut at `;`,
//!   trimmed, ASCII-lowercased; none means compressible).
//! * `HEAD` is routed as `GET` (`Plug.Head`), so the full body is compressed
//!   and its compressed length is the `content-length` of the answer, which
//!   carries no body. An empty body adds no `content-length` to a `HEAD`.
//! * A chunked response ([`Chunked`], Plug's `send_chunked`) is compressed
//!   whatever its length, but only with `deflate` and only when `deflate` is
//!   the client's first choice: Bandit does not offer gzip or zstd for
//!   chunked responses (`compress_chunked` is off, and zstd streaming needs
//!   OTP 29). Each chunk is flushed so a client can decode it at once.
//!
//! Compressed bytes are not Bandit's (zlib, gzip and zstd levels are the
//! defaults of `:zlib` and `:zstd`, but the implementations differ): the
//! encoding choice and the headers are what match.

use std::io::Write as _;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::Request;
use axum::http::header::{
    ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_LENGTH, CONTENT_TYPE, ETAG, VARY,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::{Compress, Compression, FlushCompress, Status};
use hyper::body::Frame;

/// Marks a response as one Plug sends with `send_chunked`: no length is
/// known up front. A route that streams its answer inserts it into the
/// response's extensions.
#[derive(Debug, Clone, Copy)]
pub struct Chunked;

/// Marks a response as a file Plug sends with `send_file` (`Plug.Static`):
/// Bandit neither compresses it nor adds `vary`, and keeps its
/// `content-length` for a `HEAD`, whose body it drops.
#[derive(Debug, Clone, Copy)]
pub struct SendFile;

/// `@default_compress_threshold`.
pub const THRESHOLD: usize = 300;

/// The response encodings in Bandit's order (`@accepted_encodings`).
pub const RESPONSE_ENCODINGS: [&str; 4] = ["zstd", "gzip", "x-gzip", "deflate"];

/// `@incompressible_content_types`.
const INCOMPRESSIBLE: [&str; 31] = [
    "application/gzip",
    "application/octet-stream",
    "application/vnd.rar",
    "application/x-7z-compressed",
    "application/x-bzip2",
    "application/x-gzip",
    "application/x-rar-compressed",
    "application/x-xz",
    "application/zip",
    "application/zstd",
    "audio/aac",
    "audio/flac",
    "audio/mp4",
    "audio/mpeg",
    "audio/ogg",
    "audio/opus",
    "audio/webm",
    "font/woff",
    "font/woff2",
    "image/avif",
    "image/gif",
    "image/heic",
    "image/heif",
    "image/jpeg",
    "image/png",
    "image/webp",
    "video/mp4",
    "video/mpeg",
    "video/ogg",
    "video/quicktime",
    "video/webm",
];

/// `Plug.Conn.Utils.list/1`: comma separated, spaces and tabs stripped (and
/// a leading `\r\n`), empty elements dropped.
fn list(value: &str) -> Vec<&str> {
    value
        .split(',')
        .map(|element| {
            let mut s = element;
            loop {
                if let Some(rest) = s.strip_prefix("\r\n") {
                    s = rest;
                } else if let Some(rest) = s.strip_prefix([' ', '\t']) {
                    s = rest;
                } else {
                    break;
                }
            }
            s.trim_end_matches([' ', '\t'])
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// `Float.parse/1` of the whole input's prefix: `[+-]? digits ("." digits)?
/// ([eE] [+-]? digits)?`. `None` is `:error` (no leading digits, or a value
/// that overflows).
fn float_prefix(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let int_start = i;
    while b.get(i).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    if i == int_start {
        return None;
    }
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let exp_start = j;
        while b.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        if j > exp_start {
            i = j;
        }
    }
    let value: f64 = s[..i].parse().ok()?;
    value.is_finite().then_some(value)
}

/// `quality_value/1`: the first `q=<value>` parameter (a value over five
/// bytes, or one `Float.parse/1` rejects, reads as 1).
fn quality_value(params: &[&str]) -> f64 {
    for param in params {
        let param = param.trim().to_ascii_lowercase();
        let mut parts = param.split('=');
        if let (Some("q"), Some(value), None) = (parts.next(), parts.next(), parts.next()) {
            return if value.len() <= 5 {
                float_prefix(value).unwrap_or(1.0)
            } else {
                1.0
            };
        }
    }
    1.0
}

/// `Bandit.Compression.negotiate_content_encodings/2`: the response
/// encodings the client accepts, in Bandit's order.
pub fn negotiate(accept_encoding: Option<&str>) -> Vec<&'static str> {
    let Some(accept_encoding) = accept_encoding else {
        return Vec::new();
    };
    let accepted: Vec<(String, f64)> = list(accept_encoding)
        .into_iter()
        .map(|element| {
            let mut parts = element.split(';');
            let coding = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
            let params: Vec<&str> = parts.collect();
            (coding, quality_value(&params))
        })
        .collect();
    let wildcard = accepted.iter().find(|(c, _)| c == "*").map(|(_, q)| *q);
    RESPONSE_ENCODINGS
        .into_iter()
        .filter(
            |encoding| match accepted.iter().find(|(c, _)| c == encoding) {
                Some((_, q)) => *q > 0.0,
                None => wildcard.is_some_and(|q| q > 0.0),
            },
        )
        .collect()
}

/// `Bandit.Headers.header_contains_token?/3`.
fn has_token(headers: &HeaderMap, name: &axum::http::HeaderName, token: &str) -> bool {
    headers.get_all(name).iter().any(|value| {
        list(&String::from_utf8_lossy(value.as_bytes()))
            .iter()
            .any(|member| member.to_ascii_lowercase() == token)
    })
}

/// `compressible_content_type?/2`.
fn compressible_content_type(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(CONTENT_TYPE) else {
        return true;
    };
    let value = String::from_utf8_lossy(value.as_bytes());
    let media = value.split(';').next().unwrap_or_default().trim();
    let media = media.to_ascii_lowercase();
    !INCOMPRESSIBLE.contains(&media.as_str())
}

/// `response_has_strong_etag/1`.
fn strong_etag(headers: &HeaderMap) -> bool {
    headers
        .get(ETAG)
        .is_some_and(|v| !v.as_bytes().starts_with(b"W/"))
}

/// Bodies above this are compressed on a blocking thread.
pub const BLOCKING_THRESHOLD: usize = 64 * 1024;

/// The first acceptable encoding that can be started, with its output.
fn first_encoding(encodings: &[&'static str], input: &[u8]) -> Option<(&'static str, Vec<u8>)> {
    encodings
        .iter()
        .find_map(|e| compress_bytes(e, input).map(|c| (*e, c)))
}

fn compress_bytes(encoding: &str, input: &[u8]) -> Option<Vec<u8>> {
    match encoding {
        "zstd" => zstd::bulk::compress(input, 0).ok(),
        "gzip" | "x-gzip" => {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(input).ok()?;
            encoder.finish().ok()
        }
        "deflate" => {
            let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(input).ok()?;
            encoder.finish().ok()
        }
        _ => None,
    }
}

/// The endpoint's outermost layer: Bandit's response compression and, for a
/// `HEAD`, the answer without its body.
pub async fn compress(req: Request, next: Next) -> Response {
    let head = req.method() == Method::HEAD;
    let encodings = negotiate(
        req.headers()
            .get(ACCEPT_ENCODING)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .as_deref(),
    );
    let resp = next.run(req).await;
    let (mut parts, body) = resp.into_parts();
    if parts.extensions.get::<SendFile>().is_some() {
        let body = if head { Body::empty() } else { body };
        return Response::from_parts(parts, body);
    }
    let status = parts.status;
    let streamed = parts.extensions.get::<Chunked>().is_some();

    // `send_chunked` with a declared length skips `Compression.new/5`.
    let skips_compression = streamed && parts.headers.contains_key(CONTENT_LENGTH);
    if !skips_compression
        && status != StatusCode::NO_CONTENT
        && !has_token(&parts.headers, &VARY, "accept-encoding")
    {
        parts
            .headers
            .append(VARY, HeaderValue::from_static("accept-encoding"));
    }

    let eligible = !skips_compression
        && !matches!(
            status,
            StatusCode::NO_CONTENT | StatusCode::PARTIAL_CONTENT | StatusCode::NOT_MODIFIED
        )
        && !encodings.is_empty()
        && !parts.headers.contains_key(CONTENT_ENCODING)
        && !strong_etag(&parts.headers)
        && !has_token(&parts.headers, &CACHE_CONTROL, "no-transform")
        && compressible_content_type(&parts.headers);

    if streamed {
        // Only deflate, and only as the client's first choice.
        let chunk_encoding = eligible && encodings.first() == Some(&"deflate");
        let body = if head {
            Body::empty()
        } else if chunk_encoding {
            Body::new(DeflateBody::new(body))
        } else {
            body
        };
        if chunk_encoding {
            parts
                .headers
                .insert(CONTENT_ENCODING, HeaderValue::from_static("deflate"));
        }
        return Response::from_parts(parts, body);
    }

    // Nothing to measure or rewrite: leave the body alone.
    if !eligible && !head && status != StatusCode::NOT_MODIFIED {
        return Response::from_parts(parts, body);
    }

    let Ok(mut out) = axum::body::to_bytes(body, usize::MAX).await else {
        return bare(StatusCode::INTERNAL_SERVER_ERROR);
    };
    if eligible && out.len() >= THRESHOLD {
        let compressed = if out.len() > BLOCKING_THRESHOLD {
            // A large body would hold an async worker for milliseconds.
            let input = out.clone();
            match tokio::task::spawn_blocking(move || first_encoding(&encodings, &input)).await {
                Ok(compressed) => compressed,
                Err(e) => std::panic::resume_unwind(e.into_panic()),
            }
        } else {
            first_encoding(&encodings, &out)
        };
        if let Some((encoding, compressed)) = compressed {
            parts
                .headers
                .insert(CONTENT_ENCODING, HeaderValue::from_static(encoding));
            out = Bytes::from(compressed);
        }
    }

    // `Bandit.Headers.add_content_length/4`.
    if status == StatusCode::NO_CONTENT || status.is_informational() {
        parts.headers.remove(CONTENT_LENGTH);
    } else if out.is_empty() && (status == StatusCode::NOT_MODIFIED || head) {
        // Bandit sets no length here; the `0` is axum's own for an empty body.
        if parts.headers.get(CONTENT_LENGTH).is_some_and(|v| v == "0") {
            parts.headers.remove(CONTENT_LENGTH);
        }
    } else {
        parts
            .headers
            .insert(CONTENT_LENGTH, HeaderValue::from(out.len()));
    }
    let body = if head { Body::empty() } else { Body::from(out) };
    Response::from_parts(parts, body)
}

fn bare(status: StatusCode) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = status;
    resp
}

/// A body deflated chunk by chunk, each chunk flushed (`:zlib.deflate/3`
/// with `:sync`), the stream finished at the end.
struct DeflateBody {
    inner: Body,
    encoder: Compress,
    done: bool,
}

impl DeflateBody {
    fn new(inner: Body) -> DeflateBody {
        DeflateBody {
            inner,
            encoder: Compress::new(Compression::default(), true),
            done: false,
        }
    }

    fn run(&mut self, input: &[u8], flush: FlushCompress) -> Bytes {
        let mut out = Vec::with_capacity(input.len() / 2 + 64);
        let mut consumed = 0usize;
        loop {
            if out.capacity() - out.len() < 64 {
                out.reserve(4096);
            }
            let before = self.encoder.total_in();
            let status = self
                .encoder
                .compress_vec(&input[consumed..], &mut out, flush);
            consumed += usize::try_from(self.encoder.total_in() - before).unwrap_or(0);
            match status {
                Ok(Status::StreamEnd) | Err(_) => break,
                // Spare output space after taking all input: the flush is done.
                Ok(_)
                    if flush != FlushCompress::Finish
                        && consumed == input.len()
                        && out.len() < out.capacity() =>
                {
                    break;
                }
                Ok(_) => {}
            }
        }
        Bytes::from(out)
    }
}

impl HttpBody for DeflateBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        loop {
            if self.done {
                return Poll::Ready(None);
            }
            match Pin::new(&mut self.inner).poll_frame(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => {
                        if data.is_empty() {
                            continue;
                        }
                        let out = self.run(&data, FlushCompress::Sync);
                        return Poll::Ready(Some(Ok(Frame::data(out))));
                    }
                    Err(frame) => return Poll::Ready(Some(Ok(frame.map_data(|_| Bytes::new())))),
                },
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Some(Err(error))),
                Poll::Ready(None) => {
                    self.done = true;
                    let out = self.run(&[], FlushCompress::Finish);
                    return Poll::Ready(Some(Ok(Frame::data(out))));
                }
            }
        }
    }
}
