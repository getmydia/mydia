//! Response compression as Bandit 1.15 does it. Every expectation was
//! observed against a real Bandit 1.15.0 server on OTP 28 (zstd available)
//! with a plug that answers the same cases; only the encoding choice and the
//! headers are compared, not the compressed bytes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::collections::VecDeque;
use std::io::Read as _;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode, Uri};
use axum::response::Response;
use axum::routing::get;
use hyper::body::Frame;
use mydia_relay::AppState;
use mydia_relay::ops::compression::{Chunked, negotiate};
use support::{TestRelay, TestResponse};

/// 480 bytes of text.
fn big() -> String {
    "hello world ".repeat(40)
}

fn json_resp(status: u16, body: String) -> Response {
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = StatusCode::from_u16(status).unwrap();
    resp.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

fn with(mut resp: Response, name: &'static str, value: &'static str) -> Response {
    resp.headers_mut()
        .append(name, HeaderValue::from_static(value));
    resp
}

/// A body of fixed chunks with no known length.
struct Chunks(VecDeque<Bytes>);

impl axum::body::HttpBody for Chunks {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(self.0.pop_front().map(|chunk| Ok(Frame::data(chunk))))
    }
}

fn chunked(headers: &[(&'static str, &'static str)]) -> Response {
    let parts = VecDeque::from([Bytes::from(big()), Bytes::from(big())]);
    let mut resp = Response::new(Body::new(Chunks(parts)));
    resp.headers_mut()
        .insert("content-type", HeaderValue::from_static("text/plain"));
    for (n, v) in headers {
        resp.headers_mut().append(*n, HeaderValue::from_static(v));
    }
    resp.extensions_mut().insert(Chunked);
    resp
}

/// The cases of the Bandit run: one route, the case by name. Under
/// `/pairing`, a prefix the response cache skips.
async fn case(State(_): State<AppState>, Path(name): Path<String>) -> Response {
    match name.as_str() {
        "big" => json_resp(200, big()),
        "small" => json_resp(200, "a".repeat(299)),
        "exact" => json_resp(200, "a".repeat(300)),
        "empty" => Response::new(Body::empty()),
        "nocontent" => {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::NO_CONTENT;
            r
        }
        "notmod" => {
            let mut r = Response::new(Body::empty());
            *r.status_mut() = StatusCode::NOT_MODIFIED;
            r
        }
        "partial" => json_resp(206, big()),
        "created" => json_resp(201, big()),
        "err" => json_resp(500, big()),
        "encoded" => with(json_resp(200, big()), "content-encoding", "identity"),
        "strong" => with(json_resp(200, big()), "etag", "\"abc\""),
        "weak" => with(json_resp(200, big()), "etag", "W/\"abc\""),
        "notransform" => with(
            json_resp(200, big()),
            "cache-control",
            "public, no-transform",
        ),
        "octet" => with_type(big(), "application/octet-stream"),
        "png" => with_type(big(), "IMAGE/PNG; x=1"),
        "svg" => with_type(big(), "image/svg+xml"),
        "notype" => Response::new(Body::from(big())),
        "vary" => with(json_resp(200, big()), "vary", "origin"),
        "vary_ae" => with(json_resp(200, big()), "vary", "Origin, Accept-Encoding"),
        "vary_star" => with(json_resp(200, big()), "vary", "*"),
        "chunked" => chunked(&[]),
        "chunked_len" => chunked(&[("content-length", "960")]),
        _ => json_resp(404, "nope".to_owned()),
    }
}

fn with_type(body: String, content_type: &'static str) -> Response {
    let mut resp = Response::new(Body::from(body));
    resp.headers_mut()
        .insert("content-type", HeaderValue::from_static(content_type));
    resp
}

/// A cached proxy route: forwards to the stub, whose answer is `big()`.
async fn forward(State(state): State<AppState>, uri: Uri) -> Response {
    let reply = state
        .upstreams
        .subdl_api
        .get(uri.path(), &[], HeaderMap::new())
        .await
        .unwrap();
    let mut resp = Response::new(Body::from(reply.body));
    resp.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

async fn relay() -> TestRelay {
    let routes = mydia_relay::ops::routes::routes()
        .route("/pairing/{name}", get(case))
        .route("/tmdb/{*rest}", get(forward));
    TestRelay::with_routes(&[], routes).await
}

async fn send(
    relay: &TestRelay,
    method: &str,
    path: &str,
    accept_encoding: Option<&str>,
) -> TestResponse {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(a) = accept_encoding {
        req = req.header("accept-encoding", a);
    }
    relay.request(req.body(Body::empty()).unwrap()).await
}

fn header<'a>(resp: &'a TestResponse, name: &str) -> Option<&'a str> {
    resp.headers.get(name).map(|v| v.to_str().unwrap())
}

fn all(resp: &TestResponse, name: &str) -> Vec<String> {
    resp.headers
        .get_all(name)
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect()
}

fn inflate(encoding: &str, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    match encoding {
        "gzip" | "x-gzip" => {
            flate2::read::GzDecoder::new(body)
                .read_to_end(&mut out)
                .unwrap();
        }
        "deflate" => {
            flate2::read::ZlibDecoder::new(body)
                .read_to_end(&mut out)
                .unwrap();
        }
        "zstd" => out = zstd::decode_all(body).unwrap(),
        other => panic!("unexpected encoding {other}"),
    }
    out
}

/// The encoding of a response and the body it decodes to.
fn decoded(resp: &TestResponse) -> (Option<String>, Vec<u8>) {
    match header(resp, "content-encoding") {
        Some(encoding) => (Some(encoding.to_owned()), inflate(encoding, &resp.body)),
        None => (None, resp.body.to_vec()),
    }
}

async fn encoding_of(relay: &TestRelay, path: &str, accept: Option<&str>) -> Option<String> {
    let resp = send(relay, "GET", path, accept).await;
    assert_eq!(resp.status, StatusCode::OK, "{path} {accept:?}");
    let (encoding, body) = decoded(&resp);
    assert_eq!(body, big().into_bytes());
    assert_eq!(
        header(&resp, "content-length"),
        Some(resp.body.len().to_string().as_str())
    );
    encoding
}

// --- the threshold -----------------------------------------------------------

#[tokio::test]
async fn gzip_is_chosen_from_300_bytes_and_not_below() {
    let relay = relay().await;
    let exact = send(&relay, "GET", "/pairing/exact", Some("gzip")).await;
    assert_eq!(header(&exact, "content-encoding"), Some("gzip"));
    assert_eq!(inflate("gzip", &exact.body), vec![b'a'; 300]);
    assert!(exact.body.len() < 300);
    assert_eq!(
        header(&exact, "content-length"),
        Some(exact.body.len().to_string().as_str())
    );

    let small = send(&relay, "GET", "/pairing/small", Some("gzip")).await;
    assert_eq!(header(&small, "content-encoding"), None);
    assert_eq!(small.body.len(), 299);
    assert_eq!(header(&small, "content-length"), Some("299"));

    // An empty body is never compressed, and has content-length 0.
    let empty = send(&relay, "GET", "/pairing/empty", Some("gzip")).await;
    assert_eq!(header(&empty, "content-encoding"), None);
    assert_eq!(header(&empty, "content-length"), Some("0"));
}

#[tokio::test]
async fn a_201_and_a_500_are_compressed_like_a_200() {
    let relay = relay().await;
    for (path, status) in [
        ("/pairing/created", 201),
        ("/pairing/err", 500),
        ("/pairing/nope", 404),
    ] {
        let resp = send(&relay, "GET", path, Some("gzip")).await;
        assert_eq!(resp.status.as_u16(), status);
        let compressed = header(&resp, "content-encoding") == Some("gzip");
        assert_eq!(compressed, status != 404, "{path}");
    }
}

// --- the encoding choice -----------------------------------------------------

#[tokio::test]
async fn zstd_then_gzip_then_x_gzip_then_deflate() {
    let relay = relay().await;
    // (accept-encoding, encoding Bandit 1.15 answered with)
    let cases: [(Option<&str>, Option<&str>); 29] = [
        (None, None),
        (Some("gzip, deflate, br, zstd"), Some("zstd")),
        (Some("zstd"), Some("zstd")),
        (Some("gzip"), Some("gzip")),
        (Some("gzip, deflate"), Some("gzip")),
        (Some("deflate"), Some("deflate")),
        (Some("gzip;q=0"), None),
        (Some("gzip;q=0, deflate"), Some("deflate")),
        (Some("*"), Some("zstd")),
        (Some("*;q=0"), None),
        (Some("x-gzip"), Some("x-gzip")),
        (Some("GZIP"), Some("gzip")),
        (Some("identity"), None),
        (Some("br"), None),
        (Some("gzip;q=0.5, zstd;q=0"), Some("gzip")),
        (Some("deflate;q=0.001, *;q=0"), Some("deflate")),
        (Some("gzip;q=abc"), Some("gzip")),
        (Some("gzip;q=0.0000"), Some("gzip")),
        (Some("gzip;q=-1"), None),
        (Some("gzip ; q=0"), None),
        (Some("gzip;foo=1;q=0"), None),
        (Some("gzip;q=.5"), Some("gzip")),
        (Some("gzip;q=0e5"), None),
        (Some("gzip, gzip;q=0"), Some("gzip")),
        (Some("gzip;q=0, gzip"), None),
        (Some("*;q=0, gzip"), Some("gzip")),
        (Some("zstd;q=0, gzip, deflate"), Some("gzip")),
        (Some("deflate, x-gzip"), Some("x-gzip")),
        (Some("gzip;q = 0"), Some("gzip")),
    ];
    for (accept, expected) in cases {
        assert_eq!(
            encoding_of(&relay, "/pairing/big", accept).await.as_deref(),
            expected,
            "accept-encoding: {accept:?}"
        );
    }
}

#[test]
fn negotiate_lists_the_acceptable_encodings_in_bandits_order() {
    assert_eq!(negotiate(None), Vec::<&str>::new());
    assert_eq!(
        negotiate(Some("gzip, deflate, br, zstd")),
        ["zstd", "gzip", "deflate"]
    );
    assert_eq!(negotiate(Some("gzip, deflate")), ["gzip", "deflate"]);
    assert_eq!(negotiate(Some("*")), ["zstd", "gzip", "x-gzip", "deflate"]);
    assert_eq!(
        negotiate(Some("*, gzip;q=0")),
        ["zstd", "x-gzip", "deflate"]
    );
    assert_eq!(negotiate(Some("deflate, gzip")), ["gzip", "deflate"]);
    // Plug's list/1 skips empty elements and strips spaces and tabs.
    assert_eq!(negotiate(Some(" ,\t gzip\t,, ")), ["gzip"]);
    // An overlong q reads as 1, as does one Float.parse rejects.
    assert_eq!(negotiate(Some("gzip;q=0.00000")), ["gzip"]);
    assert_eq!(negotiate(Some("gzip;q=9e999")), ["gzip"]);
    assert_eq!(negotiate(Some("gzip;q=+1")), ["gzip"]);
    assert_eq!(negotiate(Some("gzip;q=1.")), ["gzip"]);
}

#[tokio::test]
async fn only_the_first_accept_encoding_line_counts() {
    let relay = relay().await;
    let req = Request::get("/pairing/big")
        .header("accept-encoding", "zstd")
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let resp = relay.request(req).await;
    assert_eq!(header(&resp, "content-encoding"), Some("zstd"));
}

// --- vary --------------------------------------------------------------------

#[tokio::test]
async fn vary_accept_encoding_goes_on_every_answer_but_a_204() {
    let relay = relay().await;
    for (path, accept) in [
        ("/pairing/big", Some("gzip")),
        ("/pairing/big", None),
        ("/pairing/small", Some("gzip")),
        ("/pairing/empty", None),
        ("/pairing/notmod", Some("gzip")),
        ("/pairing/partial", Some("gzip")),
        ("/pairing/nope", None),
        ("/health", None),
    ] {
        let resp = send(&relay, "GET", path, accept).await;
        assert_eq!(all(&resp, "vary"), ["accept-encoding"], "{path} {accept:?}");
    }
    let resp = send(&relay, "GET", "/pairing/nocontent", Some("gzip")).await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
    assert!(all(&resp, "vary").is_empty());
}

#[tokio::test]
async fn an_existing_vary_is_kept_and_extended_by_a_second_line() {
    let relay = relay().await;
    // `vary: origin` gets a second line; one naming the token (in any case,
    // in a list) is left alone; `*` does not count.
    let resp = send(&relay, "GET", "/pairing/vary", Some("gzip")).await;
    assert_eq!(header(&resp, "content-encoding"), Some("gzip"));
    assert_eq!(all(&resp, "vary"), ["origin", "accept-encoding"]);

    let resp = send(&relay, "GET", "/pairing/vary_ae", Some("gzip")).await;
    assert_eq!(header(&resp, "content-encoding"), Some("gzip"));
    assert_eq!(all(&resp, "vary"), ["Origin, Accept-Encoding"]);

    let resp = send(&relay, "GET", "/pairing/vary_star", Some("gzip")).await;
    assert_eq!(all(&resp, "vary"), ["*", "accept-encoding"]);
}

// --- what is not compressed ---------------------------------------------------

#[tokio::test]
async fn no_compression_for_204_206_304_or_a_response_that_has_content_encoding() {
    let relay = relay().await;
    for path in [
        "/pairing/nocontent",
        "/pairing/notmod",
        "/pairing/partial",
        "/pairing/encoded",
    ] {
        let resp = send(&relay, "GET", path, Some("gzip")).await;
        let expected = if path == "/pairing/encoded" {
            Some("identity")
        } else {
            None
        };
        assert_eq!(header(&resp, "content-encoding"), expected, "{path}");
    }
    let partial = send(&relay, "GET", "/pairing/partial", Some("gzip")).await;
    assert_eq!(partial.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.body.len(), 480);
    let encoded = send(&relay, "GET", "/pairing/encoded", Some("gzip")).await;
    assert_eq!(encoded.body.len(), 480);
    let notmod = send(&relay, "GET", "/pairing/notmod", Some("gzip")).await;
    assert!(notmod.body.is_empty());
    assert_eq!(header(&notmod, "content-length"), None);
}

#[tokio::test]
async fn a_strong_etag_no_transform_or_an_incompressible_type_is_sent_as_it_is() {
    let relay = relay().await;
    for (path, compressed) in [
        ("/pairing/strong", false),
        ("/pairing/weak", true),
        ("/pairing/notransform", false),
        ("/pairing/octet", false),
        ("/pairing/png", false),
        ("/pairing/svg", true),
        ("/pairing/notype", true),
    ] {
        let resp = send(&relay, "GET", path, Some("gzip")).await;
        assert_eq!(
            header(&resp, "content-encoding") == Some("gzip"),
            compressed,
            "{path}"
        );
        assert_eq!(decoded(&resp).1, big().into_bytes(), "{path}");
    }
}

// --- HEAD --------------------------------------------------------------------

#[tokio::test]
async fn head_is_compressed_for_its_headers_and_carries_no_body() {
    let relay = relay().await;
    let get = send(&relay, "GET", "/pairing/big", Some("gzip")).await;
    let head = send(&relay, "HEAD", "/pairing/big", Some("gzip")).await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(header(&head, "content-encoding"), Some("gzip"));
    assert_eq!(all(&head, "vary"), ["accept-encoding"]);
    assert_eq!(
        header(&head, "content-length"),
        Some(get.body.len().to_string().as_str())
    );

    // Without a body worth compressing, the length is the plain one.
    let small = send(&relay, "HEAD", "/pairing/small", Some("gzip")).await;
    assert_eq!(header(&small, "content-encoding"), None);
    assert_eq!(header(&small, "content-length"), Some("299"));
    assert!(small.body.is_empty());

    let plain = send(&relay, "HEAD", "/pairing/big", None).await;
    assert_eq!(header(&plain, "content-length"), Some("480"));
    assert_eq!(header(&plain, "content-encoding"), None);

    // An empty body adds no length to a HEAD; a 304 and a 204 neither.
    let empty = send(&relay, "HEAD", "/pairing/empty", Some("gzip")).await;
    assert_eq!(header(&empty, "content-length"), None);
    assert_eq!(all(&empty, "vary"), ["accept-encoding"]);
    let notmod = send(&relay, "HEAD", "/pairing/notmod", Some("gzip")).await;
    assert_eq!(header(&notmod, "content-length"), None);
    let nocontent = send(&relay, "HEAD", "/pairing/nocontent", Some("gzip")).await;
    assert!(all(&nocontent, "vary").is_empty());

    let encoded = send(&relay, "HEAD", "/pairing/encoded", Some("gzip")).await;
    assert_eq!(header(&encoded, "content-encoding"), Some("identity"));
    assert_eq!(header(&encoded, "content-length"), Some("480"));
}

// --- the response cache ---------------------------------------------------------

#[tokio::test]
async fn a_cache_hit_is_compressed_like_the_miss_and_the_cache_holds_plain_bytes() {
    let relay = relay().await;
    relay.upstream.on("GET", "/tmdb/movies/603", 200, big());

    let miss = send(&relay, "GET", "/tmdb/movies/603", Some("gzip, zstd")).await;
    let hit = send(&relay, "GET", "/tmdb/movies/603", Some("gzip, zstd")).await;
    assert_eq!(relay.upstream.requests().len(), 1, "the second was a hit");
    for resp in [&miss, &hit] {
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(header(resp, "content-encoding"), Some("zstd"));
        assert_eq!(all(resp, "vary"), ["accept-encoding"]);
        assert_eq!(decoded(resp).1, big().into_bytes());
        assert_eq!(
            header(resp, "content-length"),
            Some(resp.body.len().to_string().as_str())
        );
    }
    assert_eq!(miss.body, hit.body);

    // A client that accepts nothing gets the stored bytes as they are.
    let plain = send(&relay, "GET", "/tmdb/movies/603", None).await;
    assert_eq!(plain.body, big().into_bytes());
    assert_eq!(header(&plain, "content-encoding"), None);
    let entry = relay
        .state
        .cache
        .get(&mydia_relay::cache::Cache::build_key(
            "GET",
            "/tmdb/movies/603",
            "",
        ))
        .await
        .expect("a cached entry");
    assert_eq!(entry.body, big().into_bytes());
}

// --- chunked responses -------------------------------------------------------------

#[tokio::test]
async fn a_chunked_response_is_compressed_only_with_deflate_as_the_first_choice() {
    let relay = relay().await;
    let both = format!("{}{}", big(), big());

    for accept in ["deflate", "deflate;q=0.5"] {
        let resp = send(&relay, "GET", "/pairing/chunked", Some(accept)).await;
        assert_eq!(
            header(&resp, "content-encoding"),
            Some("deflate"),
            "{accept}"
        );
        assert_eq!(header(&resp, "content-length"), None);
        assert_eq!(all(&resp, "vary"), ["accept-encoding"]);
        assert_eq!(inflate("deflate", &resp.body), both.clone().into_bytes());
    }
    for accept in ["deflate, gzip", "gzip", "zstd", "gzip, deflate, br, zstd"] {
        let resp = send(&relay, "GET", "/pairing/chunked", Some(accept)).await;
        assert_eq!(header(&resp, "content-encoding"), None, "{accept}");
        assert_eq!(resp.body, both.clone().into_bytes());
        assert_eq!(all(&resp, "vary"), ["accept-encoding"]);
    }
}

#[tokio::test]
async fn a_chunked_response_with_a_declared_length_is_left_alone() {
    let relay = relay().await;
    let resp = send(&relay, "GET", "/pairing/chunked_len", Some("deflate")).await;
    assert_eq!(header(&resp, "content-encoding"), None);
    assert!(all(&resp, "vary").is_empty());
    assert_eq!(resp.body.len(), 960);
}

#[tokio::test]
async fn a_large_body_is_compressed_off_the_async_workers() {
    use mydia_relay::ops::compression::BLOCKING_THRESHOLD;
    // 8 MB of pseudo-random JSON text: slow enough to compress to show.
    let mut body = String::with_capacity(8_000_000);
    body.push('"');
    let mut x: u32 = 7;
    while body.len() < 8_000_000 {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        body.push(char::from(b'a' + u8::try_from((x >> 16) % 26).unwrap()));
    }
    body.push('"');
    assert!(body.len() > BLOCKING_THRESHOLD);
    let len = body.len();
    let routes = axum::Router::new().route(
        "/big",
        get(move || {
            let body = body.clone();
            async move { json_resp(200, body) }
        }),
    );
    let relay = TestRelay::with_routes(&[], routes).await;
    let req = Request::get("/big")
        .header("accept-encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let (resp, took, stall) = support::with_stall(relay.request(req)).await;
    assert_eq!(header(&resp, "content-encoding"), Some("gzip"));
    assert_eq!(inflate("gzip", &resp.body).len(), len);
    assert!(
        stall < took / 2,
        "the runtime stalled {stall:?} of {took:?}: compression ran inline"
    );
}
