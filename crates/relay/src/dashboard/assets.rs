//! The endpoint's `Plug.Static` (`at: "/"`, `gzip: false`, `only:
//! ~w(css js assets fonts images favicon.ico robots.txt)`, Plug 1.20.4)
//! serving the static files the dashboards use, embedded in the binary: the
//! Tailwind CSS (`/assets/css/app.css`), the fonts and the logo ([`FILES`]).
//! Any other path falls through to the routers like a missing file.
//!
//! It runs first in the endpoint, inside Bandit's compression only: a file
//! answer has no request id, CORS headers or `private, no-store`, and is
//! sent as `send_file` ([`SendFile`]: never compressed, no `vary`).
//!
//! - `?vsn=...`: `cache-control: public, max-age=31536000, immutable`.
//! - otherwise `cache-control: public` and an `etag`; a request whose
//!   `if-none-match` header (one whole value) is that tag gets a 304.
//! - one `range` header with a single satisfiable `bytes=` range is a 206, a
//!   start past the end a 416, anything else the whole file.
//!
//! The etag is Plug's shape (a quoted upper-case hex number under 2^27) but
//! hashes the content, where Plug hashes the file's size and mtime: it was
//! never stable across Elixir deployments either.
//!
//! A path whose first segment is in the `only` list and that has a `.`,
//! `..` or empty segment, or one with `/`, `\`, `:` or NUL once decoded,
//! raises `Plug.Static.InvalidPathError` (400); a malformed percent escape
//! raises `ArgumentError` (500). Both render as errors on the bare request.

use std::sync::LazyLock;

use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{
    ACCEPT, ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG,
    IF_NONE_MATCH, RANGE,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use sha2::{Digest as _, Sha256};

use super::error_page;
use crate::ops::compression::SendFile;
use crate::ops::middleware::prefers_html;

/// The CSS, as `scripts/relay-css.sh` builds it from the templates.
pub const APP_CSS: &[u8] = include_bytes!("../../assets/app.css");

/// The CSS's path; the layout links [`app_css_href`].
pub const APP_CSS_PATH: &str = "/assets/css/app.css";

/// The logo, also the favicon: `design/brand/mydia-favicon-small.svg`, copied
/// because the image's build context leaves `design/` out.
pub const LOGO_PATH: &str = "/assets/images/logo.svg";

struct File {
    path: &'static str,
    content_type: &'static str,
    bytes: &'static [u8],
}

/// The fonts are the web app's (OFL, see its folder), their Latin part: other
/// scripts fall back to the system's font.
static FILES: [File; 4] = [
    File {
        path: APP_CSS_PATH,
        content_type: "text/css",
        bytes: APP_CSS,
    },
    File {
        path: LOGO_PATH,
        content_type: "image/svg+xml",
        bytes: include_bytes!("../../assets/logo.svg"),
    },
    File {
        path: "/assets/fonts/inter.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../../../web/public/fonts/inter-latin-wght-normal.woff2"),
    },
    File {
        path: "/assets/fonts/outfit.woff2",
        content_type: "font/woff2",
        bytes: include_bytes!("../../../../web/public/fonts/outfit-latin-wght-normal.woff2"),
    },
];

/// The CSS's link: its content's hash in the query, so neither a browser nor
/// the CDN in front pairs a new page with the last release's CSS.
pub fn app_css_href() -> String {
    format!("{APP_CSS_PATH}?vsn={}", ETAGS[0].trim_matches('"'))
}

/// `:only`.
const ONLY: [&str; 7] = [
    "css",
    "js",
    "assets",
    "fonts",
    "images",
    "favicon.ico",
    "robots.txt",
];

/// `:cache_control_for_vsn_requests` and `:cache_control_for_etags`.
const VSN_CACHE: &str = "public, max-age=31536000, immutable";
const ETAG_CACHE: &str = "public";

/// `:erlang.phash2/1`'s range is 2^27.
static ETAGS: LazyLock<[String; FILES.len()]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let digest = Sha256::digest(FILES[i].bytes);
        let n = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) >> 5;
        format!("\"{n:X}\"")
    })
});

/// The layer.
pub async fn serve(req: Request, next: Next) -> Response {
    if req.method() != Method::GET && req.method() != Method::HEAD {
        return next.run(req).await;
    }
    let path = req.uri().path().to_owned();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if !segments.first().is_some_and(|first| ONLY.contains(first)) {
        return next.run(req).await;
    }
    let html = prefers_html(req.headers().get(ACCEPT));
    let Some(decoded) = segments
        .iter()
        .map(|s| uri_decode(s))
        .collect::<Option<Vec<Vec<u8>>>>()
    else {
        return error_page(StatusCode::INTERNAL_SERVER_ERROR, html);
    };
    if invalid_path(&decoded) {
        return error_page(StatusCode::BAD_REQUEST, html);
    }
    let wanted = decoded.join(&b'/');
    match FILES
        .iter()
        .zip(ETAGS.iter())
        .find(|(file, _)| file.path.as_bytes()[1..] == wanted[..])
    {
        Some((file, etag)) => respond(&req, file, etag),
        None => next.run(req).await,
    }
}

fn respond(req: &Request, file: &File, etag: &str) -> Response {
    let mut resp = Response::new(Body::empty());
    let headers = resp.headers_mut();
    if req.uri().query().is_some_and(|q| q.starts_with("vsn=")) {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(VSN_CACHE));
    } else {
        headers.insert(CACHE_CONTROL, HeaderValue::from_static(ETAG_CACHE));
        if let Ok(value) = HeaderValue::from_str(etag) {
            headers.insert(ETAG, value);
        }
        if req
            .headers()
            .get_all(IF_NONE_MATCH)
            .iter()
            .any(|v| v.as_bytes() == etag.as_bytes())
        {
            *resp.status_mut() = StatusCode::NOT_MODIFIED;
            return resp;
        }
    }
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(file.content_type));
    headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));

    let size = file.bytes.len();
    let mut ranges = req.headers().get_all(RANGE).iter();
    let (status, start, end) = match (ranges.next(), ranges.next()) {
        (Some(range), None) => match byte_range(range.as_bytes(), size) {
            Range::Whole => (StatusCode::OK, 0, size),
            Range::Part(first, last) => (StatusCode::PARTIAL_CONTENT, first, last + 1),
            Range::Unsatisfiable => {
                *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
                if let Ok(value) = HeaderValue::from_str(&format!("bytes */{size}")) {
                    resp.headers_mut().insert(CONTENT_RANGE, value);
                }
                return resp;
            }
        },
        _ => (StatusCode::OK, 0, size),
    };
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    if status == StatusCode::PARTIAL_CONTENT
        && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{}/{size}", end - 1))
    {
        headers.insert(CONTENT_RANGE, value);
    }
    headers.insert(CONTENT_LENGTH, HeaderValue::from(end - start));
    resp.extensions_mut().insert(SendFile);
    if req.method() != Method::HEAD {
        *resp.body_mut() = Body::from(&file.bytes[start..end]);
    }
    resp
}

enum Range {
    Whole,
    /// First and last byte, inclusive.
    Part(usize, usize),
    Unsatisfiable,
}

/// `serve_range/4`: the `bytes` parameter (`Plug.Conn.Utils.params/1`) of at
/// most 41 bytes, read by `start_and_end/2`. Anything unreadable, and a
/// range covering the whole file, is the whole file.
fn byte_range(header: &[u8], size: usize) -> Range {
    let Some(bytes) = params_bytes(header) else {
        return Range::Whole;
    };
    if bytes.len() > 41 || size == 0 {
        return Range::Whole;
    }
    let size = i128::try_from(size).unwrap_or(i128::MAX);
    let (first, last) = if let Some(rest) = bytes.strip_prefix('-') {
        match integer_parse(rest) {
            Some((last, "")) if last > 0 && last <= size => (size - last, size - 1),
            _ => return Range::Whole,
        }
    } else {
        match integer_parse(&bytes) {
            Some((first, "-")) if first >= 0 && first < size => (first, size - 1),
            Some((first, rest)) if first >= 0 && first < size && rest.starts_with('-') => {
                match integer_parse(&rest[1..]) {
                    Some((last, "")) if last >= first => (first, last.min(size - 1)),
                    _ => return Range::Whole,
                }
            }
            Some((first, rest)) if first >= size && rest.starts_with('-') => {
                return Range::Unsatisfiable;
            }
            _ => return Range::Whole,
        }
    };
    if first == 0 && last == size - 1 {
        return Range::Whole;
    }
    match (usize::try_from(first), usize::try_from(last)) {
        (Ok(first), Ok(last)) => Range::Part(first, last),
        _ => Range::Whole,
    }
}

/// `Integer.parse/1`: an optional sign and decimal digits, then the rest.
fn integer_parse(s: &str) -> Option<(i128, &str)> {
    let (negative, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let end = digits
        .bytes()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return None;
    }
    let value = digits[..end].bytes().fold(0i128, |acc, b| {
        acc.saturating_mul(10).saturating_add(i128::from(b - b'0'))
    });
    Some((if negative { -value } else { value }, &digits[end..]))
}

/// The `bytes` value of `Plug.Conn.Utils.params/1` on a `range` header:
/// `;`-separated `key=value` pairs (keys lower-cased, values tokens or
/// quoted strings), the first `bytes` winning.
fn params_bytes(header: &[u8]) -> Option<String> {
    let header = std::str::from_utf8(header).ok()?;
    for part in split_semicolon(header) {
        let part = part.trim_matches([' ', '\t']);
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.is_empty() || !key.bytes().all(token_byte) || !key.eq_ignore_ascii_case("bytes") {
            continue;
        }
        if let Some(value) = token(value) {
            return Some(value);
        }
    }
    None
}

/// `split_semicolon/6`: `;` outside double quotes.
fn split_semicolon(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'"' => quoted = !quoted,
            b';' if !quoted => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < s.len() {
        parts.push(&s[start..]);
    }
    parts
}

fn token_byte(b: u8) -> bool {
    !(br#"()<>@,;:\"/[]?={}"#.contains(&b) || b == b' ' || b == b'\t' || b < 32 || b == 127)
}

/// `Plug.Conn.Utils.token/1`.
fn token(value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    if let Some(quoted) = value.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = quoted.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    return chars
                        .as_str()
                        .trim_matches([' ', '\t'])
                        .is_empty()
                        .then_some(out);
                }
                '\\' => out.push(chars.next()?),
                c => out.push(c),
            }
        }
        return None;
    }
    let end = value.find([' ', '\t', '\r']).unwrap_or(value.len());
    let (head, tail) = value.split_at(end);
    if !head.bytes().all(token_byte) {
        return None;
    }
    let tail = tail.strip_prefix("\r\n").unwrap_or(tail);
    tail.trim_matches([' ', '\t'])
        .is_empty()
        .then(|| head.to_owned())
}

/// `URI.decode/1`: `%XX` escapes, `None` for a malformed one.
fn uri_decode(segment: &str) -> Option<Vec<u8>> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            let value = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            out.push(value);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `invalid_path?/1`.
fn invalid_path(segments: &[Vec<u8>]) -> bool {
    segments.iter().any(|s| {
        matches!(s.as_slice(), b"." | b".." | b"")
            || s.iter().any(|b| matches!(b, b'/' | b'\\' | b':' | 0))
    })
}
