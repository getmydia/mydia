//! What the HTTP server refuses before the endpoint runs, as Bandit 1.15.0
//! does at the pin. Every expectation here was answered by the pinned relay
//! (`Bandit.start_link(plug: MetadataRelayWeb.Endpoint)`, raw TCP requests).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

mod support;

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
