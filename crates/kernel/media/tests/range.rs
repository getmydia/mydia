#![allow(clippy::unwrap_used, reason = "tests")]

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use http_body_util::BodyExt;
use mydia_media::range::{READ_CHUNK, RangeSpec, parse, respond};

#[test]
fn range_edge_cases_match_elixir() {
    use RangeSpec::{Full, Partial, Unsatisfiable};
    let cases: &[(Option<&str>, u64, RangeSpec)] = &[
        (Some("bytes=0-0"), 100, Partial { start: 0, end: 0 }),
        (Some("bytes=-5000"), 100, Partial { start: 0, end: 99 }),
        (Some("bytes=-5"), 100, Partial { start: 95, end: 99 }),
        (Some("bytes=-0"), 100, Unsatisfiable),
        (Some("bytes=200-"), 100, Unsatisfiable),
        (Some("bytes=100-"), 100, Unsatisfiable),
        (Some("bytes=50-"), 100, Partial { start: 50, end: 99 }),
        (Some("bytes=0-5000"), 100, Partial { start: 0, end: 99 }),
        (Some("bytes=5-2"), 100, Unsatisfiable),
        (Some("bytes=0-1,4-5"), 100, Unsatisfiable),
        (Some("bytes=invalid"), 100, Unsatisfiable),
        (Some("items=0-1"), 100, Unsatisfiable),
        (Some("bytes=0-1"), 0, Unsatisfiable),
        (Some(""), 100, Unsatisfiable),
        (None, 100, Full),
        (None, 0, Full),
    ];
    for (header, size, want) in cases {
        assert_eq!(parse(*header, *size), *want, "{header:?} on {size}");
    }
}

async fn body_of(response: axum::response::Response) -> Vec<u8> {
    response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec()
}

fn file(len: usize) -> (tempfile::TempDir, std::path::PathBuf, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("movie.mkv");
    let bytes: Vec<u8> = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
    std::fs::write(&path, &bytes).unwrap();
    (dir, path, bytes)
}

fn ranged(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(header::RANGE, HeaderValue::from_str(value).unwrap());
    headers
}

#[tokio::test]
async fn respond_serves_206_and_head() {
    let (_dir, path, bytes) = file(1000);

    let partial = respond(
        &path,
        &Method::GET,
        &ranged("bytes=10-19"),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.headers()[header::CONTENT_RANGE], "bytes 10-19/1000");
    assert_eq!(partial.headers()[header::CONTENT_LENGTH], "10");
    assert_eq!(partial.headers()[header::ACCEPT_RANGES], "bytes");
    assert_eq!(partial.headers()[header::CONTENT_TYPE], "video/x-matroska");
    assert_eq!(body_of(partial).await, bytes[10..20]);

    let mut extra = HeaderMap::new();
    extra.insert("x-streaming-mode", HeaderValue::from_static("direct"));
    let full = respond(&path, &Method::GET, &HeaderMap::new(), extra).await;
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(full.headers()[header::ACCEPT_RANGES], "bytes");
    assert_eq!(full.headers()["x-streaming-mode"], "direct");
    assert_eq!(body_of(full).await, bytes);

    let head = respond(&path, &Method::HEAD, &HeaderMap::new(), HeaderMap::new()).await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "1000");
    assert!(body_of(head).await.is_empty());

    let head = respond(&path, &Method::HEAD, &ranged("bytes=0-0"), HeaderMap::new()).await;
    assert_eq!(head.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "1");
    assert!(body_of(head).await.is_empty());
}

#[tokio::test]
async fn respond_416_has_size() {
    let (_dir, path, _) = file(1000);
    let response = respond(
        &path,
        &Method::GET,
        &ranged("bytes=5000-"),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes */1000");
    let body: serde_json::Value = serde_json::from_slice(&body_of(response).await).unwrap();
    assert_eq!(body, serde_json::json!({"error": "Invalid range request"}));
}

#[tokio::test]
async fn respond_suffix_larger_than_file_is_whole_file() {
    let (_dir, path, bytes) = file(100);
    let response = respond(
        &path,
        &Method::GET,
        &ranged("bytes=-5000"),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(response.headers()[header::CONTENT_RANGE], "bytes 0-99/100");
    assert_eq!(body_of(response).await, bytes);
}

#[tokio::test]
async fn respond_missing_file_is_404() {
    let dir = tempfile::tempdir().unwrap();
    let response = respond(
        &dir.path().join("gone.mkv"),
        &Method::GET,
        &HeaderMap::new(),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: serde_json::Value = serde_json::from_slice(&body_of(response).await).unwrap();
    assert_eq!(body, serde_json::json!({"error": "File not found"}));
}

#[tokio::test]
async fn respond_streams_in_64_kib_chunks() {
    let (_dir, path, bytes) = file(200 * 1024);
    let res = respond(&path, &Method::GET, &HeaderMap::new(), HeaderMap::new()).await;
    let mut body = res.into_body();
    let mut sizes = Vec::new();
    let mut got = Vec::new();
    while let Some(frame) = body.frame().await {
        let data = frame.unwrap().into_data().unwrap();
        sizes.push(data.len());
        got.extend_from_slice(&data);
    }
    assert_eq!(got, bytes);
    assert_eq!(READ_CHUNK, 64 * 1024);
    assert_eq!(sizes[0], READ_CHUNK, "{sizes:?}");
}
