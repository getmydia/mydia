//! What Bandit 1.15.0 refuses before the endpoint runs, which hyper lets
//! through: its request line and header limits and its Host grammar. Bandit
//! answers these with a bare status (`date`, `content-length: 0`,
//! `connection: close`, no body; `bandit/lib/bandit/http1/socket.ex:884-905`),
//! so the response carries no request id, CORS or `cache-control`.
//!
//! hyper itself already refuses what Bandit's `:erlang.decode_packet/3` and
//! request-line checks refuse (a malformed request line, an HTTP version other
//! than 1.0 and 1.1, a header line without a colon, a control byte in a
//! value) with a bare 400 too.
//!
//! A request body that stalls is a bare 408 too: Bandit reads a body in
//! `recv` calls of up to `read_length` (1 000 000 bytes, Plug's `read_body`
//! default) that must each complete within `read_timeout` (15 s), and raises
//! `Bandit.HTTPError` "Body read timeout" (`:request_timeout`) otherwise
//! (`bandit/lib/bandit/http1/socket.ex:422-427,665-716`). [`ReadTimeoutBody`]
//! gives each 1 000 000 bytes, from the first read, 15 s.
//!
//! Bandit writes the status line with `Plug.Conn.Status.reason_phrase/1`
//! (`bandit/lib/bandit/http1/socket.ex:720`); the codes whose Plug 1.20.4
//! phrase differs from hyper's canonical one get Plug's.

use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, ready};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{CONNECTION, CONTENT_LENGTH, HOST};
use axum::http::{HeaderValue, StatusCode, Version};
use axum::middleware::Next;
use axum::response::Response;
use http_body::Frame;

/// `max_request_line_length` default (`bandit/lib/bandit.ex:163-164`).
pub const MAX_REQUEST_LINE_LENGTH: usize = 10_000;
/// `max_header_length` default (`bandit/lib/bandit.ex:165-166`).
pub const MAX_HEADER_LENGTH: usize = 10_000;
/// `max_header_count` default (`bandit/lib/bandit/http1/socket.ex:249`).
pub const MAX_HEADER_COUNT: usize = 50;

/// Bandit's checks, outermost: a request line over 10 000 bytes is a 414, more
/// than 50 headers or a header line over 10 000 bytes a 431, and a missing,
/// repeated or malformed Host (or request-target authority) a 400.
///
/// Lengths are those of the lines as written with single spaces, `": "` and
/// CRLF, since hyper keeps no wire bytes; `:erlang.decode_packet/3` refuses a
/// line longer than the limit, its line ending included.
pub async fn request_checks(
    State(timeout): State<BodyReadTimeout>,
    req: Request,
    next: Next,
) -> Response {
    let mut resp = match check(&req) {
        Ok(()) => {
            let timed_out = Arc::new(AtomicBool::new(false));
            let (parts, body) = req.into_parts();
            let body = Body::new(ReadTimeoutBody::new(body, timeout, Arc::clone(&timed_out)));
            let resp = next.run(Request::from_parts(parts, body)).await;
            // The read error surfaced in the handler as whatever it answers
            // to a failed read; Bandit answers the raised timeout instead.
            if timed_out.load(Ordering::Acquire) {
                bare(StatusCode::REQUEST_TIMEOUT)
            } else {
                resp
            }
        }
        Err(status) => bare(status),
    };
    if let Some(reason) = plug_reason_phrase(resp.status()) {
        resp.extensions_mut()
            .insert(hyper::ext::ReasonPhrase::from_static(reason));
    }
    resp
}

/// `read_timeout` of Plug's `read_body` (Bandit's per-read body timeout).
pub const BODY_READ_TIMEOUT: Duration = Duration::from_secs(15);
/// `read_length` of Plug's `read_body`: the bytes one timed read covers.
pub const BODY_READ_LENGTH: usize = 1_000_000;

/// The per-read body timeout [`request_checks`] applies.
#[derive(Debug, Clone, Copy)]
pub struct BodyReadTimeout(pub Duration);

/// A request body whose reads time out as Bandit's do: from the first poll,
/// each [`BODY_READ_LENGTH`] bytes must arrive within the timeout. A timeout
/// sets `timed_out` and ends the body with an error.
pub struct ReadTimeoutBody {
    inner: Body,
    timeout: Duration,
    deadline: Option<Pin<Box<tokio::time::Sleep>>>,
    since_deadline: usize,
    timed_out: Arc<AtomicBool>,
}

impl ReadTimeoutBody {
    pub fn new(inner: Body, timeout: BodyReadTimeout, timed_out: Arc<AtomicBool>) -> Self {
        ReadTimeoutBody {
            inner,
            timeout: timeout.0,
            deadline: None,
            since_deadline: 0,
            timed_out,
        }
    }
}

impl http_body::Body for ReadTimeoutBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = &mut *self;
        let timeout = this.timeout;
        let deadline = this
            .deadline
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    this.since_deadline += data.len();
                    if this.since_deadline >= BODY_READ_LENGTH {
                        this.since_deadline %= BODY_READ_LENGTH;
                        deadline
                            .as_mut()
                            .reset(tokio::time::Instant::now() + timeout);
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(other) => Poll::Ready(other),
            Poll::Pending => {
                ready!(deadline.as_mut().poll(cx));
                this.timed_out.store(true, Ordering::Release);
                Poll::Ready(Some(Err(axum::Error::new("Body read timeout"))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// `Plug.Conn.Status.reason_phrase/1` where it differs from the HTTP crate's
/// canonical reason (Plug 1.20.4 `lib/plug/conn/status.ex`).
pub fn plug_reason_phrase(status: StatusCode) -> Option<&'static [u8]> {
    Some(match status.as_u16() {
        203 => b"Non-Authoritative Information",
        413 => b"Request Entity Too Large",
        414 => b"Request-URI Too Long",
        416 => b"Requested Range Not Satisfiable",
        422 => b"Unprocessable Content",
        _ => return None,
    })
}

fn check(req: &Request) -> Result<(), StatusCode> {
    let target_len = match req.uri().path_and_query() {
        Some(pq) if req.uri().authority().is_none() => pq.as_str().len(),
        _ => req.uri().to_string().len(),
    };
    let version_len = "HTTP/1.1".len();
    let line = req.method().as_str().len() + 1 + target_len + 1 + version_len + 2;
    if line > MAX_REQUEST_LINE_LENGTH {
        return Err(StatusCode::URI_TOO_LONG);
    }
    target(req)?;
    let headers = req.headers();
    if headers.len() > MAX_HEADER_COUNT {
        return Err(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    }
    if headers
        .iter()
        .any(|(name, value)| name.as_str().len() + 2 + value.len() + 2 > MAX_HEADER_LENGTH)
    {
        return Err(StatusCode::REQUEST_HEADER_FIELDS_TOO_LARGE);
    }
    if valid_host(req) {
        Ok(())
    } else {
        Err(StatusCode::BAD_REQUEST)
    }
}

/// `resolve_request_target!/3` (`bandit/lib/bandit/http1/socket.ex:179-201`):
/// an origin-form path, an `http`/`https` absolute-form URI, `*` for OPTIONS
/// only and an authority for CONNECT only.
fn target(req: &Request) -> Result<(), StatusCode> {
    let uri = req.uri();
    let ok = match (uri.scheme_str(), uri.authority()) {
        (Some(scheme), _) => {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        }
        (None, Some(_)) => req.method() == axum::http::Method::CONNECT,
        (None, None) if uri.path() == "*" => req.method() == axum::http::Method::OPTIONS,
        (None, None) => true,
    };
    if ok {
        Ok(())
    } else {
        Err(StatusCode::BAD_REQUEST)
    }
}

/// `Bandit.Pipeline.determine_host_and_port!/4`
/// (`bandit/lib/bandit/pipeline.ex:92-147`): HTTP/1.1 needs exactly one valid
/// Host header; HTTP/1.0 may have none. An absolute-form target's authority
/// must be valid too.
fn valid_host(req: &Request) -> bool {
    let mut hosts = req.headers().get_all(HOST).iter();
    let header_ok = match (hosts.next(), hosts.next()) {
        (None, _) => req.version() == Version::HTTP_10,
        (Some(value), None) => valid_hostlike(value.as_bytes()),
        (Some(_), Some(_)) => false,
    };
    header_ok
        && req
            .uri()
            .authority()
            .is_none_or(|a| valid_hostlike(a.as_str().as_bytes()))
}

/// `Bandit.Headers.parse_hostlike_header!/1`
/// (`bandit/lib/bandit/headers.ex:129-200`): `[IPv6 or IPvFuture]` with an
/// optional `:port`, or a reg-name with at most one `:port`.
pub fn valid_hostlike(value: &[u8]) -> bool {
    if let Some(rest) = value.strip_prefix(b"[") {
        let Some(close) = rest.iter().position(|b| *b == b']') else {
            return false;
        };
        let (literal, suffix) = (&rest[..close], &rest[close + 1..]);
        return valid_ip_literal(literal)
            && match suffix {
                [] => true,
                [b':', port @ ..] => valid_port(port),
                _ => false,
            };
    }
    let mut parts = value.split(|b| *b == b':');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(host), None, _) => valid_reg_name(host),
        (Some(host), Some(port), None) => valid_reg_name(host) && valid_port(port),
        _ => false,
    }
}

/// `parse_port!/1`: empty, or digits whose value (after leading zeros, at
/// most five significant digits) is a port number.
fn valid_port(port: &[u8]) -> bool {
    if port.is_empty() {
        return true;
    }
    if !port.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let significant: &[u8] = {
        let zeros = port.iter().take_while(|b| **b == b'0').count();
        &port[zeros..]
    };
    if significant.len() > 5 {
        return false;
    }
    let value = significant
        .iter()
        .fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
    value <= 0xFFFF
}

/// `valid_reg_name?/1`: unreserved, sub-delims and `%XX`.
fn valid_reg_name(host: &[u8]) -> bool {
    let mut i = 0;
    while i < host.len() {
        match host[i] {
            b'%' => {
                let hex = host.get(i + 1..i + 3);
                if !hex.is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit)) {
                    return false;
                }
                i += 3;
            }
            b if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b) => i += 1,
            _ => return false,
        }
    }
    true
}

/// `valid_ip_literal?/1`: an IPv6 address (`:inet.parse_ipv6_address/1`,
/// which also takes a trailing dotted IPv4) or an `IPvFuture` literal.
fn valid_ip_literal(literal: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(literal) else {
        return false;
    };
    if text.parse::<std::net::Ipv6Addr>().is_ok() {
        return true;
    }
    let Some(rest) = text.strip_prefix(['v', 'V']) else {
        return false;
    };
    let Some((version, address)) = rest.split_once('.') else {
        return false;
    };
    !version.is_empty()
        && !address.is_empty()
        && version.bytes().all(|b| b.is_ascii_hexdigit())
        && address
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:".contains(&b))
}

/// `send_on_error/2`'s response: the status alone, and the connection closes.
fn bare(status: StatusCode) -> Response {
    let mut resp = Response::new(Body::empty());
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
    headers.insert(CONNECTION, HeaderValue::from_static("close"));
    resp
}

#[cfg(test)]
mod tests {
    use super::valid_hostlike;

    #[test]
    fn host_grammar_matches_bandit() {
        // Each case was answered by Bandit 1.15.0 at the pin (200 or 400).
        for ok in [
            "localhost",
            "a:000080",
            "a:",
            "",
            "a_b.c",
            "a%41",
            "[::1]:80",
            "[v1.x:y]",
            "a:0",
            "a:65535",
        ] {
            assert!(valid_hostlike(ok.as_bytes()), "{ok}");
        }
        for bad in [
            "a:abc",
            "a:65536",
            "a/b",
            "a%4g",
            "[zz]",
            "a:1:2",
            "a b",
            "a:0000065536",
            "[::1]x",
            "[::1",
            "a:+1",
        ] {
            assert!(!valid_hostlike(bad.as_bytes()), "{bad}");
        }
    }
}
