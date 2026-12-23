//! What the HTTP server refuses before the endpoint runs, as Bandit 1.15.0
//! does at the pin. Every expectation here was answered by the pinned relay
//! (`Bandit.start_link(plug: MetadataRelayWeb.Endpoint)`, raw TCP requests).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use crate::support;

use std::net::SocketAddr;
use std::time::Duration;

use support::TestRelay;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Serves the relay app on a loopback port through `mydia_relay::serve`.
async fn start() -> (SocketAddr, TestRelay) {
    let relay = TestRelay::new().await;
    let app = mydia_relay::build_app(relay.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(mydia_relay::serve(
        listener,
        app,
        std::future::pending(),
        Duration::from_secs(1),
    ));
    (addr, relay)
}

/// Sends `request` as is and returns the whole response, `date` blanked.
async fn raw(addr: SocketAddr, request: &[u8]) -> String {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(request).await.unwrap();
    let mut out = Vec::new();
    // A refused request closes the connection; give up on one left open.
    let _ = tokio::time::timeout(Duration::from_secs(2), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).into_owned();
    text.lines()
        .map(|l| {
            if l.to_ascii_lowercase().starts_with("date:") {
                "date: X"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn get(path: &str, extra: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n{extra}\r\n")
        .into_bytes()
}

fn status(response: &str) -> &str {
    response.lines().next().unwrap_or_default()
}

/// Bandit's `send_on_error/2` answer: the status, `date`, `content-length: 0`
/// and `connection: close`, nothing else.
fn assert_bare(response: &str, status_line: &str, case: &str) {
    assert_eq!(status(response), status_line, "{case}: {response}");
    let mut headers: Vec<String> = response
        .lines()
        .skip(1)
        .take_while(|l| !l.is_empty())
        .map(|l| {
            if l == "date: X" {
                l.to_owned()
            } else {
                l.to_ascii_lowercase()
            }
        })
        .collect();
    headers.sort();
    assert_eq!(
        headers,
        ["connection: close", "content-length: 0", "date: X"],
        "{case}: {response}"
    );
    assert!(
        response.ends_with('\n'),
        "{case}: no body expected: {response}"
    );
}

#[tokio::test]
async fn host_header_is_checked_as_bandit_does() {
    let (addr, _relay) = start().await;
    let req = |host: &str| {
        format!("GET /health HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n").into_bytes()
    };
    for host in [
        "localhost",
        "a:000080",
        "a:",
        "",
        "a_b.c",
        "a%41",
        "[::1]:80",
    ] {
        let resp = raw(addr, &req(host)).await;
        assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{host:?}: {resp}");
    }
    for host in ["a:abc", "a:65536", "a/b", "a%4g", "[zz]", "a:1:2"] {
        let resp = raw(addr, &req(host)).await;
        assert_bare(&resp, "HTTP/1.1 400 Bad Request", host);
    }
    let resp = raw(addr, b"GET /health HTTP/1.1\r\nconnection: close\r\n\r\n").await;
    assert_bare(&resp, "HTTP/1.1 400 Bad Request", "no host");
    let resp = raw(
        addr,
        b"GET /health HTTP/1.1\r\nhost: a\r\nhost: a\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_bare(&resp, "HTTP/1.1 400 Bad Request", "two hosts");
    // HTTP/1.0 may leave Host out.
    let resp = raw(addr, b"GET /health HTTP/1.0\r\n\r\n").await;
    assert_eq!(status(&resp), "HTTP/1.0 200 OK", "{resp}");
}

#[tokio::test]
async fn absolute_form_authority_is_checked() {
    let (addr, _relay) = start().await;
    let resp = raw(
        addr,
        b"GET http://other:81/health HTTP/1.1\r\nhost: ok\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{resp}");
    for target in ["http://other:x/health", "http://other:99999/health"] {
        let request =
            format!("GET {target} HTTP/1.1\r\nhost: ok\r\nconnection: close\r\n\r\n").into_bytes();
        let resp = raw(addr, &request).await;
        assert_eq!(
            status(&resp),
            "HTTP/1.1 400 Bad Request",
            "{target}: {resp}"
        );
        assert!(
            !resp.to_ascii_lowercase().contains("x-request-id"),
            "{resp}"
        );
    }
}

#[tokio::test]
async fn request_line_limit_is_10_000_bytes() {
    let (addr, _relay) = start().await;
    // "GET " + target + " HTTP/1.1\r\n": the line is 10 000 bytes at most.
    let target = |line_len: usize| format!("/health?{}", "a".repeat(line_len - 4 - 8 - 11));
    let resp = raw(addr, &get(&target(10_000), "")).await;
    assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{resp}");
    let resp = raw(addr, &get(&target(10_001), "")).await;
    assert_bare(&resp, "HTTP/1.1 414 Request-URI Too Long", "10 001");
}

#[tokio::test]
async fn header_limits_are_50_headers_of_10_000_bytes() {
    let (addr, _relay) = start().await;
    // host and connection plus 48: 50 headers.
    let extra = |n: usize| {
        (1..=n).fold(String::new(), |mut out, i| {
            out.push('x');
            out.push_str(&i.to_string());
            out.push_str(": v\r\n");
            out
        })
    };
    let resp = raw(addr, &get("/health", &extra(48))).await;
    assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{resp}");
    let resp = raw(addr, &get("/health", &extra(49))).await;
    assert_bare(&resp, "HTTP/1.1 431 Request Header Fields Too Large", "51");

    // "x: " + value + "\r\n": the line is 10 000 bytes at most.
    let line = |len: usize| format!("x: {}\r\n", "v".repeat(len - 5));
    let resp = raw(addr, &get("/health", &line(10_000))).await;
    assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{resp}");
    let resp = raw(addr, &get("/health", &line(10_001))).await;
    assert_bare(
        &resp,
        "HTTP/1.1 431 Request Header Fields Too Large",
        "long",
    );
}

#[tokio::test]
async fn malformed_requests_are_a_bare_400() {
    let (addr, _relay) = start().await;
    for (case, request) in [
        ("garbage", &b"GARBAGE\r\n\r\n"[..]),
        ("four words", b"GET /health HTTP/1.1 x\r\nhost: a\r\n\r\n"),
        ("HTTP/1.2", b"GET /health HTTP/1.2\r\nhost: a\r\n\r\n"),
        ("HTTP/2.0", b"GET /health HTTP/2.0\r\nhost: a\r\n\r\n"),
        (
            "header without colon",
            b"GET /health HTTP/1.1\r\nhost: a\r\nbad header\r\n\r\n",
        ),
        (
            "control byte in a value",
            b"GET /health HTTP/1.1\r\nhost: a\r\nx: a\x01b\r\n\r\n",
        ),
        (
            "target without slash",
            b"GET health HTTP/1.1\r\nhost: a\r\n\r\n",
        ),
        (
            "authority for GET",
            b"GET a:443 HTTP/1.1\r\nhost: a\r\n\r\n",
        ),
        ("star for GET", b"GET * HTTP/1.1\r\nhost: a\r\n\r\n"),
        ("ftp URI", b"GET ftp://x/health HTTP/1.1\r\nhost: a\r\n\r\n"),
    ] {
        let resp = raw(addr, request).await;
        assert_eq!(status(&resp), "HTTP/1.1 400 Bad Request", "{case}: {resp}");
        assert!(
            !resp.to_ascii_lowercase().contains("x-request-id"),
            "{case}: {resp}"
        );
    }
    // `OPTIONS *`, an https absolute-form URI and CONNECT reach the routers.
    for request in [
        &b"OPTIONS * HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n"[..],
        b"CONNECT a:443 HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n",
    ] {
        let resp = raw(addr, request).await;
        assert_eq!(status(&resp), "HTTP/1.1 404 Not Found", "{resp}");
    }
    let resp = raw(
        addr,
        b"GET https://x/health HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status(&resp), "HTTP/1.1 200 OK", "{resp}");
    // A lowercase method is a method of its own: it routes, and nothing matches.
    let resp = raw(
        addr,
        b"get /health HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status(&resp), "HTTP/1.1 404 Not Found", "{resp}");
    assert!(resp.ends_with("Not found"), "{resp}");
}

#[tokio::test]
async fn status_lines_use_plug_reason_phrases() {
    // Bandit writes `Plug.Conn.Status.reason_phrase/1`: 413 is "Request
    // Entity Too Large", where hyper's canonical phrase is "Payload Too Large".
    let (addr, _relay) = start().await;
    let body = " ".repeat(8_000_001);
    let request = format!(
        "POST /nope HTTP/1.1\r\nhost: a\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let resp = raw(addr, request.as_bytes()).await;
    assert_eq!(
        status(&resp),
        "HTTP/1.1 413 Request Entity Too Large",
        "{resp}"
    );
    assert!(
        resp.ends_with(r#"{"error":"Request body too large"}"#),
        "{resp}"
    );
}

// ── body read timeout (final review M6) ─────────────────────────────────────

/// As [`start`], with a short per-read body timeout.
async fn start_with_body_timeout(timeout: Duration) -> (SocketAddr, TestRelay) {
    let relay = TestRelay::new().await;
    let app = mydia_relay::build_app(relay.state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(mydia_relay::serve_with_body_timeout(
        listener,
        app,
        std::future::pending(),
        Duration::from_secs(1),
        timeout,
    ));
    (addr, relay)
}

#[test]
fn body_read_timeout_is_plugs_read_body_default() {
    use mydia_relay::ops::bandit::{BODY_READ_LENGTH, BODY_READ_TIMEOUT};
    assert_eq!(BODY_READ_TIMEOUT, Duration::from_secs(15));
    assert_eq!(BODY_READ_LENGTH, 1_000_000);
}

#[tokio::test]
async fn a_stalled_body_is_a_bare_408() {
    let (addr, _relay) = start_with_body_timeout(Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    // 100 bytes announced, 10 sent, then nothing: the connection stays open.
    let head = "POST /pairing/v2/claim HTTP/1.1\r\nhost: localhost\r\n\
                content-type: application/json\r\ncontent-length: 100\r\n\r\n{\"lookup_";
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    assert!(started.elapsed() < Duration::from_secs(3));
    let text = String::from_utf8_lossy(&out)
        .lines()
        .map(|l| {
            if l.to_ascii_lowercase().starts_with("date:") {
                "date: X"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_bare(&text, "HTTP/1.1 408 Request Timeout", "stalled body");
}

#[tokio::test]
async fn a_slow_body_within_the_timeout_is_served() {
    let (addr, _relay) = start_with_body_timeout(Duration::from_millis(600)).await;
    let body = format!(
        r#"{{"lookup_key":"{}","sealed":"c2VhbGVk"}}"#,
        "a".repeat(64)
    );
    let head = format!(
        "POST /pairing/v2/claim HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\n\
         content-type: application/json\r\ncontent-length: {}\r\n\r\n",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    let (first, rest) = body.split_at(10);
    stream.write_all(first.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    stream.write_all(rest.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out);
    assert_eq!(status(&text), "HTTP/1.1 204 No Content", "{text}");
}

#[tokio::test]
async fn each_million_bytes_restarts_the_body_read_timeout() {
    use axum::body::{Body, Bytes};
    use http_body_util::BodyExt as _;
    use mydia_relay::ops::bandit::{BODY_READ_LENGTH, BodyReadTimeout, ReadTimeoutBody};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let timed_out = Arc::new(AtomicBool::new(false));
    let body = ReadTimeoutBody::new(
        Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)),
        BodyReadTimeout(Duration::from_millis(400)),
        Arc::clone(&timed_out),
    );
    let sender = tokio::spawn(async move {
        // 1 000 000 bytes at 250 ms, the rest at 500 ms: 500 ms in all is
        // past the timeout, but each million bytes came within it.
        tokio::time::sleep(Duration::from_millis(250)).await;
        tx.send(Ok(Bytes::from(vec![0u8; BODY_READ_LENGTH])))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        tx.send(Ok(Bytes::from_static(b"tail"))).await.unwrap();
    });
    let collected = body.collect().await.unwrap().to_bytes();
    sender.await.unwrap();
    assert_eq!(collected.len(), BODY_READ_LENGTH + 4);
    assert!(!timed_out.load(Ordering::Acquire));

    // Without the million bytes the same wait is a timeout.
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let body = ReadTimeoutBody::new(
        Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx)),
        BodyReadTimeout(Duration::from_millis(400)),
        Arc::clone(&timed_out),
    );
    let sender = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        tx.send(Ok(Bytes::from_static(b"head"))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = tx.send(Ok(Bytes::from_static(b"tail"))).await;
    });
    assert!(body.collect().await.is_err());
    assert!(timed_out.load(Ordering::Acquire));
    sender.await.unwrap();
}
