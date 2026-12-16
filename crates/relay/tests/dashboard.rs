//! The dashboard foundation: basic auth (`dashboard_auth_test.exs`), the
//! CSRF guard, the `:browser` pipeline, the layout, `Plug.Static`'s CSS, the
//! fall-through to the API router, and `GET /logs/raw`
//! (`logs_raw_controller_test.exs`).

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    reason = "test code"
)]

mod support;

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use chrono::{TimeZone as _, Utc};
use http_body_util::BodyExt as _;
use mydia_relay::dashboard::{assets, csrf, logs_raw};
use mydia_relay::player_logs::ingest::{Batch, Meta, Record};
use mydia_relay::player_logs::query::Query;
use mydia_relay::player_logs::{Ingested, PlayerLogs};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse, admin_auth};
use tower::ServiceExt as _;

const DEVICE_ID: &str = "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f";
/// 2026-09-22 14:03:12.345 UTC.
const T: i64 = 1_790_085_792_345;

fn header<'a>(resp: &'a TestResponse, name: &str) -> Option<&'a str> {
    resp.headers.get(name).map(|v| v.to_str().unwrap())
}

fn basic_auth(user: &str, pass: &str) -> String {
    mydia_relay::dashboard::auth::encode_basic_auth(user, pass)
}

async fn get_with(relay: &TestRelay, path: &str, headers: &[(&str, &str)]) -> TestResponse {
    let mut req = Request::get(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    relay.request(req.body(Body::empty()).unwrap()).await
}

// ---- dashboard_auth_test.exs ----

#[tokio::test]
async fn dashboard_auth_test__get_feedback_requires_credentials() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/feedback").await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    let challenges: Vec<_> = resp.headers.get_all("www-authenticate").iter().collect();
    assert_eq!(challenges.len(), 1);
    assert!(
        challenges[0]
            .to_str()
            .unwrap()
            .contains("Metadata Relay Dashboard")
    );
}

#[tokio::test]
async fn dashboard_auth_test__get_feedback_rejects_wrong_credentials() {
    let relay = TestRelay::new().await;
    let resp = get_with(
        &relay,
        "/feedback",
        &[("authorization", &basic_auth("admin", "wrong"))],
    )
    .await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn dashboard_auth_test__get_errors_requires_credentials() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/errors").await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    assert_eq!(resp.headers.get_all("www-authenticate").iter().count(), 1);
}

#[tokio::test]
async fn dashboard_auth_test__an_empty_authorization_header_is_rejected_against_the_configured_non_blank_credentials()
 {
    let relay = TestRelay::new().await;
    let resp = get_with(&relay, "/errors", &[("authorization", "Basic Og==")]).await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
}

// private_by_default_test.exs (the rest is in tests/ops.rs).
#[tokio::test]
async fn private_by_default_test__through_the_endpoint_a_maintainer_dashboard_is_private_no_store_even_on_a_401()
 {
    let relay = TestRelay::new().await;
    let resp = relay.get("/errors").await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
}

// ---- Plug.BasicAuth's 401, exactly ----

#[tokio::test]
async fn the_401_is_plug_basic_auth_s() {
    let relay = TestRelay::new().await;
    for path in [
        "/feedback",
        "/logs/raw?device=x",
        "/logs/devices/abc",
        "/errors/1/2",
    ] {
        let resp = relay.get(path).await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(resp.text(), "Unauthorized");
        assert_eq!(
            header(&resp, "www-authenticate"),
            Some(r#"Basic realm="Metadata Relay Dashboard""#)
        );
        assert_eq!(header(&resp, "content-type"), None);
        assert_eq!(header(&resp, "vary"), Some("accept-encoding"));
        assert!(resp.headers.contains_key("x-request-id"));
    }
}

#[tokio::test]
async fn credentials_are_parsed_as_plug_does() {
    let relay = TestRelay::with_env(&[
        ("DASHBOARD_USERNAME", "ad:min"),
        ("DASHBOARD_PASSWORD", "pa:ss"),
    ])
    .await;
    // The first colon splits: user `ad`, password `min:pa:ss`.
    let resp = get_with(
        &relay,
        "/feedback",
        &[("authorization", &basic_auth("ad:min", "pa:ss"))],
    )
    .await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);

    let relay = TestRelay::new().await;
    let ok = basic_auth("admin", "admin");
    assert_eq!(
        get_with(&relay, "/feedback", &[("authorization", &ok)])
            .await
            .status,
        StatusCode::OK
    );
    // `basic` in lower case, no padding, or two headers: refused.
    let lower = ok.replacen("Basic", "basic", 1);
    let unpadded = basic_auth("admin", "admi").trim_end_matches('=').to_owned();
    for value in [lower.as_str(), unpadded.as_str()] {
        let resp = get_with(&relay, "/feedback", &[("authorization", value)]).await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{value}");
    }
    let twice = relay
        .request(
            Request::get("/feedback")
                .header("authorization", &ok)
                .header("authorization", &ok)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(twice.status, StatusCode::UNAUTHORIZED);
}

// ---- the :browser pipeline and the layout ----

#[tokio::test]
async fn a_page_renders_in_the_layout_with_secure_browser_headers() {
    let relay = TestRelay::new().await;
    let resp = relay.dashboard_get("/feedback").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        header(&resp, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert_eq!(
        header(&resp, "referrer-policy"),
        Some("strict-origin-when-cross-origin")
    );
    assert_eq!(
        header(&resp, "content-security-policy"),
        Some("base-uri 'self'; frame-ancestors 'self';")
    );
    assert_eq!(header(&resp, "x-content-type-options"), Some("nosniff"));
    assert_eq!(
        header(&resp, "x-permitted-cross-domain-policies"),
        Some("none")
    );
    let html = resp.text();
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("<title>Feedback Dashboard · Metadata Relay</title>"));
    assert!(html.contains(r#"<link rel="stylesheet" href="/assets/css/app.css" />"#));
    assert!(html.contains(r#"<body class="antialiased">"#));
    assert!(html.contains(
        r#"<div class="mx-auto flex min-h-screen w-full max-w-7xl flex-col gap-6 px-4 py-6 sm:px-6 lg:px-8">"#
    ));
    assert!(!html.contains("app.js"));
    assert!(!html.contains("csrf-token"));
}

#[tokio::test]
async fn the_401_of_a_page_carries_the_secure_browser_headers_and_logs_raw_s_does_not() {
    let relay = TestRelay::new().await;
    let page = relay.get("/installs").await;
    assert_eq!(page.status, StatusCode::UNAUTHORIZED);
    assert_eq!(header(&page, "x-content-type-options"), Some("nosniff"));
    let raw = relay.get("/logs/raw").await;
    assert_eq!(raw.status, StatusCode::UNAUTHORIZED);
    assert_eq!(header(&raw, "x-content-type-options"), None);
}

#[tokio::test]
async fn a_page_that_cannot_answer_html_is_406_before_the_auth() {
    let relay = TestRelay::new().await;
    let resp = get_with(&relay, "/feedback", &[("accept", "application/json")]).await;
    assert_eq!(resp.status, StatusCode::NOT_ACCEPTABLE);
    assert_eq!(resp.json(), json!({"error": "Not Acceptable"}));
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));

    let resp = get_with(&relay, "/feedback?_format=json", &[]).await;
    assert_eq!(resp.status, StatusCode::NOT_ACCEPTABLE);

    // Any range naming HTML, whatever its q, or */* anywhere, is fine.
    for accept in [
        "application/json;q=1, text/html;q=0",
        "text/*",
        "application/json, */*;q=0.1",
        "TEXT/HTML",
    ] {
        let resp = get_with(&relay, "/feedback", &[("accept", accept)]).await;
        assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{accept}");
    }
    // /logs/raw is not in :browser.
    let resp = get_with(&relay, "/logs/raw", &[("accept", "application/json")]).await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
}

// ---- the router: Phoenix's `forward "/"` ----

#[tokio::test]
async fn an_unmatched_method_on_a_dashboard_path_goes_to_the_api_router() {
    let relay = TestRelay::new().await;
    for (method, path) in [
        ("POST", "/installs"),
        ("DELETE", "/logs/raw"),
        ("PUT", "/errors/1"),
    ] {
        let resp = relay
            .request(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(resp.text(), "Not found");
    }
    // POST /feedback is the API's feedback submission, never the dashboard's.
    let resp = relay
        .request(
            Request::post("/feedback")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await;
    assert_ne!(resp.status, StatusCode::UNAUTHORIZED);
    assert_ne!(resp.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_ne!(resp.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn head_on_a_dashboard_is_routed_as_get() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::head("/feedback")
                .header("authorization", admin_auth())
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(resp.body.is_empty());
}

// ---- the CSRF guard ----

fn guarded() -> Router {
    Router::new()
        .route("/feedback/{id}/read", post(|| async { "done" }))
        .layer(axum::middleware::from_fn(csrf::guard))
}

async fn post_from(headers: &[(&str, &str)]) -> (StatusCode, String) {
    let mut req = Request::post("/feedback/1/read").header("host", "relay.mydia.dev");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let resp = guarded()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn cross_site_post_is_403() {
    for headers in [
        &[][..],
        &[("sec-fetch-site", "cross-site")][..],
        &[("sec-fetch-site", "same-site")][..],
        &[("origin", "https://evil.example")][..],
        &[("origin", "null")][..],
        &[("origin", "https://relay.mydia.dev:8443")][..],
        &[("referer", "https://evil.example/feedback")][..],
        // Origin wins over Referer.
        &[
            ("origin", "https://evil.example"),
            ("referer", "https://relay.mydia.dev/feedback"),
        ][..],
    ] {
        let (status, body) = post_from(headers).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{headers:?}");
        assert_eq!(body, csrf::REFUSED);
    }
}

#[tokio::test]
async fn same_origin_post_passes() {
    for headers in [
        &[("sec-fetch-site", "same-origin")][..],
        &[("origin", "https://relay.mydia.dev")][..],
        &[("origin", "https://RELAY.mydia.dev:443")][..],
        &[("origin", "http://relay.mydia.dev")][..],
        &[("referer", "https://relay.mydia.dev/feedback?state=unread")][..],
    ] {
        let (status, body) = post_from(headers).await;
        assert_eq!(status, StatusCode::OK, "{headers:?}");
        assert_eq!(body, "done");
    }
    // A Host with a port: the Origin must name it.
    let resp = guarded()
        .oneshot(
            Request::post("/feedback/1/read")
                .header("host", "localhost:4001")
                .header("origin", "http://localhost:4001")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_csrf_guard_leaves_other_methods_alone() {
    let app = Router::new()
        .route("/x", axum::routing::get(|| async { "ok" }))
        .layer(axum::middleware::from_fn(csrf::guard));
    let resp = app
        .oneshot(
            Request::get("/x")
                .header("origin", "https://evil.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

// ---- Plug.Static ----

#[tokio::test]
async fn the_css_is_served_as_plug_static_serves_it() {
    let relay = TestRelay::new().await;
    let resp = relay.get(assets::APP_CSS_PATH).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(&resp.body[..], assets::APP_CSS);
    assert_eq!(header(&resp, "content-type"), Some("text/css"));
    assert_eq!(header(&resp, "cache-control"), Some("public"));
    assert_eq!(header(&resp, "accept-ranges"), Some("bytes"));
    let length = assets::APP_CSS.len().to_string();
    assert_eq!(header(&resp, "content-length"), Some(length.as_str()));
    let etag = header(&resp, "etag").unwrap().to_owned();
    assert!(etag.starts_with('"') && etag.ends_with('"'));
    // Before the endpoint's other plugs, and sent as a file: no request id,
    // no CORS, never compressed, no vary.
    assert_eq!(header(&resp, "x-request-id"), None);
    assert_eq!(header(&resp, "vary"), None);
    let gz = get_with(
        &relay,
        "/assets/css/app.css",
        &[("accept-encoding", "gzip"), ("origin", "https://x.example")],
    )
    .await;
    assert_eq!(header(&gz, "content-encoding"), None);
    assert_eq!(header(&gz, "access-control-allow-origin"), None);
    assert_eq!(&gz.body[..], assets::APP_CSS);

    // Path segments as Plug.Static reads them.
    for path in ["//assets//css/app.css/", "/assets/css/app%2Ecss"] {
        assert_eq!(relay.get(path).await.status, StatusCode::OK, "{path}");
    }

    // The etag answers 304 (sent with send_resp: Bandit adds vary).
    let fresh = get_with(&relay, "/assets/css/app.css", &[("if-none-match", &etag)]).await;
    assert_eq!(fresh.status, StatusCode::NOT_MODIFIED);
    assert!(fresh.body.is_empty());
    assert_eq!(header(&fresh, "etag"), Some(etag.as_str()));
    assert_eq!(header(&fresh, "cache-control"), Some("public"));
    assert_eq!(header(&fresh, "content-type"), None);
    assert_eq!(header(&fresh, "vary"), Some("accept-encoding"));
    let listed = get_with(
        &relay,
        "/assets/css/app.css",
        &[("if-none-match", &format!("{etag}, \"other\""))],
    )
    .await;
    assert_eq!(listed.status, StatusCode::OK);

    // A vsn query: immutable, no etag.
    let vsn = relay.get("/assets/css/app.css?vsn=d").await;
    assert_eq!(vsn.status, StatusCode::OK);
    assert_eq!(
        header(&vsn, "cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(header(&vsn, "etag"), None);
}

#[tokio::test]
async fn the_css_answers_head_and_ranges() {
    let relay = TestRelay::new().await;
    let size = assets::APP_CSS.len();
    let head = relay
        .request(
            Request::head("/assets/css/app.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(head.status, StatusCode::OK);
    assert!(head.body.is_empty());
    assert_eq!(
        header(&head, "content-length"),
        Some(size.to_string().as_str())
    );

    let part = get_with(&relay, "/assets/css/app.css", &[("range", "bytes=10-19")]).await;
    assert_eq!(part.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(&part.body[..], &assets::APP_CSS[10..20]);
    assert_eq!(
        header(&part, "content-range"),
        Some(format!("bytes 10-19/{size}").as_str())
    );
    assert_eq!(header(&part, "vary"), None);

    let suffix = get_with(&relay, "/assets/css/app.css", &[("range", "bytes=-5")]).await;
    assert_eq!(suffix.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(&suffix.body[..], &assets::APP_CSS[size - 5..]);

    let beyond = get_with(
        &relay,
        "/assets/css/app.css",
        &[("range", &format!("bytes={size}-"))],
    )
    .await;
    assert_eq!(beyond.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        header(&beyond, "content-range"),
        Some(format!("bytes */{size}").as_str())
    );

    for whole in ["bytes=0-", "bytes=0-5,10-15", "items=0-5", "bytes=5-2"] {
        let resp = get_with(&relay, "/assets/css/app.css", &[("range", whole)]).await;
        assert_eq!(resp.status, StatusCode::OK, "{whole}");
        assert_eq!(resp.body.len(), size);
    }
}

#[tokio::test]
async fn other_static_paths_fall_through_or_are_refused_as_plug_static_does() {
    let relay = TestRelay::new().await;
    // The LiveView client is not shipped: the API router's 404.
    let js = relay.get("/assets/js/app.js").await;
    assert_eq!(js.status, StatusCode::NOT_FOUND);
    assert_eq!(js.text(), "Not found");
    // Not GET or HEAD: not Plug.Static's.
    let post = relay
        .request(
            Request::post("/assets/css/app.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(post.text(), "Not found");
    // InvalidPathError: 400 on the bare conn.
    let bad = relay.get("/assets/%2E%2E/secret").await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    assert_eq!(bad.json(), json!({"error": "Bad Request"}));
    assert_eq!(header(&bad, "x-request-id"), None);
    let html = get_with(&relay, "/css/a%3Ab", &[("accept", "text/html")]).await;
    assert_eq!(html.status, StatusCode::BAD_REQUEST);
    assert_eq!(html.text(), "Bad Request");
    // A malformed escape: URI.decode raises.
    let raised = get_with(&relay, "/images/%zz", &[("accept", "text/html")]).await;
    assert_eq!(raised.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(raised.text().contains("<h1>500</h1>"));
    // A first segment outside `only`: the routers.
    assert_eq!(relay.get("/static/%2E%2E/x").await.text(), "Not found");
}

// ---- logs_raw_controller_test.exs ----

fn record_map(overrides: Value) -> Value {
    let mut base = json!({
        "t": T,
        "l": "info",
        "tag": "PlaybackController",
        "msg": "Opened the stream",
        "sid": "a3f09c1e",
        "src": "dart"
    });
    for (k, v) in overrides.as_object().unwrap() {
        base[k] = v.clone();
    }
    base
}

fn meta(overrides: impl FnOnce(&mut Meta)) -> Meta {
    let mut meta = Meta {
        device_id: DEVICE_ID.to_owned(),
        kind: "stream".to_owned(),
        report: None,
        device_name: Some("Work MacBook".to_owned()),
        platform: Some("macos".to_owned()),
        os_version: Some("macOS 15.6".to_owned()),
        app_version: Some("0.15.0".to_owned()),
        build: Some("150".to_owned()),
        note: None,
    };
    overrides(&mut meta);
    meta
}

fn batch(meta: Meta, records: &[Value]) -> Batch {
    Batch {
        meta,
        records: records
            .iter()
            .map(|map| Record {
                t: map["t"].as_i64().unwrap(),
                sid: map["sid"].as_str().map(str::to_owned),
                line: serde_json::to_string(map).unwrap(),
            })
            .collect(),
        size: 1_000,
        dropped: 0,
    }
}

async fn ingest(relay: &TestRelay, batch: &Batch) -> Ingested {
    PlayerLogs::from_state(&relay.state)
        .ingest(batch, Utc::now())
        .await
        .unwrap()
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

async fn raw(relay: &TestRelay, params: &[(&str, &str)]) -> TestResponse {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params)
        .finish();
    relay.dashboard_get(&format!("/logs/raw?{query}")).await
}

fn lines(resp: &TestResponse) -> Vec<String> {
    resp.text()
        .split('\n')
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn logs_raw_controller_test__requires_the_dashboard_credentials() {
    let relay = TestRelay::new().await;
    assert_eq!(
        relay.get("/logs/raw?device=anything").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn logs_raw_controller_test__prints_a_devices_recent_lines_oldest_first_after_a_header() {
    let relay = TestRelay::new().await;
    let t = now_ms();
    let records = [
        record_map(json!({"t": t - 2_000, "msg": "first"})),
        record_map(json!({"t": t - 1_000, "l": "warn", "tag": "P2P", "msg": "second"})),
    ];
    assert_eq!(
        ingest(&relay, &batch(meta(|_| {}), &records)).await,
        Ingested::Stream
    );

    let resp = raw(&relay, &[("device", DEVICE_ID)]).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        header(&resp, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    let [header_line, first, second] = lines(&resp).try_into().unwrap();
    assert!(header_line.contains(&format!("# device Work MacBook ({DEVICE_ID})")));
    let pattern = regex::Regex::new(
        r"\A\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{3} INFO  \[PlaybackController\] sid=a3f09c1e first\z",
    )
    .unwrap();
    assert!(pattern.is_match(&first), "{first}");
    assert!(second.contains("WARN  [P2P] sid=a3f09c1e second"));
}

#[tokio::test]
async fn logs_raw_controller_test__finds_a_device_by_name_ignoring_case() {
    let relay = TestRelay::new().await;
    let records = [record_map(json!({"t": now_ms()}))];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;
    assert_eq!(
        raw(&relay, &[("device", "work macbook")]).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn logs_raw_controller_test__an_ambiguous_name_is_409_and_lists_both_devices() {
    let relay = TestRelay::new().await;
    let other = "0b7d3c2e-1a4f-4e6b-9c8d-2f3e4a5b6c7d";
    let records = [record_map(json!({"t": now_ms()}))];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;
    ingest(
        &relay,
        &batch(meta(|m| m.device_id = other.to_owned()), &records),
    )
    .await;

    let resp = raw(&relay, &[("device", "Work MacBook")]).await;
    assert_eq!(resp.status, StatusCode::CONFLICT);
    let body = resp.text();
    assert!(body.contains(DEVICE_ID));
    assert!(body.contains(other));
    assert!(body.starts_with("Several devices have that name; pass one of these IDs:\n  "));
    assert_eq!(
        header(&resp, "content-type"),
        Some("text/plain; charset=utf-8")
    );
}

#[tokio::test]
async fn logs_raw_controller_test__an_unknown_device_or_code_is_404() {
    let relay = TestRelay::new().await;
    let resp = raw(&relay, &[("device", "Nobody")]).await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), "No logs for that device or code\n");
    assert_eq!(
        raw(&relay, &[("code", "LOG-000000")]).await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn logs_raw_controller_test__filters_by_level_tag_session_and_text() {
    let relay = TestRelay::new().await;
    let t = now_ms();
    let records = [
        record_map(json!({"t": t - 4_000, "l": "info", "tag": "P2P", "msg": "dialing"})),
        record_map(json!({"t": t - 3_000, "l": "warn", "tag": "P2P", "msg": "Path lost"})),
        record_map(json!({"t": t - 2_000, "l": "error", "tag": "Auth", "msg": "refused"})),
        record_map(
            json!({"t": t - 1_000, "l": "warn", "tag": "P2P", "msg": "path lost", "sid": "other"}),
        ),
    ];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;

    let count = |params: Vec<(&'static str, &'static str)>| {
        let relay = &relay;
        async move {
            let mut all = vec![("device", DEVICE_ID)];
            all.extend(params);
            lines(&raw(relay, &all).await).len()
        }
    };
    assert_eq!(count(vec![("level", "warn")]).await, 1 + 3);
    assert_eq!(count(vec![("tag", "P2P,Auth")]).await, 1 + 4);
    assert_eq!(count(vec![("session", "other")]).await, 1 + 1);
    assert_eq!(count(vec![("grep", "PATH LOST")]).await, 1 + 2);
}

#[tokio::test]
async fn logs_raw_controller_test__since_and_until_take_durations_and_iso_times() {
    let relay = TestRelay::new().await;
    let t = now_ms();
    let records = [
        record_map(json!({"t": t - 3 * 3_600_000, "msg": "old"})),
        record_map(json!({"t": t - 60_000, "msg": "recent"})),
    ];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;

    let [_header, recent] = lines(&raw(&relay, &[("device", DEVICE_ID)]).await)
        .try_into()
        .unwrap();
    assert!(recent.contains("recent"));

    assert_eq!(
        lines(&raw(&relay, &[("device", DEVICE_ID), ("since", "4h")]).await).len(),
        1 + 2
    );

    let until = Utc
        .timestamp_millis_opt(t - 3_600_000)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let [_header, old] = lines(
        &raw(
            &relay,
            &[("device", DEVICE_ID), ("since", "4h"), ("until", &until)],
        )
        .await,
    )
    .try_into()
    .unwrap();
    assert!(old.contains("old"));
}

#[tokio::test]
async fn logs_raw_controller_test__a_report_prints_its_header_and_every_line_whatever_its_age() {
    let relay = TestRelay::new().await;
    let report = batch(
        meta(|m| {
            m.kind = "report".to_owned();
            m.note = Some("Subtitles vanish".to_owned());
        }),
        &[record_map(json!({}))],
    );
    let Ingested::Report(code) = ingest(&relay, &report).await else {
        panic!("a report");
    };

    let [header_line, line] = lines(&raw(&relay, &[("code", &code)]).await)
        .try_into()
        .unwrap();
    assert!(header_line.contains(&format!("# report {code} from Work MacBook")));
    assert!(header_line.contains("Subtitles vanish"));
    assert!(line.contains("Opened the stream"));
}

#[tokio::test]
async fn logs_raw_controller_test__caps_the_output_and_says_so() {
    // `put_logs_config(:raw_max_lines, 2)`: the cap is set on the query.
    let relay = TestRelay::new().await;
    let t = now_ms();
    let records: Vec<Value> = (1..=3).map(|i| record_map(json!({"t": t - i}))).collect();
    ingest(&relay, &batch(meta(|_| {}), &records)).await;

    let params: HashMap<String, String> = [("device".to_owned(), DEVICE_ID.to_owned())].into();
    let mut query = Query::parse(&params, now_ms()).unwrap();
    query.max_lines = 2;
    let resp = logs_raw::stream(&relay.state, query, false).await;
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&body).into_owned();
    let lines: Vec<&str> = text.split('\n').filter(|l| !l.is_empty()).collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[3], "-- truncated --");
}

#[tokio::test]
async fn logs_raw_controller_test__unreadable_parameters_are_400() {
    let relay = TestRelay::new().await;
    let resp = raw(&relay, &[("device", DEVICE_ID), ("since", "yesterday")]).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        "Could not read \"yesterday\" as a duration (30m, 2h, 3d) or an ISO 8601 time\n"
    );
    let resp = raw(&relay, &[]).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), "Pass device=<id or name> or code=<LOG-...>\n");
}

// ---- /logs/raw beyond the Elixir suite ----

#[tokio::test]
async fn logs_raw_refuses_non_string_parameters_as_query_parse_does() {
    let relay = TestRelay::new().await;
    let cases = [
        ("device=x&since[]=1h", "Could not read [\"1h\"] as a time\n"),
        (
            "device=x&since=nope&until[a]=1",
            "Could not read \"nope\" as a duration (30m, 2h, 3d) or an ISO 8601 time\n",
        ),
        (
            "device=x&level[]=warn",
            "level must be debug, info, warn or error\n",
        ),
        // The target comes first.
        (
            "device[]=x&since[]=1h",
            "Pass device=<id or name> or code=<LOG-...>\n",
        ),
    ];
    for (query, body) in cases {
        let resp = relay.dashboard_get(&format!("/logs/raw?{query}")).await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(resp.text(), body, "{query}");
    }
}

#[tokio::test]
async fn logs_raw_streams_in_batches() {
    let relay = TestRelay::new().await;
    let t = now_ms();
    // One stored chunk of 2,000 lines, then a second, later one.
    let first: Vec<Value> = (0..2_000)
        .map(|i| record_map(json!({"t": t - 600_000 + i, "msg": format!("first {i}")})))
        .collect();
    ingest(&relay, &batch(meta(|_| {}), &first)).await;
    let second = [record_map(json!({"t": t - 1_000, "msg": "second file"}))];
    ingest(&relay, &batch(meta(|_| {}), &second)).await;

    let resp = relay
        .app()
        .oneshot(
            Request::get(format!("/logs/raw?device={DEVICE_ID}"))
                .header("authorization", admin_auth())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(!resp.headers().contains_key("content-length"));
    let mut body = resp.into_body();
    let mut next_frame = async || {
        let frame = body.frame().await?.unwrap();
        Some(String::from_utf8(frame.into_data().unwrap().to_vec()).unwrap())
    };

    let header_frame = next_frame().await.unwrap();
    assert!(header_frame.starts_with("# device Work MacBook"));
    let batch1 = next_frame().await.unwrap();
    assert_eq!(batch1.lines().count(), 500);
    assert!(batch1.lines().next().unwrap().ends_with(" first 0"));

    // The second file is opened only once the first is done: deleting it
    // now drops it from the answer.
    let chunks = PlayerLogs::from_state(&relay.state)
        .chunks_for_device(DEVICE_ID, None, None)
        .await
        .unwrap();
    assert_eq!(chunks.len(), 2);
    let store = PlayerLogs::from_state(&relay.state).store().clone();
    std::fs::remove_file(store.absolute(&chunks[1].path)).unwrap();

    let mut remaining = Vec::new();
    while let Some(frame) = next_frame().await {
        remaining.push(frame);
    }
    assert_eq!(
        remaining
            .iter()
            .map(|f| f.lines().count())
            .collect::<Vec<_>>(),
        [500, 500, 500]
    );
    assert!(
        remaining[2]
            .lines()
            .last()
            .unwrap()
            .ends_with(" first 1999")
    );
    assert!(!remaining.concat().contains("second file"));
}

#[tokio::test]
async fn logs_raw_is_compressed_as_a_chunked_response() {
    let relay = TestRelay::new().await;
    let records = [record_map(json!({"t": now_ms()}))];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;
    let path = format!("/logs/raw?device={DEVICE_ID}");
    let gzip = get_with(
        &relay,
        &path,
        &[
            ("authorization", &admin_auth()),
            ("accept-encoding", "gzip"),
        ],
    )
    .await;
    assert_eq!(gzip.status, StatusCode::OK);
    assert_eq!(header(&gzip, "content-encoding"), None);
    assert_eq!(header(&gzip, "vary"), Some("accept-encoding"));
    assert!(gzip.text().contains("Opened the stream"));

    let deflate = get_with(
        &relay,
        &path,
        &[
            ("authorization", &admin_auth()),
            ("accept-encoding", "deflate"),
        ],
    )
    .await;
    assert_eq!(header(&deflate, "content-encoding"), Some("deflate"));
    assert_eq!(header(&deflate, "content-length"), None);
}
