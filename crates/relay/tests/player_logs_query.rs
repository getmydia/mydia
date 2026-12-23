//! `PlayerLogs.Query` (`query_test.exs`), `PlayerLogs.sweep` (`sweep_test.exs`)
//! and `LogsRawController.source/1`.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::types::UtcSeconds;
use mydia_relay::db::entities::{player_log_chunks, player_log_devices, player_log_reports};
use mydia_relay::player_logs::ingest::{Batch, Meta, Record};
use mydia_relay::player_logs::query::{self, Query, QueryError};
use mydia_relay::player_logs::{Ingested, PlayerLogs, Store};
use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Value, json};
use support::TestRelay;

const DEVICE_ID: &str = "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f";
/// 2026-09-22 14:03:12.345 UTC.
const NOW: i64 = 1_790_085_792_345;
/// `@sweep_batch`.
const SWEEP_BATCH: usize = 500;

fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn parse(pairs: &[(&str, &str)]) -> Result<Query, QueryError> {
    Query::parse(&params(pairs), NOW)
}

fn invalid(result: Result<Query, QueryError>) -> String {
    match result {
        Err(QueryError::Invalid(message)) => message,
        other => panic!("expected an invalid query, got {other:?}"),
    }
}

// ---- query_test.exs ----

#[test]
fn query_test__a_device_query_defaults_to_the_last_hour() {
    let q = parse(&[("device", "Work MacBook")]).unwrap();
    assert_eq!(q.device.as_deref(), Some("Work MacBook"));
    assert_eq!(q.code, None);
    assert_eq!(q.until_ms, None);
    assert_eq!(q.since_ms, Some(NOW - 3_600_000));
}

#[test]
fn query_test__a_code_query_has_no_default_window_and_is_upcased() {
    let q = parse(&[("code", "log-7k2qx9")]).unwrap();
    assert_eq!(q.code.as_deref(), Some("LOG-7K2QX9"));
    assert_eq!(q.device, None);
    assert_eq!(q.since_ms, None);
}

#[test]
fn query_test__reads_durations_and_iso_8601_times() {
    let t = |v| query::time(Some(v), NOW).unwrap();
    assert_eq!(t("30s"), Some(NOW - 30_000));
    assert_eq!(t("30m"), Some(NOW - 1_800_000));
    assert_eq!(t("2h"), Some(NOW - 7_200_000));
    assert_eq!(t("3d"), Some(NOW - 259_200_000));
    assert_eq!(t("2026-09-22T14:03:12.345Z"), Some(NOW));
    assert_eq!(query::time(None, NOW).unwrap(), None);
    // More ISO 8601 shapes `DateTime.from_iso8601/1` takes.
    assert_eq!(t("2026-09-22 16:03:12.345+02:00"), Some(NOW));
    assert_eq!(t("2026-09-22T16:03:12.345+0200"), Some(NOW));
    assert_eq!(t("2026-09-22T14:03:12,345Z"), Some(NOW));
    assert!(query::time(Some("2026-09-22T14:03:12"), NOW).is_err());
    assert!(query::time(Some("2026-09-22"), NOW).is_err());
}

#[test]
fn query_test__rejects_a_missing_target_an_unreadable_time_and_an_unknown_level() {
    assert_eq!(
        invalid(parse(&[])),
        "Pass device=<id or name> or code=<LOG-...>"
    );
    let message = invalid(parse(&[("device", "x"), ("since", "yesterday")]));
    assert!(message.contains("yesterday"), "{message}");
    assert_eq!(
        message,
        "Could not read \"yesterday\" as a duration (30m, 2h, 3d) or an ISO 8601 time"
    );
    assert_eq!(
        invalid(parse(&[("device", "x"), ("level", "loud")])),
        "level must be debug, info, warn or error"
    );
}

#[test]
fn query_test__splits_tags_on_commas() {
    let q = parse(&[("device", "x"), ("tag", "P2P, iroh::magicsock")]).unwrap();
    assert_eq!(q.tags, ["P2P", "iroh::magicsock"]);
    let q = parse(&[("device", "x"), ("tag", " ,a,, b ,")]).unwrap();
    assert_eq!(q.tags, ["a", "b"]);
}

#[test]
fn query_test__matches_applies_every_filter() {
    let q = parse(&[
        ("device", "x"),
        ("since", "1h"),
        ("level", "warn"),
        ("tag", "P2P"),
        ("session", "a3f09c1e"),
        ("grep", "LOST"),
    ])
    .unwrap();
    let record = json!({
        "t": NOW - 1_000,
        "l": "warn",
        "tag": "P2P",
        "msg": "path lost",
        "sid": "a3f09c1e"
    });
    let with = |key: &str, value: Value| {
        let mut r = record.clone();
        r[key] = value;
        r
    };
    assert!(q.matches(Some(&record)));
    assert!(q.matches(Some(&with("l", json!("error")))));
    assert!(!q.matches(Some(&with("t", json!(NOW - 7_200_000)))));
    assert!(!q.matches(Some(&with("l", json!("info")))));
    assert!(!q.matches(Some(&with("tag", json!("Auth")))));
    assert!(!q.matches(Some(&with("sid", json!("other")))));
    assert!(!q.matches(Some(&with("msg", json!("path found")))));
    assert!(!q.matches(None));
    // `is_integer(t)` and `is_binary(msg)`.
    assert!(!q.matches(Some(&with("t", json!(1.5)))));
    assert!(!q.matches(Some(&with("msg", json!(7)))));
}

#[test]
fn query_test__formats_a_record_like_journalctl() {
    let record = json!({
        "t": NOW, "l": "warn", "tag": "P2P", "msg": "path lost", "sid": "a3f09c1e"
    });
    assert_eq!(
        query::format_line(&record),
        "2026-09-22 14:03:12.345 WARN  [P2P] sid=a3f09c1e path lost\n"
    );
    let record = json!({"t": 5, "l": "error", "tag": "A", "msg": "m"});
    assert_eq!(
        query::format_line(&record),
        "1970-01-01 00:00:00.005 ERROR [A] sid=- m\n"
    );
    // Out of `DateTime.from_unix/2`'s range: the bare integer.
    let record = json!({"t": 253_402_300_800_000_i64, "l": "info", "tag": "A", "msg": "m"});
    assert_eq!(
        query::format_line(&record),
        "253402300800000 INFO  [A] sid=- m\n"
    );
}

// ---- builders (test/support/player_logs_helpers.ex) ----

fn meta(kind: &str) -> Meta {
    Meta {
        device_id: DEVICE_ID.to_owned(),
        kind: kind.to_owned(),
        report: None,
        device_name: Some("Work MacBook".to_owned()),
        platform: Some("macos".to_owned()),
        os_version: Some("macOS 15.6".to_owned()),
        app_version: Some("0.15.0".to_owned()),
        build: Some("150".to_owned()),
        note: None,
    }
}

fn batch_at(kind: &str, t: i64) -> Batch {
    let map = json!({"t": t, "l": "info", "tag": "PlaybackController",
        "msg": "Opened the stream", "sid": "a3f09c1e", "src": "dart"});
    Batch {
        meta: meta(kind),
        records: vec![Record {
            t,
            sid: Some("a3f09c1e".to_owned()),
            line: serde_json::to_string(&map).unwrap(),
        }],
        size: 1_000,
        dropped: 0,
    }
}

fn batch(kind: &str) -> Batch {
    batch_at(kind, Utc::now().timestamp_millis())
}

fn logs(relay: &TestRelay) -> PlayerLogs {
    PlayerLogs::from_state(&relay.state)
}

fn with_max(relay: &TestRelay, max_bytes: u64) -> PlayerLogs {
    PlayerLogs::new(
        relay.state.db.clone(),
        Store::from_config(&relay.state.config),
        max_bytes,
        Arc::clone(&relay.state.clock),
    )
}

async fn stream(logs: &PlayerLogs) {
    assert_eq!(
        logs.ingest(&batch("stream"), Utc::now()).await.unwrap(),
        Ingested::Stream
    );
}

async fn report(logs: &PlayerLogs) -> String {
    match logs.ingest(&batch("report"), Utc::now()).await.unwrap() {
        Ingested::Report(code) => code,
        Ingested::Stream => panic!("a report"),
    }
}

async fn chunks(relay: &TestRelay) -> Vec<player_log_chunks::Model> {
    player_log_chunks::Entity::find()
        .all(relay.state.db.conn())
        .await
        .unwrap()
}

fn days_ago(days: i64) -> UtcSeconds {
    UtcSeconds::new(Utc::now() - TimeDelta::days(days))
}

async fn backdate_chunks(relay: &TestRelay, kind: &str, days: i64) {
    player_log_chunks::Entity::update_many()
        .col_expr(
            player_log_chunks::Column::InsertedAt,
            Expr::value(days_ago(days)),
        )
        .filter(player_log_chunks::Column::Kind.eq(kind))
        .exec(relay.state.db.conn())
        .await
        .unwrap();
}

async fn backdate_report(relay: &TestRelay, code: &str, days: i64) {
    player_log_reports::Entity::update_many()
        .col_expr(
            player_log_reports::Column::InsertedAt,
            Expr::value(days_ago(days)),
        )
        .filter(player_log_reports::Column::Code.eq(code))
        .exec(relay.state.db.conn())
        .await
        .unwrap();
}

fn file_exists(relay: &TestRelay, chunk: &player_log_chunks::Model) -> bool {
    Store::from_config(&relay.state.config)
        .absolute(&chunk.path)
        .exists()
}

async fn insert_extra_chunks(
    relay: &TestRelay,
    kind: &str,
    code: Option<&str>,
    count: usize,
    inserted_at: UtcSeconds,
) {
    let rows = (1..=count).map(|i| player_log_chunks::ActiveModel {
        id: sea_orm::NotSet,
        device_id: Set(DEVICE_ID.to_owned()),
        kind: Set(kind.to_owned()),
        path: Set(match code {
            Some(code) => format!("reports/{code}/extra-{i}.ndjson.gz"),
            None => format!("stream/{DEVICE_ID}/extra-{i}.ndjson.gz"),
        }),
        first_t: Set(0),
        last_t: Set(0),
        line_count: Set(1),
        bytes: Set(10),
        sessions: Set("[]".to_owned()),
        report_code: Set(code.map(str::to_owned)),
        inserted_at: Set(inserted_at),
    });
    // One statement per row keeps the bound variables low.
    for row in rows {
        row.insert(relay.state.db.conn()).await.unwrap();
    }
}

fn touch_old(path: &std::path::Path, seconds_old: u64) {
    let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(seconds_old))
        .unwrap();
}

// ---- sweep_test.exs ----

#[tokio::test]
async fn sweep_test__deletes_stream_chunks_older_than_14_days_with_their_files() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    stream(&logs).await;
    let old = chunks(&relay).await.remove(0);
    backdate_chunks(&relay, "stream", 15).await;
    stream(&logs).await;

    logs.sweep(Utc::now()).await.unwrap();

    let remaining = chunks(&relay).await;
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].id, old.id);
    assert!(!file_exists(&relay, &old));
    assert!(file_exists(&relay, &remaining[0]));
}

#[tokio::test]
async fn sweep_test__keeps_a_reports_chunks_past_14_days_and_deletes_the_report_after_90() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let code = report(&logs).await;
    backdate_chunks(&relay, "report", 20).await;
    backdate_report(&relay, &code, 20).await;

    logs.sweep(Utc::now()).await.unwrap();
    assert_eq!(logs.chunks_for_report(&code).await.unwrap().len(), 1);

    backdate_report(&relay, &code, 91).await;
    let chunk = logs.chunks_for_report(&code).await.unwrap().remove(0);

    logs.sweep(Utc::now()).await.unwrap();

    assert!(logs.get_report(&code).await.unwrap().is_none());
    assert!(logs.chunks_for_report(&code).await.unwrap().is_empty());
    assert!(!file_exists(&relay, &chunk));
}

#[tokio::test]
async fn sweep_test__deletes_a_device_idle_for_90_days_once_it_has_no_chunks() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    stream(&logs).await;
    player_log_devices::Entity::update_many()
        .col_expr(
            player_log_devices::Column::LastSeenAt,
            Expr::value(days_ago(91)),
        )
        .exec(relay.state.db.conn())
        .await
        .unwrap();

    logs.sweep(Utc::now()).await.unwrap();
    assert!(
        logs.get_device(DEVICE_ID).await.unwrap().is_some(),
        "a device with chunks stays"
    );

    player_log_chunks::Entity::delete_many()
        .exec(relay.state.db.conn())
        .await
        .unwrap();
    logs.sweep(Utc::now()).await.unwrap();
    assert!(logs.get_device(DEVICE_ID).await.unwrap().is_none());
}

#[tokio::test]
async fn sweep_test__removes_files_with_no_index_row_once_they_are_an_hour_old() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let store = logs.store();
    store
        .write("stream/orphan/2026-01-01/1-aaaaaaaa.ndjson.gz", b"{}\n")
        .unwrap();
    store
        .write("stream/orphan/2026-01-01/2-bbbbbbbb.ndjson.gz", b"{}\n")
        .unwrap();
    let old = store.absolute("stream/orphan/2026-01-01/1-aaaaaaaa.ndjson.gz");
    touch_old(&old, 7_200);

    logs.sweep(Utc::now()).await.unwrap();

    assert!(!old.exists());
    assert!(
        store
            .absolute("stream/orphan/2026-01-01/2-bbbbbbbb.ndjson.gz")
            .exists()
    );
}

#[tokio::test]
async fn sweep_removes_a_stale_tmp_file_but_not_a_fresh_one() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let dir = logs.store().root().join("stream/orphan/2026-01-01");
    std::fs::create_dir_all(&dir).unwrap();
    let stale = dir.join("1-aaaaaaaa.ndjson.gz.tmp");
    let fresh = dir.join("2-bbbbbbbb.ndjson.gz.tmp");
    std::fs::write(&stale, b"x").unwrap();
    std::fs::write(&fresh, b"x").unwrap();
    touch_old(&stale, 7_200);

    logs.sweep(Utc::now()).await.unwrap();

    assert!(!stale.exists());
    assert!(fresh.exists());
}

#[tokio::test]
async fn sweep_test__the_cap_evicts_the_oldest_stream_chunks_before_any_report_chunk() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    for _ in 0..3 {
        stream(&logs).await;
    }
    let code = report(&logs).await;
    let mut streams: Vec<_> = chunks(&relay)
        .await
        .into_iter()
        .filter(|c| c.kind == "stream")
        .collect();
    streams.sort_by_key(|c| c.id);
    let oldest = streams.remove(0);

    let max = u64::try_from(logs.total_bytes().await.unwrap() - 1).unwrap();
    let capped = with_max(&relay, max);
    capped.enforce_cap().await;

    let remaining = chunks(&relay).await;
    assert!(!remaining.iter().any(|c| c.id == oldest.id));
    assert!(
        remaining
            .iter()
            .any(|c| c.report_code.as_deref() == Some(&code))
    );
    #[expect(clippy::cast_precision_loss, reason = "test arithmetic")]
    let limit = max as f64 * 0.9;
    #[expect(clippy::cast_precision_loss, reason = "test arithmetic")]
    let total = capped.total_bytes().await.unwrap() as f64;
    assert!(total <= limit);
}

#[tokio::test]
async fn sweep_test__the_cap_reaches_report_chunks_once_no_stream_chunk_is_left() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let first = report(&logs).await;
    let second = report(&logs).await;

    let max = u64::try_from(logs.total_bytes().await.unwrap() - 1).unwrap();
    with_max(&relay, max).enforce_cap().await;

    assert!(logs.chunks_for_report(&first).await.unwrap().is_empty());
    assert_eq!(logs.chunks_for_report(&second).await.unwrap().len(), 1);
}

#[tokio::test]
async fn sweep_test__ingest_over_the_cap_stores_the_batch_and_then_applies_the_cap() {
    let relay = TestRelay::new().await;
    let capped = with_max(&relay, 1);

    assert_eq!(
        capped.ingest(&batch("stream"), Utc::now()).await.unwrap(),
        Ingested::Stream
    );
    assert!(chunks(&relay).await.is_empty());
}

#[tokio::test]
async fn sweep_test__expired_report_chunks_past_the_per_batch_cap_are_all_deleted_in_a_single_sweep()
 {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let code = report(&logs).await;
    insert_extra_chunks(
        &relay,
        "report",
        Some(&code),
        SWEEP_BATCH + 10,
        UtcSeconds::new(Utc::now()),
    )
    .await;
    backdate_report(&relay, &code, 91).await;
    assert_eq!(
        logs.chunks_for_report(&code).await.unwrap().len(),
        SWEEP_BATCH + 11
    );

    logs.sweep(Utc::now()).await.unwrap();

    assert!(logs.chunks_for_report(&code).await.unwrap().is_empty());
    assert!(logs.get_report(&code).await.unwrap().is_none());
}

#[tokio::test]
async fn sweep_test__expired_stream_chunks_past_the_per_batch_cap_are_all_deleted_in_a_single_sweep()
 {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let count = SWEEP_BATCH + 50;
    insert_extra_chunks(&relay, "stream", None, count, days_ago(15)).await;
    assert_eq!(chunks(&relay).await.len(), count);

    logs.sweep(Utc::now()).await.unwrap();

    assert!(chunks(&relay).await.is_empty());
}

#[tokio::test]
async fn sweep_test__orphan_removal_is_capped_per_sweep_converging_to_zero_across_repeated_sweeps()
{
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let extra = SWEEP_BATCH + 5;
    for i in 1..=extra {
        let path = format!("stream/orphan-batch/2026-01-01/{i}-filler.ndjson.gz");
        logs.store().write(&path, b"{}\n").unwrap();
        touch_old(&logs.store().absolute(&path), 7_200);
    }
    let orphan_count = || {
        std::fs::read_dir(logs.store().root().join("stream/orphan-batch/2026-01-01"))
            .unwrap()
            .count()
    };
    assert_eq!(orphan_count(), extra);

    logs.sweep(Utc::now()).await.unwrap();
    let after_first = orphan_count();
    assert!(after_first > 0 && after_first < extra, "{after_first}");

    logs.sweep(Utc::now()).await.unwrap();
    assert_eq!(orphan_count(), 0);
}

// ---- the job and LogsRawController.source/1 ----

#[tokio::test]
async fn register_jobs_schedules_the_player_logs_sweeper() {
    let relay = TestRelay::new().await;
    let mut jobs = mydia_relay::jobs::Jobs::new();
    mydia_relay::register_jobs(&relay.state, &mut jobs);
    assert!(
        jobs.names().contains(&"player_logs_sweeper"),
        "{:?}",
        jobs.names()
    );
    jobs.shutdown().await;
}

#[tokio::test]
async fn sweep_uses_the_given_time_for_retention() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    stream(&logs).await;
    let clock = FixedClock::new(Utc::now() + TimeDelta::days(15));
    logs.sweep(clock.now()).await.unwrap();
    assert!(chunks(&relay).await.is_empty());
}

fn at(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).unwrap()
}

#[tokio::test]
async fn source_for_a_device_resolves_by_id_or_name_and_lists_chunks_in_the_window() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    for t in [NOW - 7_200_000, NOW - 1_000, NOW - 500] {
        logs.ingest(&batch_at("stream", t), at(NOW)).await.unwrap();
    }
    let by_name = Query::parse(&params(&[("device", "work macbook")]), NOW).unwrap();
    let (header, refs) = query::source(&logs, &by_name).await.unwrap();
    assert_eq!(
        header,
        format!("# device Work MacBook ({DEVICE_ID}) macos 0.15.0\n")
    );
    assert_eq!(refs.len(), 2);
    assert!(refs[0].first_t <= refs[1].first_t);

    let by_id = Query::parse(
        &params(&[("device", &DEVICE_ID.to_uppercase()), ("since", "3h")]),
        NOW,
    )
    .unwrap();
    let (_, refs) = query::source(&logs, &by_id).await.unwrap();
    assert_eq!(refs.len(), 3);

    let q = Query::parse(&params(&[("device", "nobody")]), NOW).unwrap();
    assert!(matches!(
        query::source(&logs, &q).await,
        Err(QueryError::NotFound)
    ));
}

#[tokio::test]
async fn source_for_two_devices_with_one_name_is_ambiguous() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    logs.ingest(&batch_at("stream", NOW), at(NOW))
        .await
        .unwrap();
    let mut other = batch_at("stream", NOW);
    other.meta.device_id = "7f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f".to_owned();
    logs.ingest(&other, at(NOW)).await.unwrap();
    let q = Query::parse(&params(&[("device", "WORK MACBOOK")]), NOW).unwrap();
    match query::source(&logs, &q).await {
        Err(QueryError::Ambiguous(devices)) => assert_eq!(devices.len(), 2),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn source_for_a_report_has_the_header_with_note_and_every_chunk() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let mut b = batch_at("report", NOW);
    b.meta.note = Some("it froze".to_owned());
    let Ingested::Report(code) = logs.ingest(&b, at(NOW)).await.unwrap() else {
        panic!("a report");
    };
    let report = logs.get_report(&code).await.unwrap().unwrap();
    let q = Query::parse(&params(&[("code", &code.to_lowercase())]), NOW).unwrap();
    let (header, refs) = query::source(&logs, &q).await.unwrap();
    assert_eq!(
        header,
        format!(
            "# report {code} from Work MacBook ({DEVICE_ID}) macos 0.15.0 at {} note: it froze\n",
            report.inserted_at.get().format("%Y-%m-%dT%H:%M:%SZ")
        )
    );
    assert_eq!(refs.len(), 1);

    let q = Query::parse(&params(&[("code", "LOG-NOPE")]), NOW).unwrap();
    assert!(matches!(
        query::source(&logs, &q).await,
        Err(QueryError::NotFound)
    ));
}
