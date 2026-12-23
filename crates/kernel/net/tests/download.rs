//! `download_to_file`: streams a 2xx body into a file and leaves the
//! destination untouched when the answer is not a success.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::time::Duration;

use axum::Router;
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::get;
use mydia_net::{Client, NetError};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_BYTES: usize = 1024 * 1024;

/// Serves `router` on a free localhost port; returns the port.
async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

/// Serves one raw HTTP/1.1 response, then closes the connection.
async fn serve_raw(response: &'static [u8]) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 1024];
        let _ = socket.read(&mut request).await;
        socket.write_all(response).await.unwrap();
        let _ = socket.shutdown().await;
    });
    port
}

#[tokio::test]
async fn writes_body_and_returns_byte_count() {
    let port = serve(Router::new().route(
        "/archive",
        get(|| async { (StatusCode::OK, "mydia archive bytes") }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("download.zip");
    let written = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/archive"),
            &dest,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(written, 19);
    assert_eq!(std::fs::read(&dest).unwrap(), b"mydia archive bytes");
}

#[tokio::test]
async fn truncates_an_existing_destination() {
    let port =
        serve(Router::new().route("/small", get(|| async { (StatusCode::OK, "new") }))).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("existing.zip");
    std::fs::write(&dest, b"a much longer stale download").unwrap();
    let written = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/small"),
            &dest,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(written, 3);
    assert_eq!(std::fs::read(&dest).unwrap(), b"new");
}

#[tokio::test]
async fn empty_body_writes_an_empty_file() {
    let port = serve(Router::new().route("/empty", get(|| async { (StatusCode::OK, "") }))).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("empty.zip");
    let written = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/empty"),
            &dest,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(written, 0);
    assert_eq!(std::fs::read(&dest).unwrap(), b"");
}

#[tokio::test]
async fn non_success_status_returns_status_without_touching_destination() {
    let port = serve(Router::new().route(
        "/missing",
        get(|| async { (StatusCode::NOT_FOUND, "not here") }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{port}/missing");

    // A destination that does not exist is not created.
    let absent = dir.path().join("absent.zip");
    let err = Client::direct()
        .download_to_file(&url, &absent, TIMEOUT, MAX_BYTES)
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::Status(404)), "{err:?}");
    assert_eq!(err.to_string(), "HTTP 404");
    assert!(!absent.exists());

    // An existing destination keeps its contents.
    let existing = dir.path().join("existing.zip");
    std::fs::write(&existing, b"keep me").unwrap();
    let err = Client::direct()
        .download_to_file(&url, &existing, TIMEOUT, MAX_BYTES)
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::Status(404)), "{err:?}");
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep me");
}

#[tokio::test]
async fn timeout_is_a_request_error_without_the_url() {
    let port = serve(Router::new().route(
        "/slow",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            StatusCode::OK
        }),
    ))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("slow.zip");
    let err = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/slow?token=secret-value"),
            &dest,
            Duration::from_millis(50),
            MAX_BYTES,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::Request(_)), "{err:?}");
    assert!(!err.to_string().contains("secret-value"), "{err}");
    assert!(!dest.exists());
}

#[tokio::test]
async fn content_length_over_cap_fails_before_creating_destination() {
    let port =
        serve(Router::new().route("/large", get(|| async { (StatusCode::OK, vec![b'a'; 64]) })))
            .await;
    let dir = tempfile::tempdir().unwrap();
    let url = format!("http://127.0.0.1:{port}/large");

    let absent = dir.path().join("absent.zip");
    let err = Client::direct()
        .download_to_file(&url, &absent, TIMEOUT, 10)
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::TooLarge(10)), "{err:?}");
    assert!(!absent.exists());

    let existing = dir.path().join("existing.zip");
    std::fs::write(&existing, b"keep me").unwrap();
    let err = Client::direct()
        .download_to_file(&url, &existing, TIMEOUT, 10)
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::TooLarge(10)), "{err:?}");
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep me");
}

#[tokio::test]
async fn streaming_body_over_cap_removes_the_destination() {
    let port =
        serve_raw(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n012345678901234567890123456789")
            .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("stream.zip");
    let err = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/stream"),
            &dest,
            TIMEOUT,
            10,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::TooLarge(10)), "{err:?}");
    assert!(!dest.exists());
}

#[tokio::test]
async fn mid_stream_error_removes_the_partial_destination() {
    let port = serve_raw(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\npartial-body-").await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("truncated.zip");
    let err = Client::direct()
        .download_to_file(
            &format!("http://127.0.0.1:{port}/truncated"),
            &dest,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap_err();
    assert!(matches!(err, NetError::Request(_)), "{err:?}");
    assert!(!dest.exists());
}

#[tokio::test]
async fn get_stream_hands_over_the_body_and_reports_a_short_one() {
    let read = async |port: u16| {
        let url = format!("http://127.0.0.1:{port}/engine");
        let mut stream = Client::direct().get_stream(&url, TIMEOUT).await?;
        let mut body = Vec::new();
        while let Some(chunk) = stream.chunk().await? {
            body.extend_from_slice(&chunk);
        }
        Ok::<_, NetError>((stream.content_length(), body))
    };

    let port = serve_raw(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nbody").await;
    assert_eq!(read(port).await.unwrap(), (Some(4), b"body".to_vec()));

    let port = serve_raw(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nbody").await;
    let err = read(port).await.unwrap_err();
    assert!(matches!(err, NetError::Request(_)), "{err:?}");

    let port = serve_raw(b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\ngone").await;
    let err = read(port).await.unwrap_err();
    assert!(matches!(err, NetError::Status(404)), "{err:?}");
}

#[tokio::test]
async fn resume_appends_a_partial_response_and_returns_the_total() {
    let router = Router::new().route(
        "/file",
        get(|headers: HeaderMap| async move {
            let range = headers
                .get(header::RANGE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            assert_eq!(range, "bytes=5-");
            (StatusCode::PARTIAL_CONTENT, " world")
        }),
    );
    let port = serve(router).await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file.part");
    std::fs::write(&dest, b"hello").unwrap();
    let total = Client::direct()
        .download_to_file_resume(
            &format!("http://127.0.0.1:{port}/file"),
            &dest,
            5,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(total, 11);
    assert_eq!(std::fs::read(&dest).unwrap(), b"hello world");
}

#[tokio::test]
async fn resume_restarts_when_a_server_ignores_the_range() {
    let port =
        serve(Router::new().route("/file", get(|| async { (StatusCode::OK, "new full body") })))
            .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("file.part");
    std::fs::write(&dest, b"a much longer stale body").unwrap();
    let total = Client::direct()
        .download_to_file_resume(
            &format!("http://127.0.0.1:{port}/file"),
            &dest,
            5,
            TIMEOUT,
            MAX_BYTES,
        )
        .await
        .unwrap();
    assert_eq!(total, 13);
    assert_eq!(std::fs::read(&dest).unwrap(), b"new full body");
}
