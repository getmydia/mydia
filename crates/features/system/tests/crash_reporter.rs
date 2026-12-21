//! `Mydia.CrashReporter`: setting gating, payload shape, sanitization, queue
//! retries/rejections, manual reports and the `ErrorReporter` feed.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or unexpected result must fail the test"
)]

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_core::error_report::{ErrorReport, ErrorReporter as _, StackFrame};
use mydia_db::Backend;
use mydia_db::harness::{TestDb, execute_all};
use mydia_system::System;
use mydia_system::crash_reporter::queue::QueueConfig;
use mydia_system::crash_reporter::sender::SendError;
use mydia_system::crash_reporter::{
    CrashReport, CrashReporter, CrashStats, crash_report_url, enabled,
};
use mydia_system::errors::{NewErrorOccurrence, SystemErrorReporter};
use serde_json::{Value, json};
use uuid::Uuid;

struct RelayServer {
    url: String,
    hits: Arc<Mutex<Vec<Value>>>,
}

type RelayState = (
    Arc<Mutex<Vec<Value>>>,
    Arc<Mutex<Vec<StatusCode>>>,
    Arc<Value>,
);

async fn relay(statuses: Vec<StatusCode>, body: Value) -> RelayServer {
    let hits = Arc::new(Mutex::new(Vec::new()));
    let statuses = Arc::new(Mutex::new(statuses));
    let body = Arc::new(body);
    let router =
        Router::new()
            .route(
                "/crashes/report",
                post(
                    |State((hits, statuses, body)): State<RelayState>,
                     Json(payload): Json<Value>| async move {
                        hits.lock().unwrap().push(payload);
                        let mut queue = statuses.lock().unwrap();
                        let status = if queue.len() > 1 {
                            queue.remove(0)
                        } else {
                            queue.first().copied().unwrap_or(StatusCode::CREATED)
                        };
                        (status, Json((*body).clone()))
                    },
                ),
            )
            .with_state((Arc::clone(&hits), statuses, body));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    RelayServer {
        url: format!("http://127.0.0.1:{port}"),
        hits,
    }
}

impl RelayServer {
    fn hits(&self) -> Vec<Value> {
        self.hits.lock().unwrap().clone()
    }
}

async fn config(test_db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts)
}

async fn set_crash_setting_row(test_db: &TestDb, value: &str) {
    let id = Uuid::new_v4();
    execute_all(
        test_db.db(),
        &[
            "DELETE FROM config_settings WHERE key = 'crash_reporting.enabled'",
            &format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('{id}', 'crash_reporting.enabled', '{value}', 'crash_reporting', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
        ],
    )
    .await;
}

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn sample_error() -> ErrorReport {
    ErrorReport::new(
        "RuntimeError",
        "boom while reading /home/user/mydia/data/file.txt",
    )
    .frame(StackFrame {
        application: "mydia".to_owned(),
        module: "Mydia.Files".to_owned(),
        function: "read".to_owned(),
        arity: 1,
        file: "/home/user/mydia/lib/mydia/files.ex".to_owned(),
        line: Some(42),
    })
    .context("api_key", "secret-key")
    .context("request_id", "req-abc")
}

fn reporter(test_db: &TestDb, cfg: ConfigHandle, clock: Arc<FixedClock>) -> CrashReporter {
    CrashReporter::new(cfg, test_db.db().clone(), clock)
}

#[tokio::test]
async fn crash_reporting_setting_gates_reporting() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "report-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));

    // Default off: nothing queued, nothing sent.
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &relay.url)]).await;
    assert!(!enabled(&cfg.current()));
    let disabled = reporter(&test_db, cfg, Arc::clone(&clock));
    disabled.report_event(&sample_error());
    disabled.process_all().await;
    assert_eq!(disabled.list_queued_reports().len(), 0);
    assert!(relay.hits().is_empty());

    // Enabled by CRASH_REPORTING_ENABLED.
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    assert!(enabled(&cfg.current()));
    let enabled_reporter = reporter(&test_db, cfg, clock);
    enabled_reporter.report_event(&sample_error());
    enabled_reporter.process_all().await;
    assert_eq!(enabled_reporter.list_queued_reports().len(), 0);
    let hits = relay.hits();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["error_type"], "RuntimeError");
}

#[tokio::test]
async fn stored_crash_reporting_row_wins_over_environment() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "report-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;

    // Stored row false beats CRASH_REPORTING_ENABLED=true.
    set_crash_setting_row(&test_db, "false").await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    assert!(!enabled(&cfg.current()));
    let off = reporter(&test_db, cfg, Arc::clone(&clock));
    off.report_event(&sample_error());
    off.process_all().await;
    assert!(relay.hits().is_empty());

    // Stored row true beats CRASH_REPORTING_ENABLED=false.
    set_crash_setting_row(&test_db, "true").await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "false"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    assert!(enabled(&cfg.current()));
    let on = reporter(&test_db, cfg, clock);
    on.report_event(&sample_error());
    on.process_all().await;
    assert_eq!(relay.hits().len(), 1);
}

#[tokio::test]
async fn payload_matches_elixir_and_is_sanitized() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "report-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    let crash = reporter(&test_db, cfg, clock);
    crash.report_event(&sample_error());
    crash.process_all().await;

    let hits = relay.hits();
    assert_eq!(hits.len(), 1);
    let body = &hits[0];
    let keys: BTreeSet<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "error_type",
            "error_message",
            "stacktrace",
            "version",
            "elixir_version",
            "otp_version",
            "environment",
            "occurred_at",
            "metadata",
        ])
    );
    assert_eq!(body["error_type"], "RuntimeError");
    assert_eq!(
        body["error_message"],
        "boom while reading /home/[USER]/mydia/data/file.txt"
    );
    assert_eq!(
        body["stacktrace"],
        json!([{
            "module": "Mydia.Files",
            "function": "read/1",
            "file": "/home/[USER]/mydia/lib/mydia/files.ex",
            "line": 42,
        }])
    );
    assert_eq!(body["version"], mydia_system::compat::release_version());
    assert_eq!(body["elixir_version"], "");
    assert_eq!(body["otp_version"], "");
    assert_eq!(body["environment"], "unknown");
    assert_eq!(
        body["occurred_at"],
        now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
    );
    assert_eq!(
        body["metadata"],
        json!({"api_key": "[REDACTED]", "request_id": "req-abc"})
    );
}

#[tokio::test]
async fn manual_reports_bypass_the_setting_and_send_immediately() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "manual-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", &relay.url)]).await;
    let crash = reporter(&test_db, cfg, clock);
    assert!(!crash.enabled());

    let id = crash.submit_manual_report(&sample_error()).await.unwrap();
    assert_eq!(id, "manual-1");
    assert_eq!(relay.hits().len(), 1);
    assert_eq!(crash.queued_reports(), 0);
}

#[tokio::test]
async fn an_empty_relay_url_is_not_configured() {
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(&test_db, &[("METADATA_RELAY_URL", "")]).await;
    assert_eq!(crash_report_url(&cfg.current()), None);
    let crash = reporter(&test_db, cfg, clock);
    assert_eq!(
        crash.submit_manual_report(&sample_error()).await,
        Err(SendError::NotConfigured)
    );
}

#[tokio::test]
async fn queue_retries_failed_reports_with_backoff() {
    let relay = relay(
        vec![StatusCode::SERVICE_UNAVAILABLE, StatusCode::CREATED],
        json!({"id": "ok"}),
    )
    .await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    let crash = reporter(&test_db, cfg, clock.clone());
    crash.report_event(&sample_error());
    crash.process_all().await;

    assert_eq!(relay.hits().len(), 1);
    let queued = crash.list_queued_reports();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].retries, 1);
    assert_eq!(
        queued[0].next_retry_at,
        now() + TimeDelta::seconds(120),
        "first failure waits retry_delay(1) = 2 * initial delay, as Elixir"
    );

    // Not due yet.
    clock.advance(TimeDelta::seconds(60));
    crash.process_all().await;
    assert_eq!(relay.hits().len(), 1);
    assert_eq!(crash.list_queued_reports().len(), 1);

    // Due: the second attempt succeeds and the queue empties.
    clock.advance(TimeDelta::seconds(60));
    crash.process_all().await;
    assert_eq!(relay.hits().len(), 2);
    assert_eq!(crash.queued_reports(), 0);
}

#[tokio::test]
async fn rejected_reports_are_dropped_not_retried() {
    for status in [StatusCode::BAD_REQUEST, StatusCode::PAYLOAD_TOO_LARGE] {
        let relay = relay(vec![status], json!({"error": "rejected"})).await;
        let clock = Arc::new(FixedClock::new(now()));
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let cfg = config(
            &test_db,
            &[
                ("CRASH_REPORTING_ENABLED", "true"),
                ("METADATA_RELAY_URL", &relay.url),
            ],
        )
        .await;
        let crash = reporter(&test_db, cfg, clock);
        crash.report_event(&sample_error());
        crash.process_all().await;

        assert_eq!(relay.hits().len(), 1);
        assert_eq!(crash.queued_reports(), 0, "{status}");
    }
}

#[tokio::test]
async fn queue_discards_after_max_retries() {
    let relay = relay(vec![StatusCode::SERVICE_UNAVAILABLE], json!({})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    let queue_config = QueueConfig {
        initial_retry_delay: Duration::from_secs(1),
        max_retry_delay: Duration::from_secs(4),
        max_retries: 2,
        max_retry_duration: Duration::from_hours(1),
        process_interval: Duration::from_secs(30),
    };
    let crash =
        CrashReporter::with_queue_config(cfg, test_db.db().clone(), clock.clone(), queue_config);
    crash.report_event(&sample_error());
    crash.process_all().await;
    assert_eq!(crash.list_queued_reports()[0].retries, 1);

    // The second failure reaches max_retries (2) and drops the entry.
    clock.advance(TimeDelta::seconds(10));
    crash.process_all().await;
    assert_eq!(relay.hits().len(), 2);
    assert_eq!(crash.queued_reports(), 0);
}

#[tokio::test]
async fn error_reporter_forwards_to_relay_when_enabled() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "report-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    let system = System::new(test_db.db().clone(), clock.clone());
    let crash = Arc::new(CrashReporter::new(cfg, test_db.db().clone(), clock));
    let error_reporter =
        SystemErrorReporter::new(system.clone()).with_crash_reporter(crash.clone());

    error_reporter.report(sample_error());
    crash.process_all().await;
    assert_eq!(relay.hits().len(), 1);

    let mut total = 0;
    for _ in 0..100 {
        total = system
            .list_errors(&mydia_system::errors::ErrorFilter::default())
            .await
            .unwrap()
            .total;
        if total == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(total, 1, "local ErrorTracker always stores the report");
}

#[tokio::test]
async fn stats_count_tracked_errors_and_queue() {
    let relay = relay(vec![StatusCode::CREATED], json!({"id": "report-1"})).await;
    let clock = Arc::new(FixedClock::new(now()));
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let system = System::new(test_db.db().clone(), clock.clone());
    for reason in ["first", "second"] {
        system
            .record_error(NewErrorOccurrence {
                kind: "RuntimeError".to_owned(),
                reason: reason.to_owned(),
                source_line: format!("lib/{reason}.rs:1"),
                source_function: format!("Mydia.{reason}/0"),
                fingerprint: format!("fp-{reason}"),
                context: json!({}),
                stacktrace: json!({}),
                breadcrumbs: vec![],
            })
            .await
            .unwrap();
    }
    let cfg = config(
        &test_db,
        &[
            ("CRASH_REPORTING_ENABLED", "true"),
            ("METADATA_RELAY_URL", &relay.url),
        ],
    )
    .await;
    let crash = reporter(&test_db, cfg, clock);
    let stats = crash.stats().await;
    assert_eq!(
        stats,
        CrashStats {
            enabled: true,
            queued_reports: 0,
            tracked_errors: 2,
            metadata_relay_url: relay.url.clone(),
        }
    );
}

#[tokio::test]
async fn crash_report_payload_serializes_for_the_relay() {
    let report = CrashReport {
        error_type: "RuntimeError".to_owned(),
        error_message: "boom".to_owned(),
        ..CrashReport::default()
    };
    let value = serde_json::to_value(&report).unwrap();
    assert_eq!(value["error_type"], "RuntimeError");
    assert_eq!(value["stacktrace"], json!([]));
}
