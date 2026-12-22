//! `crash_report_test.exs`, the crash-report cases of
//! `ingest_rejection_test.exs`, the rows against the ones the Elixir relay
//! wrote, and the `ErrorTracker` UI operations (`crashes::{list, get,
//! occurrence, related, resolve, unresolve, mute, unmute}`).

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::future::Future;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, TimeZone as _, Utc};
use mydia_relay::crashes::handler::{RequestContext, crash_report};
use mydia_relay::crashes::{self, CrashError, Search};
use mydia_relay::db::entities::{error_tracker_errors as errors, error_tracker_occurrences as occ};
use mydia_relay::db::open;
use sea_orm::{EntityTrait as _, QueryOrder as _};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elixir.db");

/// The body `parity/elixir/gen-relay-fixtures.exs` reported, as an HTTP report:
/// `crash_frame/4` turns this stack entry into the fixture's
/// `{nil, "Mydia.Downloads.import_download", 2, [file: ..., line: 42]}`.
fn fixture_body() -> Value {
    json!({
        "source": "player",
        "error_type": "RuntimeError",
        "error_message": "boom: Ünïcödé",
        "stacktrace": [{
            "module": "Mydia.Downloads",
            "function": "import_download/2",
            "file": "lib/mydia/downloads.ex",
            "line": 42
        }],
        "version": "0.25.0",
        "environment": "production",
        "occurred_at": "2026-12-14T10:30:00Z",
        "metadata": {"module": "Mydia.Downloads", "attempt": 3}
    })
}

async fn post_body(relay: &TestRelay, path: &str, body: impl Into<Vec<u8>>) -> TestResponse {
    relay
        .request(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.into()))
                .unwrap(),
        )
        .await
}

/// `report/1` of `crash_report_test.exs`: the body as JSON through the router.
async fn report(relay: &TestRelay, body: &Value) -> TestResponse {
    post_body(relay, "/crashes/report", body.to_string()).await
}

async fn stored_errors(relay: &TestRelay) -> Vec<errors::Model> {
    errors::Entity::find()
        .order_by_asc(errors::Column::Id)
        .all(relay.state.db.conn())
        .await
        .unwrap()
}

async fn stored_occurrences(relay: &TestRelay) -> Vec<occ::Model> {
    occ::Entity::find()
        .order_by_asc(occ::Column::Id)
        .all(relay.state.db.conn())
        .await
        .unwrap()
}

fn context(o: &occ::Model) -> Value {
    serde_json::from_str(&o.context).unwrap()
}

fn player_report(file: &str, line: i64) -> Value {
    json!({
        "source": "player",
        "error_type": "StateError",
        "error_message": "Bad state: No element",
        "stacktrace": [{"function": "PlayerController.seek", "file": file, "line": line}],
        "version": "0.52.1",
        "environment": "prod",
        "metadata": {
            "capture": "zone",
            "manual": false,
            "platform": "android",
            "function": "PlayerController.seek",
            "file": file,
            "line": line
        }
    })
}

// ---- crash_report_test.exs: POST /crashes/report ----

#[tokio::test]
async fn crash_report_test__post_crashes_report_successfully_stores_a_crash_report_with_valid_data()
{
    let relay = TestRelay::new().await;
    let resp = report(
        &relay,
        &json!({
            "error_type": "RuntimeError",
            "error_message": "Test error message",
            "stacktrace": [
                {"file": "lib/mydia/test.ex", "line": 42, "function": "test_function"},
                {"file": "lib/mydia/other.ex", "line": 100}
            ],
            "version": "1.0.0",
            "environment": "test"
        }),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(
        resp.text(),
        r#"{"message":"Crash report received","status":"created"}"#
    );
    assert_eq!(
        resp.headers["cache-control"].to_str().unwrap(),
        "private, no-store"
    );
    let metrics = relay.state.metrics.render();
    assert!(
        metrics.contains("metadata_relay_crash_reports_total 1"),
        "{metrics}"
    );
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_returns_400_when_required_fields_are_missing() {
    let relay = TestRelay::new().await;
    let resp = report(&relay, &json!({"error_type": "RuntimeError"})).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"Validation failed","errors":["Missing required field: error_message","Missing required field: stacktrace","stacktrace must be a list"]}"#
    );
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_returns_400_when_stacktrace_is_not_a_list() {
    let relay = TestRelay::new().await;
    let resp = report(
        &relay,
        &json!({"error_type": "RuntimeError", "error_message": "Test error", "stacktrace": "not a list"}),
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json()["errors"], json!(["stacktrace must be a list"]));
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_handles_malformed_json_gracefully() {
    let relay = TestRelay::new().await;
    let resp = report(&relay, &json!({})).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json()["error"], "Validation failed");
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_rate_limits_excessive_requests_from_same_ip() {
    let relay = TestRelay::new().await;
    let body = json!({
        "error_type": "RuntimeError",
        "error_message": "Test error",
        "stacktrace": [{"file": "lib/test.ex", "line": 10}]
    });
    for i in 1..=10 {
        assert_eq!(
            report(&relay, &body).await.status,
            StatusCode::CREATED,
            "{i}"
        );
    }
    let resp = report(&relay, &body).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        resp.text(),
        r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#
    );
    assert_eq!(resp.headers["retry-after"], "60");
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_rate_limited_total 1")
    );
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_a_player_report_is_labelled_player_and_its_dart_frames_keep_crash_sites_apart()
 {
    let relay = TestRelay::new().await;
    let a = player_report("package:player/core/player/player_controller.dart", 412);
    let b = player_report("package:player/core/cast/cast_session_manager.dart", 88);
    assert_eq!(report(&relay, &a).await.status, StatusCode::CREATED);
    assert_eq!(report(&relay, &b).await.status, StatusCode::CREATED);
    let errors = stored_errors(&relay).await;
    assert_eq!(errors.len(), 2);
    assert!(
        errors
            .iter()
            .any(|e| e.source_line.contains("player_controller.dart:412"))
    );
    assert!(
        errors
            .iter()
            .any(|e| e.source_line.contains("cast_session_manager.dart:88"))
    );
    let sources: Vec<Value> = stored_occurrences(&relay)
        .await
        .iter()
        .map(|o| context(o)["source"].clone())
        .collect();
    assert_eq!(sources, vec![json!("player"), json!("player")]);
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_a_report_without_a_source_is_labelled_server() {
    let relay = TestRelay::new().await;
    let body = json!({
        "error_type": "RuntimeError",
        "error_message": "boom",
        "stacktrace": [{"file": "lib/mydia/a.ex", "line": 1}]
    });
    assert_eq!(report(&relay, &body).await.status, StatusCode::CREATED);
    let occurrences = stored_occurrences(&relay).await;
    assert_eq!(occurrences.len(), 1);
    assert_eq!(context(&occurrences[0])["source"], "server");
}

#[tokio::test]
async fn crash_report_test__post_crashes_report_a_source_outside_the_closed_set_is_labelled_server()
{
    let relay = TestRelay::new().await;
    let body = json!({
        "source": "web",
        "error_type": "RuntimeError",
        "error_message": "boom",
        "stacktrace": [{"file": "lib/mydia/a.ex", "line": 1}]
    });
    assert_eq!(report(&relay, &body).await.status, StatusCode::CREATED);
    let occurrences = stored_occurrences(&relay).await;
    assert_eq!(occurrences.len(), 1);
    assert_eq!(context(&occurrences[0])["source"], "server");
}

// ---- crash_report_test.exs: crash report fingerprinting ----

#[tokio::test]
async fn crash_report_test__crash_report_fingerprinting_distinct_crash_sites_are_stored_as_distinct_errors()
 {
    let relay = TestRelay::new().await;
    for (message, file, function, line, module) in [
        (
            "{:path_not_found, \"/downloads/complete/foo.mkv\"}",
            "lib/mydia/jobs/media_import.ex",
            "import_download/2",
            299,
            "Elixir.Mydia.Jobs.MediaImport",
        ),
        (
            "value too long for type character varying(255)",
            "lib/mydia/jobs/library_scanner.ex",
            "scan/1",
            248,
            "Elixir.Mydia.Jobs.LibraryScanner",
        ),
    ] {
        let body = json!({
            "error_type": "RuntimeError",
            "error_message": message,
            "stacktrace": [],
            "metadata": {"file": file, "function": function, "line": line, "module": module},
            "version": "0.11.1"
        });
        assert_eq!(report(&relay, &body).await.status, StatusCode::CREATED);
    }
    let errors = stored_errors(&relay).await;
    assert_eq!(errors.len(), 2);
    assert_ne!(errors[0].source_line, errors[1].source_line);
    assert!(
        errors
            .iter()
            .any(|e| e.source_line.contains("media_import.ex:299"))
    );
    assert!(
        errors
            .iter()
            .any(|e| e.source_line.contains("library_scanner.ex:248"))
    );
}

#[tokio::test]
async fn crash_report_test__crash_report_fingerprinting_client_stacktrace_module_is_folded_into_source_function_so_same_named_functions_in_different_modules_stay_distinct()
 {
    let relay = TestRelay::new().await;
    for (file, module) in [
        ("lib/mydia/a.ex", "Elixir.Mydia.A"),
        ("lib/mydia/b.ex", "Elixir.Mydia.B"),
    ] {
        let body = json!({
            "error_type": "RuntimeError",
            "error_message": "boom",
            "stacktrace": [{"file": file, "line": 10, "function": "handle/1", "module": module}]
        });
        assert_eq!(report(&relay, &body).await.status, StatusCode::CREATED);
    }
    let errors = stored_errors(&relay).await;
    assert_eq!(errors.len(), 2);
    assert!(
        errors
            .iter()
            .any(|e| e.source_function.contains("Mydia.A.handle"))
    );
    assert!(
        errors
            .iter()
            .any(|e| e.source_function.contains("Mydia.B.handle"))
    );
}

#[tokio::test]
async fn crash_report_test__crash_report_fingerprinting_the_reported_error_type_is_preserved_as_the_error_kind()
 {
    let relay = TestRelay::new().await;
    let body = json!({
        "error_type": "CaseClauseError",
        "error_message": "no case clause matching: {:error, :expired}",
        "stacktrace": [],
        "metadata": {
            "file": "lib/mydia/indexers/flaresolverr.ex",
            "function": "request/2",
            "line": 232,
            "module": "Elixir.Mydia.Indexers.Flaresolverr"
        },
        "version": "0.11.1"
    });
    assert_eq!(report(&relay, &body).await.status, StatusCode::CREATED);
    let errors = stored_errors(&relay).await;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].kind, "CaseClauseError");
}

// ---- rows against the Elixir relay's ----

async fn fixture_rows() -> (errors::Model, occ::Model) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("elixir.db");
    std::fs::copy(FIXTURE, &path).unwrap();
    let config = mydia_relay::config::Config::from_env(|name| match name {
        "SQLITE_DB_PATH" => Some(path.display().to_string()),
        "MYDIA_RELAY_ENV" => Some("test".into()),
        _ => None,
    })
    .unwrap();
    let db = open(&config).await.unwrap();
    let e = errors::Entity::find()
        .one(db.conn())
        .await
        .unwrap()
        .unwrap();
    let o = occ::Entity::find().one(db.conn()).await.unwrap().unwrap();
    (e, o)
}

fn assert_error_rows_match(rust: &errors::Model, elixir: &errors::Model) {
    assert_eq!(rust.kind, elixir.kind);
    assert_eq!(rust.reason, elixir.reason);
    assert_eq!(rust.source_line, elixir.source_line);
    assert_eq!(rust.source_function, elixir.source_function);
    assert_eq!(rust.status, elixir.status);
    assert_eq!(rust.fingerprint, elixir.fingerprint);
    assert_eq!(rust.muted, elixir.muted);
}

/// The fixture's report, stored by `crashes::report` with the fixture's
/// process breadcrumb and no request (as gen-relay-fixtures.exs called
/// `ErrorTracker.report/3`): every column but ids and times is the same
/// text, the three JSON columns included.
#[tokio::test]
async fn rows_match_error_tracker() {
    let relay = TestRelay::new().await;
    let (elixir_error, elixir_occ) = fixture_rows().await;

    let mut input = crash_report(&fixture_body(), None).unwrap();
    input.breadcrumbs = vec!["crash report received".to_owned()];
    crashes::report(&relay.state.db, &input, Utc::now())
        .await
        .unwrap();

    let errors = stored_errors(&relay).await;
    let occurrences = stored_occurrences(&relay).await;
    assert_eq!((errors.len(), occurrences.len()), (1, 1));
    assert_error_rows_match(&errors[0], &elixir_error);
    assert_eq!(
        String::from_utf8(errors[0].fingerprint.clone()).unwrap(),
        "4B1B2A621101D1832A23D68E9A5DD9842F430B4007D09E15353DCC84D2798754"
    );
    let o = &occurrences[0];
    assert_eq!(o.reason, elixir_occ.reason);
    assert_eq!(o.context, elixir_occ.context);
    assert_eq!(o.stacktrace, elixir_occ.stacktrace);
    assert_eq!(o.breadcrumbs, elixir_occ.breadcrumbs);
    assert_eq!(o.error_id, errors[0].id);
    assert_eq!(errors[0].inserted_at, errors[0].updated_at);
    assert_eq!(errors[0].last_occurrence_at, errors[0].inserted_at);
}

/// The same report posted over HTTP: the error row and the stack trace match
/// the fixture, and the context is the fixture's with the request keys the
/// Phoenix integration adds. Its text is what the pinned relay stored for
/// this request (probe through `MetadataRelayWeb.Endpoint`, see the report).
#[tokio::test]
async fn rows_match_error_tracker_over_http() {
    let relay = TestRelay::new().await;
    let (elixir_error, elixir_occ) = fixture_rows().await;
    let resp = relay
        .request(
            // Absolute form: Plug.Test's `www.example.com` host, no Host header.
            Request::post("http://www.example.com/crashes/report?a=1&b=x")
                .header("content-type", "application/json")
                .header("user-agent", "probe/1.0")
                .header("authorization", "Bearer x")
                .header("x-custom", "a")
                .body(Body::from(
                    r#"{"source":"player","error_type":"RuntimeError","error_message":"boom: Ünïcödé","stacktrace":[{"module":"Mydia.Downloads","function":"import_download/2","file":"lib/mydia/downloads.ex","line":42}],"version":"0.25.0","environment":"production","occurred_at":"2026-12-14T10:30:00Z","metadata":{"module":"Mydia.Downloads","attempt":3}}"#,
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let errors = stored_errors(&relay).await;
    let occurrences = stored_occurrences(&relay).await;
    assert_error_rows_match(&errors[0], &elixir_error);
    let o = &occurrences[0];
    assert_eq!(o.stacktrace, elixir_occ.stacktrace);
    assert_eq!(o.breadcrumbs, "[]");
    let prefix = elixir_occ.context.strip_suffix('}').unwrap();
    assert!(o.context.starts_with(prefix), "{}", o.context);
    assert_eq!(
        o.context,
        r#"{"version":"0.25.0","metadata":{"attempt":3,"module":"Mydia.Downloads"},"source":"player","environment":"production","occurred_at":"2026-12-14T10:30:00Z","request.headers":{"authorization":"[REDACTED]","content-type":"application/json","user-agent":"probe/1.0","x-custom":"a"},"request.host":"www.example.com","request.ip":"127.0.0.1","request.method":"POST","request.params":{"a":"1","b":"x","environment":"production","error_message":"boom: Ünïcödé","error_type":"RuntimeError","metadata":{"attempt":3,"module":"Mydia.Downloads"},"occurred_at":"2026-12-14T10:30:00Z","source":"player","stacktrace":[{"file":"lib/mydia/downloads.ex","function":"import_download/2","line":42,"module":"Mydia.Downloads"}],"version":"0.25.0"},"request.path":"/crashes/report","request.query":"a=1&b=x"}"#
    );
}

/// `ErrorTracker.report/3` upserts on the fingerprint: a repeat adds an
/// occurrence, keeps the first reason and `updated_at`, moves
/// `last_occurrence_at`, and reopens a resolved error without unmuting it.
#[tokio::test]
async fn repeat_report_upserts_one_error() {
    let relay = TestRelay::new().await;
    let db = &relay.state.db;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    let body = |message: &str| {
        let mut body = fixture_body();
        body["error_message"] = json!(message);
        body
    };
    let first = crash_report(&body("first"), None).unwrap();
    crashes::report(db, &first, t0).await.unwrap();
    let t1 = t0 + Duration::minutes(1);
    crashes::report(db, &crash_report(&body("second"), None).unwrap(), t1)
        .await
        .unwrap();

    let errors = stored_errors(&relay).await;
    assert_eq!(errors.len(), 1);
    let e = &errors[0];
    assert_eq!(e.reason, "first");
    assert_eq!(e.status, "unresolved");
    assert_eq!(e.last_occurrence_at.get(), t1);
    assert_eq!(e.inserted_at.get(), t0);
    assert_eq!(e.updated_at.get(), t0);
    let occurrences = stored_occurrences(&relay).await;
    let reasons: Vec<&str> = occurrences.iter().map(|o| o.reason.as_str()).collect();
    assert_eq!(reasons, ["first", "second"]);
    assert!(occurrences.iter().all(|o| o.error_id == e.id));
    assert_eq!(occurrences[1].inserted_at.get(), t1);

    let t2 = t1 + Duration::minutes(1);
    crashes::resolve(db, e.id, t2).await.unwrap();
    crashes::mute(db, e.id, t2).await.unwrap();
    let t3 = t2 + Duration::minutes(1);
    crashes::report(db, &crash_report(&body("third"), None).unwrap(), t3)
        .await
        .unwrap();
    let e = crashes::get(db, e.id).await.unwrap();
    assert_eq!(e.status, "unresolved");
    assert!(e.muted);
    assert_eq!(e.last_occurrence_at.get(), t3);
    assert_eq!(e.updated_at.get(), t2);
    assert_eq!(stored_occurrences(&relay).await.len(), 3);
}

/// Inputs the pinned relay raises on end in a 500 and store nothing.
#[tokio::test]
async fn reports_elixir_raises_on_are_a_500() {
    let relay = TestRelay::new().await;
    for body in [
        r#"{"error_type":"E","error_message":"","stacktrace":[]}"#,
        r#"{"error_type":"E","error_message":null,"stacktrace":[]}"#,
        r#"{"error_type":"E","error_message":"   ","stacktrace":[]}"#,
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":"a.ex","line":"abc"}]}"#,
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":"a.ex","line":1.5}]}"#,
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":5,"line":1}]}"#,
        r#"{"error_type":"E","error_message":"m","stacktrace":[],"metadata":{"file":false,"line":9}}"#,
        r#"{"error_type":{"a":1},"error_message":"m","stacktrace":[]}"#,
    ] {
        let resp = post_body(&relay, "/crashes/report", body).await;
        assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
    }
    assert!(stored_errors(&relay).await.is_empty());
}

/// `(body, kind, reason, source_line, source_function, fingerprint, stacktrace)`
type OddCase = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

const ODD_CASES: [OddCase; 9] = [
    (
        r#"{"error_type":42,"error_message":1.5,"stacktrace":[]}"#,
        "42",
        "1.5",
        "-",
        "-",
        "8F1726DB0A1CDEF18F20788C64513F8DA842F13304742EB0DE03124A21EAD8AB",
        r#"{"lines":[]}"#,
    ),
    (
        r#"{"error_type":null,"error_message":true,"stacktrace":[{"file":"a.ex","line":"7"}]}"#,
        "",
        "true",
        "a.ex:7",
        ".unknown/0",
        "1C37720E416B440B320F2DFDA37FEB94666F2F4DD5713FCA5E1C3603264F1FC0",
        r#"{"lines":[{"arity":0,"function":"unknown","line":7,"module":null,"file":"a.ex","application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":["a","b"],"stacktrace":[]}"#,
        "E",
        "ab",
        "-",
        "-",
        "BCACE46821857011A088B6A3FFC59AC92B3D5A6FB5A7A743C63AD2DDA605934D",
        r#"{"lines":[]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":"b.ex","line":null}]}"#,
        "E",
        "m",
        "(nofile)",
        ".unknown/0",
        "CBE1CC62BD3EFC61B70BEDD99653F46E88CBFE8815FEDE44158ED778E7997FC6",
        r#"{"lines":[{"arity":0,"function":"unknown","line":null,"module":null,"file":"b.ex","application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":null,"line":3,"function":"f/x"}]}"#,
        "E",
        "m",
        ":3",
        ".f/x/0",
        "EC511DF8D8A37638A020E0C04A3A70AC2DFAC0CB06A32C95D0AED09F4253307F",
        r#"{"lines":[{"arity":0,"function":"f/x","line":3,"module":null,"file":null,"application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":" ","line":3,"function":" ","module":"Elixir."}]}"#,
        "E",
        "m",
        ":3",
        "./0",
        "FDC26918591EA30A102D5AAB03C449F0D744AF32A1DFF8AA26CEDD43AF252065",
        r#"{"lines":[{"arity":0,"function":null,"line":3,"module":null,"file":null,"application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[{"file":"c.ex","line":3,"function":"g/1/2"}, {"file":"d.ex","line":4}, "x", 5]}"#,
        "E",
        "m",
        "c.ex:3",
        ".g/1/2/0",
        "E00BDAE5A43EB5E04DBA638517806BC1DE77A0A22CE55E02CB35C50015D8638B",
        r#"{"lines":[{"arity":0,"function":"g/1/2","line":3,"module":null,"file":"c.ex","application":null},{"arity":0,"function":"unknown","line":4,"module":null,"file":"d.ex","application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[],"metadata":{"line":9}}"#,
        "E",
        "m",
        ":9",
        ".unknown/0",
        "586FE9EFF7E906BDF1D2F7F1AAC3572C5CF28E117AD07A357750C2137676D4AE",
        r#"{"lines":[{"arity":0,"function":"unknown","line":9,"module":null,"file":null,"application":null}]}"#,
    ),
    (
        r#"{"error_type":"E","error_message":"m","stacktrace":[],"metadata":{"file":"m.ex","line":-2,"function":"h/+3","module":"Elixir.X"}}"#,
        "E",
        "m",
        "m.ex:-2",
        ".X.h/3",
        "7E7B276EEBD760BA4C736D808B9ADAA4A3C5BE651E5E668A17F2D470AB5B34FC",
        r#"{"lines":[{"arity":3,"function":"X.h","line":-2,"module":null,"file":"m.ex","application":null}]}"#,
    ),
];

/// Odd bodies the pinned relay accepts, stored as it stored them (probe at
/// the pin).
#[tokio::test]
async fn odd_reports_are_stored_as_the_pinned_relay_stored_them() {
    for (body, kind, reason, source_line, source_function, fingerprint, stacktrace) in ODD_CASES {
        let relay = TestRelay::new().await;
        let resp = post_body(&relay, "/crashes/report", body).await;
        assert_eq!(resp.status, StatusCode::CREATED, "{body}");
        let e = &stored_errors(&relay).await[0];
        assert_eq!(
            (
                e.kind.as_str(),
                e.reason.as_str(),
                e.source_line.as_str(),
                e.source_function.as_str(),
                e.fingerprint.as_slice()
            ),
            (
                kind,
                reason,
                source_line,
                source_function,
                fingerprint.as_bytes()
            ),
            "{body}"
        );
        assert_eq!(stored_occurrences(&relay).await[0].stacktrace, stacktrace);
    }
}

/// A map reason is `inspect/1`ed, floats in the context are Jason's, and a
/// urlencoded report is read like a JSON one (probe at the pin).
#[tokio::test]
async fn reasons_and_context_values_are_written_as_elixir_writes_them() {
    let relay = TestRelay::new().await;
    let resp = post_body(
        &relay,
        "/crashes/report",
        r#"{"error_type":"E","error_message":{"k":1},"stacktrace":[],"metadata":{"f":1.0e20,"g":100.0,"h":1e-7}}"#,
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    let o = &stored_occurrences(&relay).await[0];
    assert_eq!(o.reason, r#"%{"k" => 1}"#);
    assert!(
        o.context
            .starts_with(r#"{"version":null,"metadata":{"f":1.0e20,"g":100.0,"h":1.0e-7},"source":"server","environment":null,"occurred_at":null,"request.headers":{"content-type":"application/json"},"#),
        "{}",
        o.context
    );

    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("http://www.example.com/crashes/report")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(
                    "error_type=E&error_message=m&stacktrace[][file]=f.ex&stacktrace[][line]=3&metadata[a]=1",
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(stored_errors(&relay).await[0].source_line, "f.ex:3");
    assert_eq!(
        stored_occurrences(&relay).await[0].context,
        r#"{"version":null,"metadata":{"a":"1"},"source":"server","environment":null,"occurred_at":null,"request.headers":{"content-type":"application/x-www-form-urlencoded"},"request.host":"www.example.com","request.ip":"127.0.0.1","request.method":"POST","request.params":{"error_message":"m","error_type":"E","metadata":{"a":"1"},"stacktrace":[{"file":"f.ex","line":"3"}]},"request.path":"/crashes/report","request.query":""}"#
    );

    // A JSON array body sits under "_json": every field is missing.
    let resp = post_body(&relay, "/crashes/report", "[1,2]").await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.json()["errors"],
        json!([
            "Missing required field: error_type",
            "Missing required field: error_message",
            "Missing required field: stacktrace",
            "stacktrace must be a list"
        ])
    );
}

/// The request context as `ErrorTracker.Integrations.Plug` builds it: the
/// last of a repeated header, the first X-Forwarded-For entry whoever sent
/// it, the host without its port, the body over the query, and a header
/// value that is not UTF-8 making the whole context unserializable.
#[tokio::test]
async fn request_context_follows_the_plug_integration() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/crashes/report?error_type=Q&z=1")
                .header("content-type", "application/json")
                .header("x-forwarded-for", " 3.3.3.3 , 4.4.4.4")
                .header("x-forwarded-for", "5.5.5.5")
                .header("x-dup", "1")
                .header("x-dup", "2")
                .header("cookie", "a=b")
                .header("set-cookie", "c")
                .header("host", "relay.example:8443")
                .body(Body::from(
                    r#"{"error_type":"B","error_message":"m","stacktrace":[]}"#,
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(stored_errors(&relay).await[0].kind, "B");
    assert_eq!(
        stored_occurrences(&relay).await[0].context,
        r#"{"version":null,"metadata":{},"source":"server","environment":null,"occurred_at":null,"request.headers":{"content-type":"application/json","cookie":"[REDACTED]","host":"relay.example:8443","set-cookie":"[REDACTED]","x-dup":"2","x-forwarded-for":"5.5.5.5"},"request.host":"relay.example","request.ip":"3.3.3.3","request.method":"POST","request.params":{"error_message":"m","error_type":"B","stacktrace":[],"z":"1"},"request.path":"/crashes/report","request.query":"error_type=Q&z=1"}"#
    );

    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/crashes/report")
                .header("content-type", "application/json")
                .header(
                    "x-odd",
                    axum::http::HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
                )
                .body(Body::from(
                    r#"{"error_type":"B","error_message":"m","stacktrace":[]}"#,
                ))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(
        stored_occurrences(&relay).await[0].context,
        r#"{"error":"Context not stored because it contains information not serializable to JSON."}"#
    );

    // Without a request (a direct `report`), only the router's five keys.
    let parts = Request::post("/x").body(()).unwrap().into_parts().0;
    let request = RequestContext::from_parts(&parts);
    assert_eq!(request.host, "");
    assert_eq!(request.params, None);
}

// ---- the ErrorTracker UI's operations ----

async fn seeded(relay: &TestRelay, n: usize) -> Vec<i64> {
    let db = &relay.state.db;
    let t0 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    for i in 0..n {
        let body = json!({
            "error_type": "RuntimeError",
            "error_message": format!("boom {i}"),
            "stacktrace": [{"file": format!("lib/f{i}.ex"), "line": i, "function": "run/1"}]
        });
        let at = t0 + Duration::minutes(i64::try_from(i).unwrap());
        crashes::report(db, &crash_report(&body, None).unwrap(), at)
            .await
            .unwrap();
    }
    stored_errors(relay).await.iter().map(|e| e.id).collect()
}

#[tokio::test]
async fn resolve_unresolve_mute_and_unmute_write_what_error_tracker_writes() {
    let relay = TestRelay::new().await;
    let db = &relay.state.db;
    let id = seeded(&relay, 1).await[0];
    let before = crashes::get(db, id).await.unwrap();
    let t = Utc.with_ymd_and_hms(2026, 12, 2, 0, 0, 0).unwrap();

    assert_eq!(
        crashes::unresolve(db, id, t).await,
        Err(CrashError::WrongStatus("resolved"))
    );
    let e = crashes::resolve(db, id, t).await.unwrap();
    assert_eq!((e.status.as_str(), e.updated_at.get()), ("resolved", t));
    assert_eq!(e.last_occurrence_at, before.last_occurrence_at);
    assert_eq!(
        crashes::resolve(db, id, t).await,
        Err(CrashError::WrongStatus("unresolved"))
    );
    let t2 = t + Duration::hours(1);
    let e = crashes::unresolve(db, id, t2).await.unwrap();
    assert_eq!((e.status.as_str(), e.updated_at.get()), ("unresolved", t2));

    let t3 = t2 + Duration::hours(1);
    let e = crashes::mute(db, id, t3).await.unwrap();
    assert!(e.muted);
    assert_eq!(e.updated_at.get(), t3);
    // An empty changeset: nothing written.
    let e = crashes::mute(db, id, t3 + Duration::hours(1))
        .await
        .unwrap();
    assert_eq!(e.updated_at.get(), t3);
    let t4 = t3 + Duration::hours(2);
    let e = crashes::unmute(db, id, t4).await.unwrap();
    assert!(!e.muted);
    assert_eq!(e.updated_at.get(), t4);

    assert_eq!(crashes::get(db, id + 100).await, Err(CrashError::NotFound));
    assert_eq!(
        crashes::mute(db, id + 100, t4).await,
        Err(CrashError::NotFound)
    );
}

#[tokio::test]
async fn list_pages_and_filters_like_the_dashboard() {
    let relay = TestRelay::new().await;
    let db = &relay.state.db;
    let ids = seeded(&relay, 12).await;
    let page = crashes::list(db, &Search::default(), 1).await.unwrap();
    assert_eq!(page.total_pages, 2);
    let listed: Vec<i64> = page.errors.iter().map(|(e, _)| e.id).collect();
    let newest_first: Vec<i64> = ids.iter().rev().take(10).copied().collect();
    assert_eq!(listed, newest_first);
    assert!(page.errors.iter().all(|(_, n)| *n == 1));
    let page2 = crashes::list(db, &Search::default(), 2).await.unwrap();
    assert_eq!(page2.errors.len(), 2);

    crashes::resolve(db, ids[3], Utc::now()).await.unwrap();
    let resolved = Search {
        status: Some("resolved".into()),
        ..Search::default()
    };
    let page = crashes::list(db, &resolved, 1).await.unwrap();
    assert_eq!(page.errors.len(), 1);
    assert_eq!(page.errors[0].0.id, ids[3]);
    assert_eq!(page.total_pages, 1);

    let by_line = Search {
        source_line: Some("f1".into()),
        status: Some("  ".into()),
        ..Search::default()
    };
    let page = crashes::list(db, &by_line, 1).await.unwrap();
    // lib/f1.ex, lib/f10.ex, lib/f11.ex
    assert_eq!(page.errors.len(), 3);
    let by_reason = Search {
        reason: Some("BOOM 1_".into()),
        ..Search::default()
    };
    // LIKE is case-insensitive for ASCII and `_` is a wildcard: boom 10, boom 11.
    assert_eq!(
        crashes::list(db, &by_reason, 1).await.unwrap().errors.len(),
        2
    );
    let bad = Search {
        status: Some("open".into()),
        ..Search::default()
    };
    assert!(matches!(
        crashes::list(db, &bad, 1).await,
        Err(CrashError::Invalid(_))
    ));
}

#[tokio::test]
async fn occurrences_navigate_like_the_show_page() {
    let relay = TestRelay::new().await;
    let db = &relay.state.db;
    let body = fixture_body();
    let t0 = Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0).unwrap();
    for i in 0..60 {
        crashes::report(
            db,
            &crash_report(&body, None).unwrap(),
            t0 + Duration::seconds(i),
        )
        .await
        .unwrap();
    }
    let error_id = stored_errors(&relay).await[0].id;
    let latest = crashes::occurrence(db, error_id, None)
        .await
        .unwrap()
        .unwrap();
    let all = stored_occurrences(&relay).await;
    assert_eq!(latest.id, all[59].id);
    assert_eq!(
        crashes::occurrence(db, error_id + 1, Some(latest.id)).await,
        Err(CrashError::NotFound)
    );

    // The newest: 49 older ones, none newer.
    let related = crashes::related(db, &latest).await.unwrap();
    assert_eq!(related.total, 60);
    assert_eq!(related.occurrences.len(), 50);
    assert_eq!(related.occurrences.last().unwrap().id, latest.id);
    assert_eq!(related.occurrences[0].id, all[10].id);
    assert_eq!(related.next, None);
    assert_eq!(related.prev.unwrap().id, all[58].id);

    // In the middle: the 25 older ones next to it, but the 25 *newest* of
    // the newer ones (ErrorTracker orders both queries by id descending), so
    // ids 32..35 are skipped.
    let middle = crashes::occurrence(db, error_id, Some(all[30].id))
        .await
        .unwrap()
        .unwrap();
    let related = crashes::related(db, &middle).await.unwrap();
    let ids: Vec<i64> = related.occurrences.iter().map(|o| o.id).collect();
    let want: Vec<i64> = all[5..=30]
        .iter()
        .chain(&all[35..60])
        .map(|o| o.id)
        .collect();
    assert_eq!(ids, want);
    assert_eq!(related.next.unwrap().id, all[31].id);
    assert_eq!(related.prev.unwrap().id, all[29].id);
}

// ---- ingest_rejection_test.exs: POST /crashes/report ----

async fn capture_logs<F: Future>(f: F) -> (F::Output, String) {
    #[derive(Clone, Default)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let writer = buf.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let out = f.await;
    drop(guard);
    let text = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    (out, text)
}

/// `post_json/2` of `ingest_rejection_test.exs`.
async fn post_json(relay: &TestRelay, body: &str) -> TestResponse {
    relay
        .request(
            Request::post("/crashes/report")
                .header("content-type", "application/json")
                .header("user-agent", "probe/1.0")
                .header("cf-connecting-ip", "2001:db8::1")
                .header("content-length", body.len().to_string())
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
}

fn rejected(relay: &TestRelay, reason: &str) -> u64 {
    let prefix = format!(
        "metadata_relay_ingest_rejected_total{{endpoint=\"crash_reports\",reason=\"{reason}\"}} "
    );
    relay
        .state
        .metrics
        .render()
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(|n| n.parse().unwrap()))
        .unwrap_or(0)
}

#[tokio::test]
async fn ingest_rejection_test__a_body_missing_required_fields_is_logged_with_its_reason_and_caller_and_counted()
 {
    let relay = TestRelay::new().await;
    let body = r#"{"stacktrace":[],"source":"player","version":"9.9.9"}"#;
    let (resp, log) = capture_logs(post_json(&relay, body)).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(rejected(&relay, "validation"), 1);
    for expected in [
        "[Ingest] rejected",
        "endpoint=crash_reports",
        "status=400",
        "reason=validation",
        "Missing required field: error_type",
        &format!(r#"bytes="{}""#, body.len()),
        r#"user_agent="probe/1.0""#,
        r#"cf_connecting_ip="2001:db8::1""#,
        r#"source="player""#,
        r#"version="9.9.9""#,
    ] {
        assert!(log.contains(expected), "{expected} in {log}");
    }
}

#[tokio::test]
async fn ingest_rejection_test__the_log_line_never_carries_the_report_body() {
    let relay = TestRelay::new().await;
    let (resp, log) = capture_logs(post_json(
        &relay,
        r#"{"error_message":"token=SECRET123","stacktrace":"nope"}"#,
    ))
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert!(log.contains("reason=validation"), "{log}");
    assert!(!log.contains("SECRET123"), "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__a_rate_limited_report_is_counted_but_not_logged() {
    let relay = TestRelay::new().await;
    for _ in 0..10 {
        post_json(&relay, r#"{"stacktrace":[]}"#).await;
    }
    let (resp, log) = capture_logs(post_json(&relay, r#"{"stacktrace":[]}"#)).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(rejected(&relay, "rate_limited"), 1);
    assert!(!log.contains("[Ingest] rejected"), "{log}");
}

/// Deviation: Elixir logs `client_ip="9.9.9.9 reason=store_failed"` (the
/// unparsed hop); the relay's client IP is an address, so an unparsable hop
/// falls back to the peer (`ops::client_ip::resolve`). The line still cannot
/// be broken or forged.
#[tokio::test]
async fn ingest_rejection_test__a_caller_chosen_header_cannot_break_the_line_or_forge_a_field() {
    let relay = TestRelay::new().await;
    let (_, log) = capture_logs(
        relay.request(
            Request::post("/crashes/report")
                .header("content-type", "application/json")
                // A header value cannot hold the test's `\n` here.
                .header("user-agent", "probe [Ingest] rejected reason=store_failed")
                .header("x-forwarded-for", "9.9.9.9 reason=store_failed")
                .body(Body::from(r#"{"stacktrace":[]}"#))
                .unwrap(),
        ),
    )
    .await;
    assert!(log.contains("reason=validation"), "{log}");
    assert!(log.contains(r#"client_ip="127.0.0.1""#), "{log}");
    let unquoted = regex::Regex::new(r#""(?:[^"\\]|\\.)*""#)
        .unwrap()
        .replace_all(&log, "\"\"");
    assert!(!unquoted.contains("store_failed"), "{log}");
    let ingest: Vec<&str> = log.lines().filter(|l| l.contains("[Ingest]")).collect();
    assert_eq!(ingest.len(), 1, "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__absent_fields_are_left_out_instead_of_printed_as_nil() {
    let relay = TestRelay::new().await;
    let (_, log) = capture_logs(post_body(&relay, "/crashes/report", r#"{"stacktrace":[]}"#)).await;
    assert!(log.contains("reason=validation"), "{log}");
    assert!(!log.contains("=nil"), "{log}");
    assert!(!log.contains("user_agent="), "{log}");
}
