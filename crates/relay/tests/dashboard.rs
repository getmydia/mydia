//! The dashboard foundation: the GitHub sign-in, the CSRF guard, the `:browser` pipeline, the layout, `Plug.Static`'s CSS, the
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

use crate::support;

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
use support::{MEMBER_COOKIE, SIGN_IN_URL, TestRelay, TestResponse};
use tower::ServiceExt as _;

const DEVICE_ID: &str = "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f";
/// 2026-09-22 14:03:12.345 UTC.
const T: i64 = 1_790_085_792_345;

fn header<'a>(resp: &'a TestResponse, name: &str) -> Option<&'a str> {
    resp.headers.get(name).map(|v| v.to_str().unwrap())
}

async fn get_with(relay: &TestRelay, path: &str, headers: &[(&str, &str)]) -> TestResponse {
    let mut req = Request::get(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    relay.request(req.body(Body::empty()).unwrap()).await
}

// ---- the sign-in ----

const DASHBOARDS: [&str; 10] = [
    "/",
    "/feedback",
    "/installs",
    "/logs",
    "/logs/devices/abc",
    "/logs/raw?device=x",
    "/errors",
    "/errors/1",
    "/errors/1/2",
    // The router takes these for `/installs` too.
    "//installs",
];

/// Where the sign-in returns to, out of the redirect's `rd`.
fn returns_to(resp: &TestResponse) -> String {
    assert_eq!(resp.status, StatusCode::SEE_OTHER);
    let url = url::Url::parse(header(resp, "location").unwrap()).unwrap();
    assert!(url.as_str().starts_with(&format!("{SIGN_IN_URL}?")));
    let rd: Vec<String> = url
        .query_pairs()
        .filter(|(k, _)| k == "rd")
        .map(|(_, v)| v.into_owned())
        .collect();
    assert_eq!(rd.len(), 1);
    rd[0].clone()
}

#[tokio::test]
async fn every_dashboard_is_a_401_without_a_session() {
    let relay = TestRelay::with_env(&[("PHX_HOST", "relay.example.test")]).await;
    for path in DASHBOARDS {
        for headers in [
            &[][..],
            &[("cookie", "_oauth2_proxy=stranger")],
            // The old credentials, and what a proxy in front would have set.
            &[("authorization", "Basic YWRtaW46YWRtaW4=")],
            &[("x-auth-request-user", "member")],
        ] {
            let resp = get_with(&relay, path, headers).await;
            assert_eq!(resp.status, StatusCode::UNAUTHORIZED, "{path} {headers:?}");
            assert!(
                resp.text()
                    .starts_with("Sign in with GitHub: https://auth.example.test/oauth2/start?rd="),
                "{path}"
            );
            assert_eq!(
                header(&resp, "content-type"),
                Some("text/plain; charset=utf-8")
            );
            assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
            assert_eq!(header(&resp, "www-authenticate"), None);
        }
    }
}

#[tokio::test]
async fn a_browser_without_a_session_is_sent_to_sign_in_and_back_to_the_page() {
    let relay = TestRelay::with_env(&[("PHX_HOST", "relay.example.test")]).await;
    let accept = (
        "accept",
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
    );
    for path in [
        "/",
        "/installs",
        "/feedback?state=all&type=bug",
        "/logs/raw?code=LOG-1",
    ] {
        // By whatever name the relay was reached: the session's cookie only
        // reaches the public one.
        let resp = get_with(&relay, path, &[accept, ("host", "other.example.test")]).await;
        assert_eq!(
            returns_to(&resp),
            format!("https://relay.example.test{path}")
        );
        assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
        assert!(resp.text().is_empty());
    }
}

#[tokio::test]
async fn a_form_sent_after_the_session_ended_comes_back_to_its_dashboard() {
    let relay = TestRelay::with_env(&[("PHX_HOST", "relay.example.test")]).await;
    for (path, back) in [
        ("/feedback/1/read", "https://relay.example.test/feedback"),
        ("/errors/1/resolve", "https://relay.example.test/errors"),
    ] {
        let resp = relay
            .request(
                Request::post(path)
                    .header("accept", "text/html")
                    .header("sec-fetch-site", "same-origin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(returns_to(&resp), back);
    }
}

#[tokio::test]
async fn without_phx_host_the_sign_in_returns_to_the_request_s_host() {
    let relay = TestRelay::new().await;
    let resp = get_with(
        &relay,
        "/installs",
        &[("accept", "text/html"), ("host", "localhost:4001")],
    )
    .await;
    assert_eq!(returns_to(&resp), "http://localhost:4001/installs");
}

#[tokio::test]
async fn a_session_split_over_several_cookie_headers_is_passed_on_whole() {
    let relay = TestRelay::new().await;
    let resp = get_with(
        &relay,
        "/installs",
        &[
            ("cookie", "a=1"),
            ("cookie", MEMBER_COOKIE),
            ("cookie", "b=2"),
        ],
    )
    .await;
    assert_eq!(resp.status, StatusCode::OK);
    let asked = relay.upstream.requests();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].path_and_query, "/oauth2/auth");
    assert_eq!(
        asked[0].headers.get("cookie").unwrap(),
        "a=1; _oauth2_proxy=member; b=2"
    );
}

#[tokio::test]
async fn only_the_proxy_s_202_lets_a_request_in() {
    let relay = TestRelay::new().await;
    for (answer, expected) in [
        (200, StatusCode::SERVICE_UNAVAILABLE),
        (404, StatusCode::SERVICE_UNAVAILABLE),
        (500, StatusCode::SERVICE_UNAVAILABLE),
        (403, StatusCode::FORBIDDEN),
        (202, StatusCode::OK),
    ] {
        relay.upstream.on("GET", "/oauth2/auth", answer, "");
        let resp = relay.dashboard_get("/installs").await;
        assert_eq!(resp.status, expected, "{answer}");
    }

    // Nothing listens there.
    let relay =
        TestRelay::with_env(&[("DASHBOARD_AUTH_URL", "http://127.0.0.1:1/oauth2/auth")]).await;
    let resp = relay.dashboard_get("/installs").await;
    assert_eq!(resp.status, StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn without_a_sign_in_configured_the_dashboards_are_off_and_the_relay_is_not() {
    let relay =
        TestRelay::with_env(&[("DASHBOARD_AUTH_URL", ""), ("DASHBOARD_SIGN_IN_URL", "")]).await;
    let resp = relay.dashboard_get("/installs").await;
    assert_eq!(resp.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp.text(), "Dashboard sign-in is not configured\n");
    assert_eq!(relay.get("/health").await.status, StatusCode::OK);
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
    assert!(html.contains("<title>Feedback · Mydia Relay</title>"));
}

#[tokio::test]
async fn every_page_has_the_same_navigation_with_its_own_section_marked() {
    let relay = TestRelay::new().await;
    ingest(
        &relay,
        &batch(meta(|_| {}), &[record_map(json!({"t": now_ms()}))]),
    )
    .await;
    submit(&relay, "bug", "Unread", at(1)).await;
    crash(&relay, "boom").await;
    let device = format!("/logs/devices/{DEVICE_ID}");
    for (path, section) in [
        ("/", "/"),
        ("/installs", "/installs"),
        ("/feedback", "/feedback"),
        ("/errors", "/errors"),
        ("/errors/1", "/errors"),
        ("/logs", "/logs"),
        (device.as_str(), "/logs"),
    ] {
        let resp = relay.dashboard_get(path).await;
        assert_eq!(resp.status, StatusCode::OK, "{path}");
        let page = html(&resp);
        for nav in ["#sidebar", "#dock"] {
            for href in ["/", "/installs", "/feedback", "/errors", "/logs"] {
                assert!(has(&page, &format!("{nav} a[href='{href}']")), "{path}");
            }
            let current: Vec<&str> = page
                .select(&scraper::Selector::parse(&format!("{nav} [aria-current]")).unwrap())
                .map(|e| e.value().attr("href").unwrap())
                .collect();
            assert_eq!(current, [section], "{path} {nav}");
        }
        // What waits there: unread feedback and unresolved errors.
        assert_eq!(text_of(&page, "#sidebar .nav-count"), "1 1", "{path}");
        // One stylesheet, by its content's hash.
        let css = attr_of(&page, "link[rel=stylesheet]", "href").unwrap();
        assert!(css.starts_with("/assets/css/app.css?vsn="), "{css}");
        assert!(!has(&page, "style"), "{path}");
        assert_eq!(relay.get(&css).await.status, StatusCode::OK);
    }
}

// ---- the overview ----

async fn crash(relay: &TestRelay, reason: &str) {
    use mydia_relay::crashes::{CrashReport, report};
    let input = CrashReport {
        kind: "RuntimeError".to_owned(),
        reason: reason.to_owned(),
        frames: Vec::new(),
        context: "{}".to_owned(),
        breadcrumbs: Vec::new(),
    };
    report(&relay.state.db, &input, Utc::now()).await.unwrap();
}

async fn check_in(relay: &TestRelay, install: char, weeks_ago: i64) {
    mydia_relay::update_check::record(
        &relay.state.db,
        &json!({
            "install_id": install.to_string().repeat(64),
            "version": "1.0.2",
            "arch": "x86_64",
            "db": "sqlite",
        }),
        Utc::now() - chrono::Duration::weeks(weeks_ago),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_overview_is_empty_before_anything_was_sent() {
    let relay = TestRelay::new().await;
    let resp = relay.dashboard_get("/").await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);
    for area in ["installs", "feedback", "errors", "reports"] {
        assert!(has(&page, &format!("#overview-{area}-empty")), "{area}");
    }
    for stat in ["installs", "feedback", "errors", "logs"] {
        assert_eq!(
            text_of(&page, &format!("#stat-{stat} .stat-number")),
            "0",
            "{stat}"
        );
    }
}

#[tokio::test]
async fn the_overview_shows_each_area_s_number_and_latest_entries() {
    let relay = TestRelay::new().await;
    for (install, weeks_ago) in [('a', 2), ('a', 1), ('b', 1), ('c', 1), ('a', 0)] {
        check_in(&relay, install, weeks_ago).await;
    }
    let unread = submit(&relay, "bug", "Unread one", at(1)).await;
    let read = submit(&relay, "idea", "Read one", at(2)).await;
    mydia_relay::feedback::set_state(
        &relay.state.db,
        at(3),
        &read.id,
        mydia_relay::feedback::State::Read,
    )
    .await
    .unwrap();
    crash(&relay, "boom").await;
    let records = [record_map(json!({"t": now_ms()}))];
    ingest(&relay, &batch(meta(|_| {}), &records)).await;
    let report = batch(meta(|m| m.kind = "report".to_owned()), &records);
    let Ingested::Report(code) = ingest(&relay, &report).await else {
        panic!("a report");
    };

    let page = html(&relay.dashboard_get("/").await);
    // The last full week, not the one in progress.
    assert_eq!(text_of(&page, "#stat-installs .stat-number"), "3");
    assert!(text_of(&page, "#stat-installs").contains("+2 on the one before"));
    assert_eq!(text_of(&page, "#stat-feedback .stat-number"), "1");
    assert_eq!(text_of(&page, "#stat-errors .stat-number"), "1");
    assert_eq!(text_of(&page, "#stat-logs .stat-number"), "1");
    assert_eq!(
        page.select(&scraper::Selector::parse(".chart-column").unwrap())
            .count(),
        12
    );
    assert_eq!(
        attr_of(&page, "#overview-feedback .row-title", "href"),
        Some(format!("/feedback#feedback-{}", unread.id))
    );
    assert!(!text_of(&page, "#overview-feedback").contains("Read one"));
    assert_eq!(
        attr_of(&page, "#overview-errors .row-title", "href").as_deref(),
        Some("/errors/1")
    );
    assert!(has(&page, &format!("#log-report-{code}")));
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
        assert_ne!(resp.status, StatusCode::NOT_ACCEPTABLE, "{accept}");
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
                .header("cookie", MEMBER_COOKIE)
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
async fn the_logo_and_the_fonts_the_css_names_are_served() {
    let relay = TestRelay::new().await;
    let logo = relay.get(assets::LOGO_PATH).await;
    assert_eq!(logo.status, StatusCode::OK);
    assert_eq!(header(&logo, "content-type"), Some("image/svg+xml"));
    let css = std::str::from_utf8(assets::APP_CSS).unwrap();
    let fonts: Vec<&str> = css
        .split("url(")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .map(|url| url.trim_matches('"'))
        .filter(|url| url.starts_with('/'))
        .collect();
    assert_eq!(fonts.len(), 2, "{fonts:?}");
    for font in fonts {
        let resp = relay.get(font).await;
        assert_eq!(resp.status, StatusCode::OK, "{font}");
        assert_eq!(header(&resp, "content-type"), Some("font/woff2"));
    }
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
                .header("cookie", MEMBER_COOKIE)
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
        &[("cookie", MEMBER_COOKIE), ("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(gzip.status, StatusCode::OK);
    assert_eq!(header(&gzip, "content-encoding"), None);
    assert_eq!(header(&gzip, "vary"), Some("accept-encoding"));
    assert!(gzip.text().contains("Opened the stream"));

    let deflate = get_with(
        &relay,
        &path,
        &[("cookie", MEMBER_COOKIE), ("accept-encoding", "deflate")],
    )
    .await;
    assert_eq!(header(&deflate, "content-encoding"), Some("deflate"));
    assert_eq!(header(&deflate, "content-length"), None);
}

// ---- feedback_live_test.exs, installs_live_test.exs, logs_live_test.exs ----
//
// The LiveView events are HTTP here: a filter is a query parameter, and
// mark read, archive and save the GitHub reference are POSTs answered with
// a 303 back to `/feedback`.

fn html(resp: &TestResponse) -> scraper::Html {
    scraper::Html::parse_document(&resp.text())
}

fn has(page: &scraper::Html, selector: &str) -> bool {
    page.select(&scraper::Selector::parse(selector).unwrap())
        .next()
        .is_some()
}

fn text_of(page: &scraper::Html, selector: &str) -> String {
    page.select(&scraper::Selector::parse(selector).unwrap())
        .map(|e| e.text().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

fn attr_of(page: &scraper::Html, selector: &str, attr: &str) -> Option<String> {
    page.select(&scraper::Selector::parse(selector).unwrap())
        .next()
        .and_then(|e| e.value().attr(attr).map(str::to_owned))
}

/// A browser form POST from the dashboard's own page.
async fn post_form(relay: &TestRelay, path: &str, fields: &[(&str, &str)]) -> TestResponse {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    relay
        .request(
            Request::post(path)
                .header("cookie", MEMBER_COOKIE)
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn location(resp: &TestResponse) -> &str {
    assert_eq!(resp.status, StatusCode::SEE_OTHER);
    header(resp, "location").unwrap()
}

async fn submit(
    relay: &TestRelay,
    kind: &str,
    message: &str,
    at: chrono::DateTime<Utc>,
) -> mydia_relay::feedback::Submission {
    mydia_relay::feedback::create_submission(
        &relay.state.db,
        at,
        &mydia_relay::feedback::NewSubmission {
            r#type: kind.to_owned(),
            message: message.to_owned(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn submission_state(relay: &TestRelay, id: &str) -> String {
    mydia_relay::feedback::get_submission(&relay.state.db, id)
        .await
        .unwrap()
        .unwrap()
        .state
}

fn at(day: u32) -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, day, 0, 0, 0).unwrap()
}

#[tokio::test]
async fn feedback_live_test__lists_unread_rows_by_default_newest_first() {
    let relay = TestRelay::new().await;
    let unread_old = submit(&relay, "bug", "Unread old", at(1)).await;
    let read = submit(&relay, "idea", "Already handled", at(2)).await;
    let archived = submit(&relay, "question", "Stored away", at(3)).await;
    let unread_new = submit(&relay, "bug", "Unread new", at(4)).await;
    let db = &relay.state.db;
    mydia_relay::feedback::set_state(db, at(5), &read.id, mydia_relay::feedback::State::Read)
        .await
        .unwrap();
    mydia_relay::feedback::set_state(
        db,
        at(5),
        &archived.id,
        mydia_relay::feedback::State::Archived,
    )
    .await
    .unwrap();

    let resp = relay.dashboard_get("/feedback").await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);
    assert!(has(&page, "#feedback-dashboard"));
    assert!(has(&page, &format!("#feedback-{}", unread_new.id)));
    assert!(has(&page, &format!("#feedback-{}", unread_old.id)));
    assert!(!has(&page, &format!("#feedback-{}", read.id)));
    assert!(!has(&page, &format!("#feedback-{}", archived.id)));
    let body = resp.text();
    assert!(
        body.find(&format!("feedback-{}", unread_new.id)).unwrap()
            < body.find(&format!("feedback-{}", unread_old.id)).unwrap()
    );
    // The tabs count every submission, whatever the state shown.
    assert_eq!(text_of(&page, "#feedback-state-all .tab-count").trim(), "4");
    assert_eq!(
        text_of(&page, "#feedback-state-unread .tab-count").trim(),
        "2"
    );
    assert_eq!(
        text_of(&page, "#feedback-state-read .tab-count").trim(),
        "1"
    );
    assert_eq!(
        text_of(&page, "#feedback-state-archived .tab-count").trim(),
        "1"
    );
    assert!(has(&page, "#feedback-state-unread[aria-current]"));
    assert!(has(&page, "#feedback-type-all[aria-current]"));
}

#[tokio::test]
async fn feedback_live_test__switching_state_filter_to_all_surfaces_all_rows() {
    let relay = TestRelay::new().await;
    let unread = submit(&relay, "bug", "Unread", at(1)).await;
    let read = submit(&relay, "idea", "Read", at(2)).await;
    let archived = submit(&relay, "question", "Archived", at(3)).await;
    let db = &relay.state.db;
    mydia_relay::feedback::set_state(db, at(5), &read.id, mydia_relay::feedback::State::Read)
        .await
        .unwrap();
    mydia_relay::feedback::set_state(
        db,
        at(5),
        &archived.id,
        mydia_relay::feedback::State::Archived,
    )
    .await
    .unwrap();

    let resp = relay.dashboard_get("/feedback?state=all&type=all").await;
    let page = html(&resp);
    for id in [&unread.id, &read.id, &archived.id] {
        assert!(has(&page, &format!("#feedback-{id}")));
    }
    assert!(has(&page, "#feedback-state-all[aria-current]"));
    // A tab keeps the other filter.
    assert_eq!(
        attr_of(&page, "#feedback-type-idea", "href").as_deref(),
        Some("/feedback?state=all&type=idea")
    );

    let by_type = relay.dashboard_get("/feedback?state=all&type=idea").await;
    let page = html(&by_type);
    assert!(has(&page, &format!("#feedback-{}", read.id)));
    assert!(!has(&page, &format!("#feedback-{}", unread.id)));
    assert!(has(&page, "#feedback-type-idea[aria-current]"));
    assert_eq!(
        attr_of(&page, "#feedback-state-unread", "href").as_deref(),
        Some("/feedback?state=unread&type=idea")
    );
    // The counts are of all types, so one type's page leaves them out.
    assert!(!has(&page, "#feedback-filters .tab-count"));
}

#[tokio::test]
async fn feedback_live_test__invalid_filter_values_fall_back_to_safe_defaults() {
    let relay = TestRelay::new().await;
    let unread = submit(&relay, "bug", "Unread", at(1)).await;
    let read = submit(&relay, "idea", "Read", at(2)).await;
    mydia_relay::feedback::set_state(
        &relay.state.db,
        at(5),
        &read.id,
        mydia_relay::feedback::State::Read,
    )
    .await
    .unwrap();

    let resp = relay
        .dashboard_get("/feedback?state=bogus&type=bogus")
        .await;
    let page = html(&resp);
    assert!(has(&page, "#feedback-state-all[aria-current]"));
    assert!(has(&page, "#feedback-type-all[aria-current]"));
    assert!(has(&page, &format!("#feedback-{}", unread.id)));
    assert!(has(&page, &format!("#feedback-{}", read.id)));
}

#[tokio::test]
async fn feedback_live_test__mark_read_transitions_an_unread_row() {
    let relay = TestRelay::new().await;
    let submission = submit(&relay, "bug", "Unread", at(1)).await;

    let page = html(&relay.dashboard_get("/feedback").await);
    let selector = format!("#mark-read-{}", submission.id);
    assert!(has(&page, &selector));
    // The button's form carries the filters in force.
    assert_eq!(
        attr_of(
            &page,
            &format!("form[action='/feedback/{}/read']", submission.id),
            "method"
        )
        .as_deref(),
        Some("post")
    );

    let resp = post_form(
        &relay,
        &format!("/feedback/{}/read", submission.id),
        &[("state", "unread"), ("type", "all")],
    )
    .await;
    assert_eq!(location(&resp), "/feedback?state=unread&type=all");
    assert_eq!(submission_state(&relay, &submission.id).await, "read");
    let page = html(&relay.dashboard_get("/feedback?state=unread&type=all").await);
    assert!(!has(&page, &selector));
    assert!(!has(&page, &format!("#feedback-{}", submission.id)));
}

#[tokio::test]
async fn feedback_live_test__archive_transitions_a_read_row() {
    let relay = TestRelay::new().await;
    let submission = submit(&relay, "bug", "Read", at(1)).await;
    mydia_relay::feedback::set_state(
        &relay.state.db,
        at(2),
        &submission.id,
        mydia_relay::feedback::State::Read,
    )
    .await
    .unwrap();

    let page = html(&relay.dashboard_get("/feedback?state=all&type=all").await);
    let selector = format!("#archive-{}", submission.id);
    assert!(has(&page, &selector));

    let resp = post_form(
        &relay,
        &format!("/feedback/{}/archive", submission.id),
        &[("state", "all"), ("type", "all")],
    )
    .await;
    // The filters in force are kept.
    assert_eq!(location(&resp), "/feedback?state=all&type=all");
    assert_eq!(submission_state(&relay, &submission.id).await, "archived");
    let page = html(&relay.dashboard_get(location(&resp)).await);
    assert!(!has(&page, &selector));
    assert!(has(&page, &format!("#feedback-{}", submission.id)));
}

#[tokio::test]
async fn feedback_live_test__saving_github_ref_persists_the_tag() {
    let relay = TestRelay::new().await;
    let submission = submit(&relay, "bug", "Unread", at(1)).await;

    let resp = post_form(
        &relay,
        &format!("/feedback/{}/github-ref", submission.id),
        &[
            ("state", "unread"),
            ("type", "bug"),
            ("github_ref", "gh#123"),
        ],
    )
    .await;
    assert_eq!(location(&resp), "/feedback?state=unread&type=bug");
    let stored = mydia_relay::feedback::get_submission(&relay.state.db, &submission.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.github_ref.as_deref(), Some("gh#123"));

    let resp = relay.dashboard_get(location(&resp)).await;
    assert!(resp.text().contains("Filed as gh#123"));
    let page = html(&resp);
    assert_eq!(
        attr_of(
            &page,
            &format!("#github-ref-input-{}", submission.id),
            "value"
        )
        .as_deref(),
        Some("gh#123")
    );

    // A blank value clears the tag.
    post_form(
        &relay,
        &format!("/feedback/{}/github-ref", submission.id),
        &[("github_ref", "")],
    )
    .await;
    let stored = mydia_relay::feedback::get_submission(&relay.state.db, &submission.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.github_ref, None);
}

#[tokio::test]
async fn feedback_live_test__saving_github_ref_for_a_missing_row_shows_an_error() {
    let relay = TestRelay::new().await;
    let resp = post_form(
        &relay,
        &format!("/feedback/{}/github-ref", uuid::Uuid::new_v4()),
        &[("state", "unread"), ("type", "all"), ("github_ref", "gh#1")],
    )
    .await;
    let target = location(&resp).to_owned();
    assert!(target.starts_with("/feedback?state=unread&type=all"));
    let page = html(&relay.dashboard_get(&target).await);
    assert_eq!(
        text_of(&page, "#dashboard-flash-error").trim(),
        "Feedback no longer exists."
    );
    // The notice is a fixed set; nothing else is ever shown as a flash.
    let page = html(&relay.dashboard_get("/feedback?notice=%3Cb%3Ex").await);
    assert!(!has(&page, "#dashboard-flash-error"));
}

#[tokio::test]
async fn feedback_live_test__saving_github_ref_with_an_invalid_id_shows_an_error() {
    let relay = TestRelay::new().await;
    let resp = post_form(
        &relay,
        "/feedback/not-a-uuid/github-ref",
        &[("github_ref", "gh#1")],
    )
    .await;
    let page = html(&relay.dashboard_get(location(&resp)).await);
    assert_eq!(
        text_of(&page, "#dashboard-flash-error").trim(),
        "Feedback no longer exists."
    );
    // The same for the other two actions.
    for action in ["read", "archive"] {
        let resp = post_form(&relay, &format!("/feedback/nope/{action}"), &[]).await;
        assert!(location(&resp).contains("notice=missing"));
    }
}

#[tokio::test]
async fn feedback_actions_are_behind_the_csrf_guard_and_the_dashboard_auth() {
    let relay = TestRelay::new().await;
    let submission = submit(&relay, "bug", "Unread", at(1)).await;
    let path = format!("/feedback/{}/read", submission.id);

    let cross_site = relay
        .request(
            Request::post(&path)
                .header("cookie", MEMBER_COOKIE)
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);

    let anonymous = relay
        .request(
            Request::post(&path)
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(submission_state(&relay, &submission.id).await, "unread");
}

#[tokio::test]
async fn a_long_message_is_cut_and_expands_in_a_details() {
    let relay = TestRelay::new().await;
    let long = format!("{}END", "x".repeat(300));
    let short = "short one";
    let long_row = submit(&relay, "idea", &long, at(2)).await;
    let short_row = submit(&relay, "idea", short, at(1)).await;

    let page = html(&relay.dashboard_get("/feedback").await);
    let preview = text_of(&page, &format!("#feedback-message-{}", long_row.id));
    assert_eq!(preview.trim(), format!("{}...", "x".repeat(220)));
    assert!(has(
        &page,
        &format!("details#toggle-expand-{} summary", long_row.id)
    ));
    assert_eq!(
        text_of(&page, &format!("#feedback-message-full-{}", long_row.id)).trim(),
        long
    );
    assert_eq!(
        text_of(&page, &format!("#feedback-message-{}", short_row.id)).trim(),
        short
    );
    assert!(!has(&page, &format!("#toggle-expand-{}", short_row.id)));
    // Anonymous and unknown values, as the template's `||` defaults.
    assert!(text_of(&page, &format!("#feedback-{}", short_row.id)).contains("anonymous"));
    assert!(text_of(&page, &format!("#feedback-{}", short_row.id)).contains("None provided"));
}

#[tokio::test]
async fn an_empty_inbox_says_so() {
    let relay = TestRelay::new().await;
    let page = html(&relay.dashboard_get("/feedback?state=read&type=bug").await);
    assert!(has(&page, "#feedback-empty-state"));
    assert!(
        text_of(&page, "#feedback-empty-state").contains("There is no read feedback of type bug.")
    );
}

#[tokio::test]
async fn installs_live_test__requires_the_dashboard_credentials() {
    let relay = TestRelay::new().await;
    assert_eq!(
        relay.get("/installs").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn installs_live_test__shows_an_empty_state_before_any_install_has_checked() {
    let relay = TestRelay::new().await;
    let page = html(&relay.dashboard_get("/installs").await);
    assert!(has(&page, "#installs-empty"));
    assert!(!has(&page, "#installs-weeks"));
}

#[tokio::test]
async fn installs_live_test__lists_weekly_counts_and_the_latest_week_s_breakdowns() {
    let relay = TestRelay::new().await;
    mydia_relay::update_check::record(
        &relay.state.db,
        &json!({
            "install_id": "c".repeat(64),
            "version": "0.16.0",
            "arch": "aarch64",
            "db": "postgres",
        }),
        Utc::now(),
    )
    .await
    .unwrap();

    let week = mydia_relay::update_check::week_of(Utc::now().date_naive());
    let resp = relay.dashboard_get("/installs").await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);
    let row = text_of(
        &page,
        &format!("#installs-week-{}", week.format("%Y-%m-%d")),
    );
    assert!(row.contains('1'));
    assert!(row.contains("in progress"));
    assert!(text_of(&page, "#installs-by-version").contains("0.16.0"));
    assert!(text_of(&page, "#installs-by-architecture").contains("aarch64"));
    assert!(text_of(&page, "#installs-by-database").contains("postgres"));
    assert!(
        text_of(&page, "#installs-by-version")
            .contains(&format!("week of {}", week.format("%Y-%m-%d")))
    );
}

#[tokio::test]
async fn logs_live_test__requires_the_dashboard_credentials() {
    let relay = TestRelay::new().await;
    assert_eq!(relay.get("/logs").await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        relay
            .get(&format!("/logs/devices/{DEVICE_ID}"))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn logs_live_test__shows_an_empty_state_before_any_device_has_sent_logs() {
    let relay = TestRelay::new().await;
    let page = html(&relay.dashboard_get("/logs").await);
    assert!(has(&page, "#logs-dashboard"));
    assert!(has(&page, "#logs-devices-empty"));
    assert!(has(&page, "#logs-reports-empty"));
}

#[tokio::test]
async fn logs_live_test__lists_devices_marks_one_that_streamed_recently_and_lists_reports() {
    let relay = TestRelay::new().await;
    let report_only_id = "0b7d3c2e-1a4f-4e6b-9c8d-2f3e4a5b6c7d";
    let records = [record_map(json!({"t": now_ms()}))];

    assert_eq!(
        ingest(&relay, &batch(meta(|_| {}), &records)).await,
        Ingested::Stream
    );
    let Ingested::Report(code) = ingest(
        &relay,
        &batch(
            meta(|m| {
                m.kind = "report".to_owned();
                m.note = Some("Audio drifts".to_owned());
            }),
            &records,
        ),
    )
    .await
    else {
        panic!("a report");
    };
    let Ingested::Report(_) = ingest(
        &relay,
        &batch(
            meta(|m| {
                m.device_id = report_only_id.to_owned();
                m.device_name = Some("Living Room TV".to_owned());
                m.kind = "report".to_owned();
            }),
            &records,
        ),
    )
    .await
    else {
        panic!("a report");
    };

    let resp = relay.dashboard_get("/logs").await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);
    assert!(has(&page, &format!("#log-device-{DEVICE_ID}")));
    assert!(has(
        &page,
        &format!("#log-device-{DEVICE_ID} .status-success")
    ));
    assert!(has(&page, &format!("#log-device-{report_only_id}")));
    assert!(!has(
        &page,
        &format!("#log-device-{report_only_id} .status-success")
    ));
    assert!(has(&page, &format!("#log-report-{code}")));
    assert!(has(
        &page,
        &format!("#log-report-{code} a[href='/logs/raw?code={code}']")
    ));
    assert!(text_of(&page, &format!("#log-report-{code}")).contains("Audio drifts"));
    // A report's device shows by name, and each device links to its page.
    assert!(text_of(&page, "#logs-reports").contains("Living Room TV"));
    assert!(has(
        &page,
        &format!("#log-device-{DEVICE_ID} a[href='/logs/devices/{DEVICE_ID}']")
    ));
}

#[tokio::test]
async fn logs_live_test__the_device_page_lists_sessions_newest_first() {
    let relay = TestRelay::new().await;
    let records = [
        record_map(json!({"t": 1_000, "sid": "s1"})),
        record_map(json!({"t": 2_000, "sid": "s1"})),
        record_map(json!({"t": 5_000, "sid": "s2"})),
    ];
    assert_eq!(
        ingest(&relay, &batch(meta(|_| {}), &records)).await,
        Ingested::Stream
    );

    let resp = relay
        .dashboard_get(&format!("/logs/devices/{DEVICE_ID}"))
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);
    assert!(has(&page, "#log-device-page"));
    assert!(has(&page, "#log-session-s1"));
    assert!(has(&page, "#log-session-s2"));
    let body = resp.text();
    assert!(body.find("log-session-s2").unwrap() < body.find("log-session-s1").unwrap());
    // s1's two lines, and the raw link `session_url/2` builds.
    let s1 = text_of(&page, "#log-session-s1");
    assert!(s1.contains("1970-01-01 00:00:01 UTC"));
    assert!(s1.contains("1970-01-01 00:00:02 UTC"));
    assert!(s1.trim_end().ends_with('2'));
    assert_eq!(
        attr_of(&page, "#log-session-s1 a", "href").unwrap(),
        format!(
            "/logs/raw?device={DEVICE_ID}&session=s1&since=1970-01-01T00%3A00%3A01.000Z&until=1970-01-01T00%3A00%3A02.000Z"
        )
    );
    assert_eq!(
        attr_of(&page, "a.btn-primary", "href").unwrap(),
        format!("/logs/raw?device={DEVICE_ID}&since=1h")
    );
    assert_eq!(text_of(&page, "title").trim(), "Work MacBook · Mydia Relay");
}

#[tokio::test]
async fn logs_live_test__an_unknown_device_goes_back_to_the_list() {
    let relay = TestRelay::new().await;
    let resp = relay.dashboard_get("/logs/devices/no-such-device").await;
    assert_eq!(resp.status, StatusCode::FOUND);
    assert_eq!(header(&resp, "location"), Some("/logs?notice=no_device"));
    let page = html(&relay.dashboard_get("/logs?notice=no_device").await);
    assert_eq!(
        text_of(&page, "#dashboard-flash-error").trim(),
        "No logs from that device."
    );
}
