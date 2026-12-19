//! `/errors`: `ErrorTracker` 0.9.0's dashboard (`Live.Dashboard`, `Live.Show`),
//! with its `LiveView` events as HTTP (list filters and pages as query
//! parameters, resolve, unresolve, mute and unmute as POSTs answered 303).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone as _, Utc};
use mydia_relay::crashes::{self, CrashReport, Frame};
use scraper::{Html, Selector};
use support::{TestRelay, TestResponse, admin_auth};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elixir.db");

fn at(minutes: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 22, 14, 0, 0).unwrap() + Duration::minutes(minutes)
}

fn html(resp: &TestResponse) -> Html {
    Html::parse_document(&resp.text())
}

fn select<'a>(page: &'a Html, selector: &str) -> Vec<scraper::ElementRef<'a>> {
    page.select(&Selector::parse(selector).unwrap()).collect()
}

fn texts(page: &Html, selector: &str) -> Vec<String> {
    select(page, selector)
        .iter()
        .map(|e| {
            e.text()
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

fn attr(page: &Html, selector: &str, name: &str) -> Option<String> {
    select(page, selector)
        .first()
        .and_then(|e| e.value().attr(name).map(str::to_owned))
}

fn has(page: &Html, selector: &str) -> bool {
    !select(page, selector).is_empty()
}

/// The error ids on a list page, in order.
fn listed(page: &Html) -> Vec<String> {
    select(page, "tbody tr[id^='error-']")
        .iter()
        .map(|e| {
            e.value()
                .attr("id")
                .unwrap()
                .trim_start_matches("error-")
                .to_owned()
        })
        .collect()
}

async fn get(relay: &TestRelay, path: &str) -> TestResponse {
    relay.dashboard_get(path).await
}

async fn post_form(relay: &TestRelay, path: &str, fields: &[(&str, &str)]) -> TestResponse {
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish();
    relay
        .request(
            Request::post(path)
                .header("authorization", admin_auth())
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn location(resp: &TestResponse) -> String {
    assert_eq!(resp.status, StatusCode::SEE_OTHER);
    resp.headers
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// Stores a crash report; each `function` is a distinct error.
async fn seed(
    relay: &TestRelay,
    kind: &str,
    reason: &str,
    function: &str,
    line: u32,
    time: DateTime<Utc>,
) -> crashes::Occurrence {
    let report = CrashReport {
        kind: kind.to_owned(),
        reason: reason.to_owned(),
        frames: vec![Frame {
            function: function.to_owned(),
            arity: "1".to_owned(),
            file: "lib/app.ex".to_owned(),
            line: Some(line.to_string()),
        }],
        context: r#"{"version":"1.2.3","metadata":{"attempt":3},"source":"player"}"#.to_owned(),
        breadcrumbs: vec!["first step".to_owned(), "second step".to_owned()],
    };
    crashes::report(&relay.state.db, &report, time)
        .await
        .unwrap()
}

async fn error_row(relay: &TestRelay, id: i64) -> crashes::Error {
    crashes::get(&relay.state.db, id).await.unwrap()
}

// ---- the list ----

#[tokio::test]
async fn the_list_shows_every_error_newest_first_in_error_trackers_own_layout() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "older", "a/1", 1, at(0)).await;
    seed(&relay, "ArgumentError", "newer", "b/1", 2, at(5)).await;
    let resp = get(&relay, "/errors").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.headers.get("content-type").unwrap(),
        "text/html; charset=utf-8"
    );
    let page = html(&resp);
    assert_eq!(listed(&page), ["2", "1"]);
    assert_eq!(texts(&page, "title"), ["🐛 ErrorTracker"]);
    assert!(has(&page, "body.bg-gray-800.text-white"));
    // ErrorTracker's stylesheet is inlined; the relay's is not linked.
    assert!(has(&page, "head style"));
    assert!(!has(&page, "link[rel=stylesheet]"));
    assert!(resp.text().contains(".bg-gray-800"));
    assert!(texts(&page, "#navbar").join(" ").contains("ErrorTracker"));
    let first = texts(&page, "#error-2 td")[0].clone();
    assert!(first.contains("(ArgumentError) newer"), "{first}");
    assert!(
        first.contains("lib/app.ex:2") || first.contains(".b/1/1"),
        "{first}"
    );
    assert_eq!(
        texts(&page, "#error-2 td")[1],
        "Last: 2026-09-22 14:05:00 UTC Total: 1"
    );
    assert_eq!(
        attr(&page, "#error-2 a.absolute", "href").as_deref(),
        Some("/errors/2")
    );
}

#[tokio::test]
async fn an_empty_list_says_there_is_nothing_to_show() {
    let relay = TestRelay::new().await;
    let page = html(&get(&relay, "/errors").await);
    assert!(listed(&page).is_empty());
    assert!(
        texts(&page, "tbody")
            .join(" ")
            .contains("No errors to show 🎉")
    );
    assert!(!has(&page, "#prev-page") && !has(&page, "#next-page"));
}

#[tokio::test]
async fn the_status_filter_selects_resolved_or_unresolved_errors() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "one", "a/1", 1, at(0)).await;
    seed(&relay, "RuntimeError", "two", "b/1", 2, at(1)).await;
    crashes::resolve(&relay.state.db, 1, at(2)).await.unwrap();

    let page = html(&get(&relay, "/errors?status=unresolved").await);
    assert_eq!(listed(&page), ["2"]);
    assert_eq!(texts(&page, "#search option[selected]"), ["Unresolved"]);
    let page = html(&get(&relay, "/errors?status=resolved").await);
    assert_eq!(listed(&page), ["1"]);
    assert!(texts(&page, "#error-1 td")[2].contains("Resolved"));
    let page = html(&get(&relay, "/errors?status=").await);
    assert_eq!(listed(&page), ["2", "1"]);
    assert_eq!(
        get(&relay, "/errors?status=bogus").await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_search_filters_on_reason_source_line_and_source_function() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "disk full", "save/2", 10, at(0)).await;
    seed(&relay, "RuntimeError", "Network down", "fetch/2", 20, at(1)).await;

    // LIKE, case-insensitive for ASCII.
    let page = html(&get(&relay, "/errors?reason=NETWORK").await);
    assert_eq!(listed(&page), ["2"]);
    assert_eq!(
        attr(&page, "input[name=reason]", "value").as_deref(),
        Some("NETWORK")
    );
    let page = html(&get(&relay, "/errors?source_function=save").await);
    assert_eq!(listed(&page), ["1"]);
    let page = html(&get(&relay, "/errors?source_line=:20").await);
    assert_eq!(listed(&page), ["2"]);
    let page = html(&get(&relay, "/errors?reason=disk&source_function=fetch").await);
    assert!(listed(&page).is_empty());
    // Blank fields are no filter, and the links keep the search.
    let page = html(&get(&relay, "/errors?reason=down&source_line=").await);
    assert_eq!(listed(&page), ["2"]);
    assert_eq!(
        attr(&page, "#error-2 a.absolute", "href").as_deref(),
        Some("/errors/2?reason=down")
    );
}

#[tokio::test]
async fn the_list_is_paginated_ten_errors_to_a_page() {
    let relay = TestRelay::new().await;
    for i in 0..12 {
        seed(
            &relay,
            "RuntimeError",
            &format!("boom {i}"),
            &format!("f{i}/1"),
            i,
            at(i64::from(i)),
        )
        .await;
    }
    let first = html(&get(&relay, "/errors").await);
    assert_eq!(listed(&first).len(), 10);
    assert_eq!(listed(&first)[0], "12");
    assert!(!has(&first, "#prev-page"));
    assert_eq!(
        attr(&first, "#next-page", "href").as_deref(),
        Some("/errors?page=2")
    );

    let second = html(&get(&relay, "/errors?page=2").await);
    assert_eq!(listed(&second), ["2", "1"]);
    assert!(!has(&second, "#next-page"));
    assert_eq!(
        attr(&second, "#prev-page", "href").as_deref(),
        Some("/errors")
    );

    // The search travels with the page links.
    let page = html(&get(&relay, "/errors?reason=boom&page=2").await);
    assert_eq!(listed(&page), ["2", "1"]);
    assert_eq!(
        attr(&page, "#prev-page", "href").as_deref(),
        Some("/errors?reason=boom")
    );
    let page = html(&get(&relay, "/errors?reason=boom").await);
    assert_eq!(
        attr(&page, "#next-page", "href").as_deref(),
        Some("/errors?reason=boom&page=2")
    );
}

// ---- one error ----

#[tokio::test]
async fn the_detail_page_shows_the_latest_occurrence() {
    let relay = TestRelay::new().await;
    seed(
        &relay,
        "Elixir.RuntimeError",
        "first\nreason",
        "go/1",
        7,
        at(0),
    )
    .await;
    seed(
        &relay,
        "Elixir.RuntimeError",
        "first\nreason",
        "go/1",
        7,
        at(10),
    )
    .await;
    let resp = get(&relay, "/errors/1").await;
    assert_eq!(resp.status, StatusCode::OK);
    let page = html(&resp);

    assert_eq!(
        texts(&page, "#header p"),
        ["Error #1 @ 2026-09-22 14:10:00 UTC"]
    );
    assert_eq!(texts(&page, "#header h1"), ["(RuntimeError) first reason"]);
    assert!(texts(&page, "pre").contains(&"first reason".to_owned()));
    // Source, stacktrace, breadcrumbs (newest first, numbered), context.
    assert!(
        texts(&page, "pre")
            .iter()
            .any(|t| t == ".go/1/1 lib/app.ex:7"),
        "{:?}",
        texts(&page, "pre")
    );
    assert_eq!(
        texts(&page, "#stacktrace tr td:first-child pre"),
        ["(metadata_relay)"]
    );
    assert_eq!(
        texts(&page, "#stacktrace tr td:last-child pre"),
        [".go/1/1 lib/app.ex:7"]
    );
    assert_eq!(texts(&page, "table td.w-11"), ["2.", "1."]);
    assert_eq!(
        texts(&page, "table.table-fixed td.px-2"),
        ["second step", "first step"]
    );
    let context = &texts(&page, "#context")[0];
    assert!(
        context.contains(r#""version":"1.2.3""#) && context.contains(r#""attempt":3"#),
        "{context}"
    );
    // The side column.
    assert!(texts(&page, "h2").contains(&"Occurrence (2 total)".to_owned()));
    assert_eq!(texts(&page, "#status"), ["Unresolved"]);
    assert!(texts(&page, "pre").contains(&"2026-09-22 14:10:00 UTC".to_owned()));
    assert!(texts(&page, "pre").contains(&"2026-09-22 14:00:00 UTC".to_owned()));
    // The occurrence picker lists both, oldest first (as ErrorTracker builds it), the latest selected.
    assert_eq!(
        texts(&page, "#occurrence-navigation option"),
        ["2026-09-22 14:00:00 UTC", "2026-09-22 14:10:00 UTC"]
    );
    assert_eq!(
        attr(&page, "#occurrence-navigation option[selected]", "value").as_deref(),
        Some("2")
    );
    assert_eq!(
        attr(&page, "#prev-occurrence", "href").as_deref(),
        Some("/errors/1/1")
    );
    assert!(!has(&page, "#next-occurrence"));
    assert_eq!(
        attr(&page, "a[href='/errors']", "href").as_deref(),
        Some("/errors")
    );
}

#[tokio::test]
async fn an_occurrence_page_navigates_to_its_neighbours() {
    let relay = TestRelay::new().await;
    for minute in [0, 10, 20] {
        seed(&relay, "RuntimeError", "boom", "go/1", 7, at(minute)).await;
    }
    let page = html(&get(&relay, "/errors/1/2?reason=boom").await);
    assert_eq!(
        texts(&page, "#header p"),
        ["Error #1 @ 2026-09-22 14:10:00 UTC"]
    );
    assert_eq!(
        attr(&page, "#prev-occurrence", "href").as_deref(),
        Some("/errors/1/1?reason=boom")
    );
    assert_eq!(
        attr(&page, "#next-occurrence", "href").as_deref(),
        Some("/errors/1/3?reason=boom")
    );
    assert_eq!(
        attr(&page, "#occurrence-navigation option[selected]", "value").as_deref(),
        Some("2")
    );
    assert_eq!(
        attr(&page, "#occurrence-navigation", "data-base").as_deref(),
        Some("/errors/1/")
    );
    assert_eq!(
        attr(&page, "#occurrence-navigation", "data-query").as_deref(),
        Some("?reason=boom")
    );
    // Back to the dashboard keeps the search.
    assert_eq!(attr(&page, "#header", "id").as_deref(), Some("header"));
    assert!(has(&page, "a[href='/errors?reason=boom']"));
}

#[tokio::test]
async fn unknown_and_malformed_ids_are_a_404_or_a_400() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(0)).await;
    assert_eq!(
        get(&relay, "/errors/99").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&relay, "/errors/1/99").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        get(&relay, "/errors/abc").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&relay, "/errors/1/abc").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&relay, "/errors/99/abc").await.status,
        StatusCode::NOT_FOUND
    );
    // The action paths are occurrence ids to a GET.
    assert_eq!(
        get(&relay, "/errors/1/resolve").await.status,
        StatusCode::BAD_REQUEST
    );
}

// ---- the events ----

#[tokio::test]
async fn resolve_and_unresolve_change_the_row_and_return_to_the_list() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(0)).await;
    let before = error_row(&relay, 1).await;

    let page = html(&get(&relay, "/errors").await);
    assert_eq!(
        attr(&page, "#resolve-1", "action").as_deref(),
        Some("/errors/1/resolve")
    );
    assert_eq!(attr(&page, "#resolve-1", "method").as_deref(), Some("post"));
    assert!(!has(&page, "#unresolve-1"));

    let resp = post_form(
        &relay,
        "/errors/1/resolve",
        &[("from", "list"), ("page", "1"), ("status", "unresolved")],
    )
    .await;
    assert_eq!(location(&resp), "/errors?status=unresolved");
    let row = error_row(&relay, 1).await;
    assert_eq!(row.status, "resolved");
    assert!(row.updated_at.get() > before.updated_at.get());
    let page = html(&get(&relay, "/errors").await);
    assert!(texts(&page, "#error-1 td")[2].contains("Resolved"));
    assert!(has(&page, "#unresolve-1") && !has(&page, "#resolve-1"));

    // A stale page resolving a resolved error changes nothing.
    let resp = post_form(&relay, "/errors/1/resolve", &[("from", "list")]).await;
    assert_eq!(location(&resp), "/errors");
    assert_eq!(error_row(&relay, 1).await.status, "resolved");

    let resp = post_form(
        &relay,
        "/errors/1/unresolve",
        &[("from", "list"), ("page", "2")],
    )
    .await;
    assert_eq!(location(&resp), "/errors?page=2");
    assert_eq!(error_row(&relay, 1).await.status, "unresolved");
}

#[tokio::test]
async fn mute_and_unmute_change_the_row_and_return_to_the_list() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(0)).await;
    let page = html(&get(&relay, "/errors").await);
    assert!(has(&page, "#mute-1") && !has(&page, "#unmute-1"));

    let resp = post_form(
        &relay,
        "/errors/1/mute",
        &[("from", "list"), ("reason", "bo")],
    )
    .await;
    assert_eq!(location(&resp), "/errors?reason=bo");
    assert!(error_row(&relay, 1).await.muted);
    let page = html(&get(&relay, "/errors").await);
    assert!(has(&page, "#unmute-1") && !has(&page, "#mute-1"));
    // Muting does not stop the occurrences, and a repeat writes nothing.
    let updated = error_row(&relay, 1).await.updated_at;
    post_form(&relay, "/errors/1/mute", &[("from", "list")]).await;
    assert_eq!(error_row(&relay, 1).await.updated_at, updated);

    let resp = post_form(&relay, "/errors/1/unmute", &[("from", "list")]).await;
    assert_eq!(location(&resp), "/errors");
    assert!(!error_row(&relay, 1).await.muted);
}

#[tokio::test]
async fn the_detail_page_buttons_return_to_the_same_occurrence() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(0)).await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(5)).await;

    let page = html(&get(&relay, "/errors/1/1?reason=boom").await);
    assert_eq!(
        attr(&page, "form#resolve", "action").as_deref(),
        Some("/errors/1/resolve")
    );
    let hidden: Vec<(String, String)> = select(&page, "form#resolve input[type=hidden]")
        .iter()
        .map(|e| {
            (
                e.value().attr("name").unwrap().to_owned(),
                e.value().attr("value").unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        hidden,
        [
            ("from".to_owned(), "show".to_owned()),
            ("occurrence_id".to_owned(), "1".to_owned()),
            ("reason".to_owned(), "boom".to_owned()),
        ]
    );

    let fields = [("from", "show"), ("occurrence_id", "1"), ("reason", "boom")];
    assert_eq!(
        location(&post_form(&relay, "/errors/1/resolve", &fields).await),
        "/errors/1/1?reason=boom"
    );
    let page = html(&get(&relay, "/errors/1/1?reason=boom").await);
    assert_eq!(texts(&page, "#status"), ["Resolved"]);
    assert_eq!(
        texts(&page, "form#unresolve button"),
        ["Mark as unresolved"]
    );

    assert_eq!(
        location(&post_form(&relay, "/errors/1/mute", &[("from", "show")]).await),
        "/errors/1"
    );
    let page = html(&get(&relay, "/errors/1").await);
    assert_eq!(texts(&page, "form#unmute button"), ["Unmute"]);
    assert_eq!(
        location(&post_form(&relay, "/errors/1/unmute", &[("from", "show")]).await),
        "/errors/1"
    );
    assert_eq!(
        location(&post_form(&relay, "/errors/1/unresolve", &[("from", "show")]).await),
        "/errors/1"
    );
    let row = error_row(&relay, 1).await;
    assert_eq!((row.status.as_str(), row.muted), ("unresolved", false));
}

#[tokio::test]
async fn an_action_on_an_unknown_error_is_a_404_and_a_bad_id_a_400() {
    let relay = TestRelay::new().await;
    assert_eq!(
        post_form(&relay, "/errors/9/resolve", &[]).await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_form(&relay, "/errors/x/mute", &[]).await.status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn the_actions_are_behind_the_csrf_guard_and_the_dashboard_auth() {
    let relay = TestRelay::new().await;
    seed(&relay, "RuntimeError", "boom", "go/1", 7, at(0)).await;
    let cross_site = relay
        .request(
            Request::post("/errors/1/resolve")
                .header("authorization", admin_auth())
                .header("sec-fetch-site", "cross-site")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(cross_site.status, StatusCode::FORBIDDEN);
    let anonymous = relay
        .request(
            Request::post("/errors/1/resolve")
                .header("sec-fetch-site", "same-origin")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    assert_eq!(error_row(&relay, 1).await.status, "unresolved");
}

// ---- the Task 2 fixture ----

#[tokio::test]
async fn elixir_db_lists_the_fixture_error() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("relay.db");
    std::fs::copy(FIXTURE, &db_path).unwrap();
    let relay = TestRelay::with_env(&[("SQLITE_DB_PATH", db_path.to_str().unwrap())]).await;

    let page = html(&get(&relay, "/errors").await);
    assert_eq!(listed(&page), ["1"]);
    let row = texts(&page, "#error-1 td");
    assert!(row[0].contains("(RuntimeError) boom: Ünïcödé"), "{row:?}");
    assert!(row[0].contains("lib/mydia/downloads.ex:42"), "{row:?}");
    assert!(row[1].contains("Total: 1"), "{row:?}");
    assert!(row[2].contains("Unresolved"), "{row:?}");

    let page = html(&get(&relay, "/errors/1").await);
    assert_eq!(texts(&page, "#header h1"), ["(RuntimeError) boom: Ünïcödé"]);
    assert_eq!(
        texts(&page, "#stacktrace tr td:last-child pre"),
        [".Mydia.Downloads.import_download/2 lib/mydia/downloads.ex:42"]
    );
    assert_eq!(
        texts(&page, "table.table-fixed td.px-2"),
        ["crash report received"]
    );
    assert!(texts(&page, "#context")[0].contains(r#""environment":"production""#));
    assert!(texts(&page, "h2").contains(&"Occurrence (1 total)".to_owned()));
}
