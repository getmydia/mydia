//! Player log ingestion (`POST /player-logs`, `PlayerLogs.ingest`,
//! `Ingest.decode`, `Store`, `ReportBudget`) and `IngestRejection`.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code"
)]

use crate::support;

use std::future::Future;
use std::io::{Read as _, Write as _};
use std::net::IpAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, NaiveDate, TimeZone as _, Utc};
use mydia_db::types::{DbDate, UtcSeconds};
use mydia_relay::db::entities::{player_log_chunks, player_log_devices, player_log_reports};
use mydia_relay::ingest_rejection::{self, Caller, Detail, Reason};
use mydia_relay::ops::body::BodyParams;
use mydia_relay::player_logs::ingest::{self, Batch, DecodeError, Meta, Record};
use mydia_relay::player_logs::{
    DAILY_QUOTA_BYTES, IngestError, Ingested, PlayerLogs, ReportBudget, Store,
    seconds_until_midnight,
};
use sea_orm::sea_query::Expr;
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

const DEVICE_ID: &str = "6f1c2a4e-9b3d-4c1e-8a2f-0d5e7b9c1a3f";
/// 2026-09-22 14:03:12.345 UTC.
const T: i64 = 1_790_085_792_345;
const LIMIT: usize = 8 * 1024 * 1024;
const LOCALHOST: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

// ---- builders (test/support/player_logs_helpers.ex) ----

fn merge(mut base: Value, overrides: Value) -> Value {
    let (Value::Object(base_map), Value::Object(extra)) = (&mut base, overrides) else {
        panic!("objects expected");
    };
    for (k, v) in extra {
        base_map.insert(k, v);
    }
    base
}

fn meta_map(overrides: Value) -> Value {
    merge(
        json!({
            "type": "meta",
            "kind": "stream",
            "device_id": DEVICE_ID,
            "device_name": "Work MacBook",
            "platform": "macos",
            "os_version": "macOS 15.6",
            "app_version": "0.15.0",
            "build": "150",
            "report": null,
            "note": null
        }),
        overrides,
    )
}

fn record_map(overrides: Value) -> Value {
    merge(
        json!({
            "t": T,
            "l": "info",
            "tag": "PlaybackController",
            "msg": "Opened the stream",
            "sid": "a3f09c1e",
            "src": "dart"
        }),
        overrides,
    )
}

fn without(mut value: Value, key: &str) -> Value {
    value.as_object_mut().unwrap().remove(key);
    value
}

/// A line of a body: a map JSON-encoded, or a raw string.
enum Line {
    Map(Value),
    Raw(&'static str),
}

fn m(value: Value) -> Line {
    Line::Map(value)
}

fn text(lines: &[Line]) -> Vec<u8> {
    let joined: Vec<String> = lines
        .iter()
        .map(|line| match line {
            Line::Map(value) => serde_json::to_string(value).unwrap(),
            Line::Raw(raw) => (*raw).to_owned(),
        })
        .collect();
    format!("{}\n", joined.join("\n")).into_bytes()
}

fn erl_gzip(data: &[u8]) -> Vec<u8> {
    mydia_relay::player_logs::store::gzip(data).unwrap()
}

fn gz_body(lines: &[Line]) -> Vec<u8> {
    erl_gzip(&text(lines))
}

fn decompressed_size(lines: &[Line]) -> usize {
    text(lines).len()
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

/// `batch/1`: a decoded batch, as `Ingest.decode/2` would return it.
fn batch(meta: Meta, records: &[Value], size: u64) -> Batch {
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
        size,
        dropped: 0,
    }
}

fn default_batch() -> Batch {
    batch(meta(|_| {}), &[record_map(json!({}))], 1_000)
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn decode(body: &[u8]) -> Result<Batch, DecodeError> {
    ingest::decode(body, LIMIT, now_ms())
}

async fn post_logs(relay: &TestRelay, body: Vec<u8>) -> TestResponse {
    relay
        .request(
            Request::post("/player-logs")
                .header("content-type", "application/x-ndjson")
                .header("content-encoding", "gzip")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn exhaust(relay: &TestRelay, key: &str, limit: u32) {
    for _ in 0..limit {
        let _ = relay
            .state
            .rate_limiter
            .check(key, limit, Duration::from_mins(1));
    }
}

fn logs(relay: &TestRelay) -> PlayerLogs {
    PlayerLogs::from_state(&relay.state)
}

async fn all_chunks(relay: &TestRelay) -> Vec<player_log_chunks::Model> {
    player_log_chunks::Entity::find()
        .all(relay.state.db.conn())
        .await
        .unwrap()
}

async fn device(relay: &TestRelay, id: &str) -> player_log_devices::Model {
    player_log_devices::Entity::find_by_id(id.to_owned())
        .one(relay.state.db.conn())
        .await
        .unwrap()
        .expect("a device row")
}

async fn insert_device(relay: &TestRelay, id: &str, bytes_today: i64, now: DateTime<Utc>) {
    player_log_devices::ActiveModel {
        device_id: Set(id.to_owned()),
        name: Set(None),
        platform: Set(None),
        os_version: Set(None),
        app_version: Set(None),
        first_seen_at: Set(UtcSeconds::new(now)),
        last_seen_at: Set(UtcSeconds::new(now)),
        bytes_today: Set(bytes_today),
        bytes_day: Set(Some(DbDate(now.date_naive()))),
    }
    .insert(relay.state.db.conn())
    .await
    .unwrap();
}

fn uuid() -> String {
    let b: [u8; 16] = rand::random();
    let hex: String = b
        .iter()
        .fold(String::new(), |acc, x| acc + &format!("{x:02x}"));
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn retry_after(resp: &TestResponse) -> u64 {
    resp.headers
        .get("retry-after")
        .expect("retry-after")
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

fn is_report_code(code: &str) -> bool {
    ingest::valid_report_code(code)
}

fn gunzip_file(path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_end(&mut out)
        .unwrap();
    out
}

async fn budget_relay(budget: usize) -> TestRelay {
    TestRelay::with_env(&[("PLAYER_LOGS_REPORT_BUDGET_BYTES", &budget.to_string())]).await
}

// ---- player_logs/handler_test.exs ----

#[tokio::test]
async fn handler_test__a_stream_batch_is_stored_and_answered_with_204() {
    let relay = TestRelay::new().await;
    let resp = post_logs(
        &relay,
        gz_body(&[m(meta_map(json!({}))), m(record_map(json!({})))]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
    assert!(resp.body.is_empty());
    let chunks = all_chunks(&relay).await;
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].kind, "stream");
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_player_logs_batches_total{kind=\"stream\"} 1")
    );
}

#[tokio::test]
async fn handler_test__a_report_is_answered_with_201_and_its_code() {
    let relay = TestRelay::new().await;
    let resp = post_logs(
        &relay,
        gz_body(&[
            m(meta_map(json!({"kind": "report", "note": "Audio drifts"}))),
            m(record_map(json!({}))),
        ]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::CREATED);
    assert_eq!(
        resp.headers.get("content-type").unwrap(),
        "application/json; charset=utf-8"
    );
    let code = resp.json()["code"].as_str().unwrap().to_owned();
    assert!(is_report_code(&code), "{code}");
    assert_eq!(resp.text(), format!(r#"{{"code":"{code}"}}"#));
}

#[tokio::test]
async fn handler_test__a_body_over_1_mb_compressed_is_413() {
    let relay = TestRelay::new().await;
    let body: Vec<u8> = (0..1_048_577).map(|_| rand::random::<u8>()).collect();
    let resp = post_logs(&relay, body).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(resp.text(), r#"{"error":"Body too large"}"#);
}

#[tokio::test]
async fn handler_test__a_body_that_inflates_past_8_mb_is_413() {
    let relay = TestRelay::new().await;
    let resp = post_logs(&relay, erl_gzip(&vec![b'a'; 9 * 1024 * 1024])).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn handler_test__a_bad_meta_line_bad_gzip_or_no_records_is_400() {
    let relay = TestRelay::new().await;
    let resp = post_logs(
        &relay,
        gz_body(&[m(record_map(json!({}))), m(record_map(json!({})))]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"The first line must be a valid meta object"}"#
    );
    let resp = post_logs(&relay, b"not gzip".to_vec()).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.text(),
        r#"{"error":"The body must be gzipped NDJSON"}"#
    );
    let resp = post_logs(
        &relay,
        gz_body(&[m(meta_map(json!({}))), Line::Raw("garbage")]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), r#"{"error":"No valid log records"}"#);
}

#[tokio::test]
async fn handler_test__an_unknown_report_code_is_400() {
    let relay = TestRelay::new().await;
    let body = gz_body(&[
        m(meta_map(json!({"kind": "report", "report": "LOG-000000"}))),
        m(record_map(json!({}))),
    ]);
    let resp = post_logs(&relay, body).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), r#"{"error":"Unknown or expired report code"}"#);
}

#[tokio::test]
async fn handler_test__each_device_gets_30_batches_a_minute() {
    let relay = TestRelay::new().await;
    exhaust(&relay, &format!("player_logs:device:{DEVICE_ID}"), 30);
    let resp = post_logs(
        &relay,
        gz_body(&[m(meta_map(json!({}))), m(record_map(json!({})))]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.headers.get("retry-after").unwrap(), "60");
    assert_eq!(resp.text(), r#"{"error":"Too many requests"}"#);
}

#[tokio::test]
async fn handler_test__each_address_gets_120_batches_a_minute_before_anything_is_decompressed() {
    let relay = TestRelay::new().await;
    exhaust(&relay, "player_logs:ip:127.0.0.1", 120);
    let resp = post_logs(&relay, b"not even gzip".to_vec()).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.headers.get("retry-after").unwrap(), "60");
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_player_logs_rejected_total{reason=\"rate_limited\"} 1")
    );
}

#[tokio::test]
async fn handler_test__the_daily_quota_answers_429_with_retry_after_until_midnight_utc() {
    let relay = TestRelay::new().await;
    insert_device(&relay, DEVICE_ID, DAILY_QUOTA_BYTES, Utc::now()).await;
    let resp = post_logs(
        &relay,
        gz_body(&[m(meta_map(json!({}))), m(record_map(json!({})))]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert!((1..=86_400).contains(&retry_after(&resp)));
    assert_eq!(resp.text(), r#"{"error":"Daily log quota reached"}"#);
}

#[tokio::test]
async fn handler_test__a_report_over_the_per_address_daily_budget_is_rejected_with_429_and_retry_after()
 {
    let lines = [
        m(meta_map(json!({"kind": "report"}))),
        m(record_map(json!({}))),
    ];
    let relay = budget_relay(decompressed_size(&lines) - 1).await;
    let resp = post_logs(&relay, gz_body(&lines)).await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert!((1..=86_400).contains(&retry_after(&resp)));
    assert!(relay.state.metrics.render().contains(
        "metadata_relay_player_logs_rejected_total{reason=\"report_budget_exceeded\"} 1"
    ));
}

#[tokio::test]
async fn handler_test__the_report_budget_is_shared_across_devices_behind_the_same_address() {
    let lines = [
        m(meta_map(json!({"kind": "report"}))),
        m(record_map(json!({}))),
    ];
    let relay = budget_relay(decompressed_size(&lines) + 10).await;
    assert_eq!(
        post_logs(&relay, gz_body(&lines)).await.status,
        StatusCode::CREATED
    );
    let other = [
        m(meta_map(json!({"kind": "report", "device_id": uuid()}))),
        m(record_map(json!({}))),
    ];
    let second = post_logs(&relay, gz_body(&other)).await;
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
    assert!((1..=86_400).contains(&retry_after(&second)));
}

/// Elixir sets the budget to 0; `PLAYER_LOGS_REPORT_BUDGET_BYTES` only takes
/// a positive value, so 1 byte (no report fits) stands in for it.
#[tokio::test]
async fn handler_test__stream_batches_are_not_limited_by_the_report_budget() {
    let relay = budget_relay(1).await;
    let resp = post_logs(
        &relay,
        gz_body(&[m(meta_map(json!({}))), m(record_map(json!({})))]),
    )
    .await;
    assert_eq!(resp.status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn handler_test__a_batch_that_fails_validation_is_not_charged_against_the_report_budget() {
    let bad = [
        m(meta_map(json!({"kind": "report", "report": "LOG-000000"}))),
        m(record_map(json!({}))),
    ];
    let good = [
        m(meta_map(json!({"kind": "report"}))),
        m(record_map(json!({}))),
    ];
    let relay = budget_relay(decompressed_size(&bad).max(decompressed_size(&good)) + 5).await;
    assert_eq!(
        post_logs(&relay, gz_body(&bad)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_logs(&relay, gz_body(&good)).await.status,
        StatusCode::CREATED
    );
}

fn wide_report_lines(device_id: &str) -> Vec<Line> {
    let now = now_ms();
    let mut lines = vec![m(meta_map(
        json!({"kind": "report", "device_id": device_id}),
    ))];
    for i in 1..=8_000 {
        lines.push(m(record_map(json!({"t": now + i}))));
    }
    lines
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn handler_test__concurrent_report_uploads_never_jointly_exceed_the_remaining_budget() {
    let count = 10;
    let size = decompressed_size(&wide_report_lines(&uuid()));
    let relay = Arc::new(budget_relay(size * 2).await);
    let handles: Vec<_> = (0..count)
        .map(|_| {
            let relay = Arc::clone(&relay);
            let body = gz_body(&wide_report_lines(&uuid()));
            tokio::spawn(async move { post_logs(&relay, body).await.status })
        })
        .collect();
    let mut statuses = Vec::new();
    for handle in handles {
        statuses.push(handle.await.unwrap());
    }
    let accepted = statuses
        .iter()
        .filter(|s| **s == StatusCode::CREATED)
        .count();
    let rejected = statuses
        .iter()
        .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(accepted + rejected, count);
    assert_eq!(accepted, 2, "{statuses:?}");
}

#[tokio::test]
async fn handler_test__a_failed_ingest_releases_the_report_budget_reservation() {
    let lines = [
        m(meta_map(json!({"kind": "report", "report": "LOG-000000"}))),
        m(record_map(json!({}))),
    ];
    let relay = budget_relay(decompressed_size(&lines) + 100).await;
    assert_eq!(
        post_logs(&relay, gz_body(&lines)).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        relay.state.report_budget.entry(LOCALHOST),
        Some((Utc::now().date_naive(), 0))
    );
}

// ---- player_logs/ingest_test.exs ----

#[test]
fn ingest_test__decodes_the_meta_line_and_every_valid_record() {
    let batch = decode(&gz_body(&[
        m(meta_map(json!({}))),
        m(record_map(json!({}))),
    ]))
    .unwrap();
    assert_eq!(batch.meta.device_id, DEVICE_ID);
    assert_eq!(batch.meta.kind, "stream");
    assert_eq!(batch.meta.device_name.as_deref(), Some("Work MacBook"));
    assert_eq!(batch.meta.report, None);
    assert_eq!(batch.dropped, 0);
    assert_eq!(batch.records.len(), 1);
    let record = &batch.records[0];
    assert_eq!(record.t, T);
    assert_eq!(record.sid.as_deref(), Some("a3f09c1e"));
    assert_eq!(
        serde_json::from_str::<Value>(&record.line).unwrap(),
        record_map(json!({}))
    );
    assert!(batch.size > 0);
}

#[test]
fn ingest_test__drops_records_that_do_not_validate_and_counts_them() {
    let lines = [
        m(meta_map(json!({}))),
        m(record_map(json!({}))),
        Line::Raw("not json"),
        m(record_map(json!({"l": "loud"}))),
        m(record_map(json!({"t": "yesterday"}))),
        m(without(record_map(json!({})), "msg")),
    ];
    let batch = decode(&gz_body(&lines)).unwrap();
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.dropped, 4);
}

#[test]
fn ingest_test__drops_records_whose_t_is_outside_the_sane_epoch_millisecond_range() {
    let min_t_ms = Utc
        .with_ymd_and_hms(2000, 1, 1, 0, 0, 0)
        .unwrap()
        .timestamp_millis();
    let lines = [
        m(meta_map(json!({}))),
        m(record_map(json!({"t": min_t_ms - 1}))),
        m(record_map(json!({"t": min_t_ms}))),
        m(record_map(json!({"t": now_ms() + 2 * 86_400_000}))),
    ];
    let batch = decode(&gz_body(&lines)).unwrap();
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.dropped, 2);
    assert_eq!(batch.records[0].t, min_t_ms);
}

#[test]
fn ingest_test__fills_in_defaults_and_caps_long_fields() {
    let raw = without(
        record_map(json!({
            "msg": "x".repeat(9000),
            "src": "cobol",
            "sid": "s".repeat(40)
        })),
        "tag",
    );
    let batch = decode(&gz_body(&[m(meta_map(json!({}))), m(raw)])).unwrap();
    let decoded: Value = serde_json::from_str(&batch.records[0].line).unwrap();
    assert_eq!(decoded["tag"], "app");
    assert_eq!(decoded["src"], "dart");
    assert_eq!(decoded["sid"].as_str().unwrap().chars().count(), 32);
    assert_eq!(
        decoded["msg"].as_str().unwrap(),
        format!("{}...[truncated]", "x".repeat(8192))
    );
}

#[test]
fn ingest_test__rejects_a_body_whose_meta_line_is_missing_or_malformed() {
    let bad_first_lines = [
        record_map(json!({})),
        meta_map(json!({"device_id": "not-a-uuid"})),
        meta_map(json!({"kind": "live"})),
        meta_map(json!({"report": "LOG-0000I0"})),
        meta_map(json!({"type": "log"})),
    ];
    for first in bad_first_lines {
        assert_eq!(
            decode(&gz_body(&[m(first.clone()), m(record_map(json!({})))])),
            Err(DecodeError::InvalidMeta),
            "{first}"
        );
    }
}

#[test]
fn ingest_test__accepts_a_report_follow_up_code() {
    let body = gz_body(&[
        m(meta_map(json!({"kind": "report", "report": "LOG-7K2QX9"}))),
        m(record_map(json!({}))),
    ]);
    let batch = decode(&body).unwrap();
    assert_eq!(batch.meta.kind, "report");
    assert_eq!(batch.meta.report.as_deref(), Some("LOG-7K2QX9"));
}

#[test]
fn ingest_test__rejects_a_body_with_no_valid_records() {
    assert_eq!(
        decode(&gz_body(&[m(meta_map(json!({}))), Line::Raw("garbage")])),
        Err(DecodeError::NoRecords)
    );
}

#[test]
fn ingest_test__rejects_a_body_that_is_not_gzip_or_is_truncated() {
    assert_eq!(decode(b"plain text"), Err(DecodeError::InvalidGzip));
    let gz = gz_body(&[m(meta_map(json!({}))), m(record_map(json!({})))]);
    assert_eq!(decode(&gz[..gz.len() - 8]), Err(DecodeError::InvalidGzip));
}

#[test]
fn ingest_test__stops_decompressing_past_the_limit() {
    let bomb = erl_gzip(&vec![b'a'; 20 * 1024 * 1024]);
    assert!(bomb.len() < 100_000);
    assert_eq!(decode(&bomb), Err(DecodeError::TooLarge));
}

// ---- player_logs/player_logs_test.exs ----

#[tokio::test]
async fn player_logs_test__a_stream_batch_becomes_one_gzipped_file_and_one_index_row() {
    let relay = TestRelay::new().await;
    let b = batch(
        meta(|_| {}),
        &[
            record_map(json!({"t": 1_000, "sid": "s1"})),
            record_map(json!({"t": 3_000, "sid": "s1"})),
            record_map(json!({"t": 2_000, "sid": "s2"})),
        ],
        1_000,
    );
    assert_eq!(
        logs(&relay).ingest(&b, Utc::now()).await,
        Ok(Ingested::Stream)
    );

    let chunks = all_chunks(&relay).await;
    assert_eq!(chunks.len(), 1);
    let chunk = &chunks[0];
    assert_eq!(chunk.kind, "stream");
    assert_eq!(chunk.device_id, DEVICE_ID);
    assert_eq!(
        (chunk.first_t, chunk.last_t, chunk.line_count),
        (1_000, 3_000, 3)
    );
    assert_eq!(chunk.report_code, None);
    assert!(chunk.path.starts_with(&format!("stream/{DEVICE_ID}/")));
    let store = Store::from_config(&relay.state.config);
    let size = std::fs::metadata(store.root().join(&chunk.path))
        .unwrap()
        .len();
    assert_eq!(u64::try_from(chunk.bytes).unwrap(), size);

    let stored: Vec<Value> = store
        .stream_lines(&chunk.path)
        .unwrap()
        .map(|line| serde_json::from_slice(&line.unwrap()).unwrap())
        .collect();
    let ts: Vec<i64> = stored.iter().map(|v| v["t"].as_i64().unwrap()).collect();
    assert_eq!(ts, [1_000, 3_000, 2_000]);

    // Elixir sorts by sid before comparing; the stored order is that too.
    assert_eq!(
        chunk.sessions,
        r#"[{"first":1000,"last":3000,"n":2,"sid":"s1"},{"first":2000,"last":2000,"n":1,"sid":"s2"}]"#
    );
}

#[tokio::test]
async fn player_logs_test__records_the_device_and_what_it_sent_today() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let mut b = default_batch();
    assert_eq!(logs.ingest(&b, Utc::now()).await, Ok(Ingested::Stream));
    b.size = 500;
    assert_eq!(logs.ingest(&b, Utc::now()).await, Ok(Ingested::Stream));

    let device = device(&relay, DEVICE_ID).await;
    assert_eq!(device.name.as_deref(), Some("Work MacBook"));
    assert_eq!(device.platform.as_deref(), Some("macos"));
    assert_eq!(device.app_version.as_deref(), Some("0.15.0"));
    assert_eq!(device.bytes_today, 1_500);
    assert_eq!(device.bytes_day, Some(DbDate(Utc::now().date_naive())));
}

#[tokio::test]
async fn player_logs_test__refuses_a_batch_past_the_daily_quota_until_the_next_utc_day() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let late = Utc.with_ymd_and_hms(2026, 9, 22, 23, 59, 0).unwrap();
    let mut b = default_batch();
    b.size = u64::try_from(DAILY_QUOTA_BYTES).unwrap() - 10;
    assert_eq!(logs.ingest(&b, late).await, Ok(Ingested::Stream));
    b.size = 11;
    assert_eq!(
        logs.ingest(&b, late).await,
        Err(IngestError::QuotaExceeded(60))
    );
    let next_day = Utc.with_ymd_and_hms(2026, 9, 23, 0, 0, 1).unwrap();
    assert_eq!(logs.ingest(&b, next_day).await, Ok(Ingested::Stream));
}

#[tokio::test]
async fn player_logs_test__a_report_gets_a_code_and_follow_ups_from_the_same_device_join_it() {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let first = batch(
        meta(|m| {
            m.kind = "report".into();
            m.note = Some("Stutters after seeking".into());
        }),
        &[record_map(json!({}))],
        1_000,
    );
    let Ok(Ingested::Report(code)) = logs.ingest(&first, Utc::now()).await else {
        panic!("expected a report");
    };
    assert!(is_report_code(&code));
    let follow_up = batch(
        meta(|m| {
            m.kind = "report".into();
            m.report = Some(code.clone());
            m.note = Some("ignored".into());
        }),
        &[record_map(json!({}))],
        1_000,
    );
    assert_eq!(
        logs.ingest(&follow_up, Utc::now()).await,
        Ok(Ingested::Report(code.clone()))
    );

    let report = logs.get_report(&code).await.unwrap().unwrap();
    assert_eq!(report.note.as_deref(), Some("Stutters after seeking"));
    assert_eq!(report.device_id, DEVICE_ID);

    let chunks = logs.chunks_for_report(&code).await.unwrap();
    assert_eq!(chunks.len(), 2);
    assert!(
        chunks
            .iter()
            .all(|c| c.path.starts_with(&format!("reports/{code}/")))
    );
    assert!(chunks.iter().all(|c| c.kind == "report"));
}

#[tokio::test]
async fn player_logs_test__a_follow_up_is_refused_from_another_device_after_ten_minutes_or_for_an_unknown_code()
 {
    let relay = TestRelay::new().await;
    let logs = logs(&relay);
    let report = |code: Option<String>, device: &str| {
        let device = device.to_owned();
        batch(
            meta(move |m| {
                m.kind = "report".into();
                m.report = code;
                m.device_id = device;
            }),
            &[record_map(json!({}))],
            1_000,
        )
    };
    let Ok(Ingested::Report(code)) = logs.ingest(&report(None, DEVICE_ID), Utc::now()).await else {
        panic!("expected a report");
    };
    let other = "0b7d3c2e-1a4f-4e6b-9c8d-2f3e4a5b6c7d";
    assert_eq!(
        logs.ingest(&report(Some(code.clone()), other), Utc::now())
            .await,
        Err(IngestError::UnknownReport)
    );

    let eleven_minutes_ago = Utc::now() - chrono::Duration::seconds(660);
    player_log_reports::Entity::update_many()
        .col_expr(
            player_log_reports::Column::InsertedAt,
            Expr::value(UtcSeconds::new(eleven_minutes_ago)),
        )
        .filter(player_log_reports::Column::Code.eq(code.clone()))
        .exec(relay.state.db.conn())
        .await
        .unwrap();
    assert_eq!(
        logs.ingest(&report(Some(code.clone()), DEVICE_ID), Utc::now())
            .await,
        Err(IngestError::UnknownReport)
    );
    assert_eq!(
        logs.ingest(&report(Some("LOG-000000".into()), DEVICE_ID), Utc::now())
            .await,
        Err(IngestError::UnknownReport)
    );
}

#[tokio::test]
async fn player_logs_test__a_failed_write_leaves_no_index_row_and_refunds_the_quota_charge() {
    let elsewhere = tempfile::tempdir().unwrap();
    let dir = elsewhere.path().join("player_logs");
    std::fs::write(&dir, "a file where the directory should be").unwrap();
    let relay = TestRelay::with_env(&[("PLAYER_LOGS_DIR", dir.to_str().unwrap())]).await;
    let result = logs(&relay).ingest(&default_batch(), Utc::now()).await;
    assert!(matches!(result, Err(IngestError::Storage(_))), "{result:?}");
    assert!(all_chunks(&relay).await.is_empty());
    assert_eq!(device(&relay, DEVICE_ID).await.bytes_today, 0);
}

fn wide_records(count: i64) -> Vec<Value> {
    (1..=count)
        .map(|i| record_map(json!({"t": 1_000 + i})))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn player_logs_test__two_concurrent_uploads_from_the_same_device_both_count_against_bytes_today()
 {
    let relay = TestRelay::new().await;
    let records = wide_records(2_000);
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let logs = logs(&relay);
            let b = batch(meta(|_| {}), &records, 300_000);
            tokio::spawn(async move { logs.ingest(&b, Utc::now()).await })
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.await.unwrap(), Ok(Ingested::Stream));
    }
    assert_eq!(device(&relay, DEVICE_ID).await.bytes_today, 600_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn player_logs_test__two_concurrent_first_uploads_from_a_brand_new_device_do_not_raise() {
    let relay = TestRelay::new().await;
    let id = uuid();
    let records = wide_records(2_000);
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let logs = logs(&relay);
            let id = id.clone();
            let b = batch(meta(move |m| m.device_id = id), &records, 1_000);
            tokio::spawn(async move { logs.ingest(&b, Utc::now()).await })
        })
        .collect();
    for handle in handles {
        assert_eq!(handle.await.unwrap(), Ok(Ingested::Stream));
    }
    assert_eq!(device(&relay, &id).await.bytes_today, 2_000);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn player_logs_test__several_uploads_racing_the_same_near_quota_device_never_push_it_over() {
    let relay = TestRelay::new().await;
    let id = uuid();
    let remaining = 100;
    let charge = 60;
    insert_device(&relay, &id, DAILY_QUOTA_BYTES - remaining, Utc::now()).await;
    let records = wide_records(2_000);
    let handles: Vec<_> = (0..5)
        .map(|_| {
            let logs = logs(&relay);
            let id = id.clone();
            let b = batch(meta(move |m| m.device_id = id), &records, charge);
            tokio::spawn(async move { logs.ingest(&b, Utc::now()).await })
        })
        .collect();
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.unwrap());
    }
    let successes = results
        .iter()
        .filter(|r| **r == Ok(Ingested::Stream))
        .count();
    let failures = results
        .iter()
        .filter(|r| matches!(r, Err(IngestError::QuotaExceeded(_))))
        .count();
    assert_eq!(successes + failures, 5);
    assert_eq!(successes, 1, "{results:?}");
    let bytes = device(&relay, &id).await.bytes_today;
    assert_eq!(
        bytes,
        DAILY_QUOTA_BYTES - remaining
            + i64::try_from(successes).unwrap() * i64::try_from(charge).unwrap()
    );
    assert!(bytes <= DAILY_QUOTA_BYTES);
}

// ---- ingest_rejection_test.exs (the parser-error cases; the other crash
// report cases are in tests/crashes.rs, the feedback ones in
// tests/feedback.rs) ----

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

async fn post_json(relay: &TestRelay, path: &str, body: impl Into<Vec<u8>>) -> TestResponse {
    let body = body.into();
    relay
        .request(
            Request::post(path)
                .header("content-type", "application/json")
                .header("user-agent", "probe/1.0")
                .header("cf-connecting-ip", "2001:db8::1")
                .header("content-length", body.len().to_string())
                .body(Body::from(body))
                .unwrap(),
        )
        .await
}

fn count(relay: &TestRelay, endpoint: &str, reason: &str) -> u64 {
    let prefix = format!(
        "metadata_relay_ingest_rejected_total{{endpoint=\"{endpoint}\",reason=\"{reason}\"}} "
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
async fn ingest_rejection_test__malformed_json_is_a_400_with_a_json_body_logged_and_counted_as_not_json()
 {
    let relay = TestRelay::new().await;
    let (resp, log) = capture_logs(post_json(&relay, "/crashes/report", "not json")).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json()["error"], "Invalid JSON");
    assert_eq!(count(&relay, "crash_reports", "not_json"), 1);
    assert!(log.contains("reason=not_json"), "{log}");
    assert!(log.contains(r#"user_agent="probe/1.0""#), "{log}");
    assert!(log.contains("[Ingest] rejected"), "{log}");
    assert!(log.contains(r#"cf_connecting_ip="2001:db8::1""#), "{log}");
    assert!(log.contains(r#"bytes="8""#), "{log}");
    assert!(!log.contains("source="), "{log}");
}

#[tokio::test]
async fn ingest_rejection_test__a_browser_asking_for_html_gets_a_400_page_not_a_500_and_is_counted()
{
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/crashes/report")
                .header("accept", "text/html,application/xhtml+xml")
                .header("content-type", "application/json")
                .body(Body::from("not json"))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&relay, "crash_reports", "not_json"), 1);
}

#[tokio::test]
async fn ingest_rejection_test__a_body_over_the_parsers_limit_is_a_413_counted_as_too_large() {
    let relay = TestRelay::new().await;
    let body = format!(r#"{{"error_message":"{}"}}"#, "a".repeat(8_000_001));
    let resp = post_json(&relay, "/crashes/report", body).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(resp.json()["error"], "Request body too large");
    assert_eq!(count(&relay, "crash_reports", "too_large"), 1);
}

#[tokio::test]
async fn ingest_rejection_test__a_malformed_json_body_on_another_route_is_counted_under_other() {
    let relay = TestRelay::new().await;
    let resp = post_json(&relay, "/api/v1/subtitles/search", "{oops").await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(count(&relay, "other", "not_json"), 1);
}

// `IngestRejection.record/4` itself, ahead of its callers (Tasks 19 and 20):
// the same expectations the validation cases of ingest_rejection_test.exs
// put on the log line.

fn headers(pairs: &[(&str, &str)]) -> axum::http::HeaderMap {
    let mut map = axum::http::HeaderMap::new();
    for (k, v) in pairs {
        map.insert(
            axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            axum::http::HeaderValue::from_str(v).unwrap(),
        );
    }
    map
}

#[tokio::test]
async fn ingest_rejection_record_logs_reason_caller_and_body_fields() {
    let relay = TestRelay::new().await;
    let h = headers(&[
        ("content-type", "application/json"),
        ("user-agent", "probe/1.0"),
        ("cf-connecting-ip", "2001:db8::1"),
        ("content-length", "52"),
    ]);
    let body = BodyParams(json!({"stacktrace": [], "source": "player", "version": "9.9.9"}));
    let caller = Caller {
        path: "/crashes/report",
        headers: &h,
        client_ip: LOCALHOST,
        body: Some(&body),
    };
    let errors = json!(["Missing required field: error_type"]);
    let ((), log) = capture_logs(async {
        ingest_rejection::record(
            &relay.state,
            &caller,
            Reason::Validation,
            400,
            Some(Detail::Term(&errors)),
        );
    })
    .await;
    assert_eq!(count(&relay, "crash_reports", "validation"), 1);
    for expected in [
        "[Ingest] rejected endpoint=crash_reports status=400 reason=validation path=\"/crashes/report\"",
        r#"detail=["Missing required field: error_type"]"#,
        r#"bytes="52""#,
        r#"content_type="application/json""#,
        r#"user_agent="probe/1.0""#,
        r#"cf_connecting_ip="2001:db8::1""#,
        r#"client_ip="127.0.0.1""#,
        r#"source="player""#,
        r#"version="9.9.9""#,
    ] {
        assert!(log.contains(expected), "{expected} in {log}");
    }
    assert!(log.contains("WARN"), "{log}");
}

#[test]
fn ingest_rejection_record_quotes_caller_chosen_values_on_one_line() {
    let h = axum::http::HeaderMap::new();
    let caller = Caller {
        path: "/crashes/report",
        headers: &h,
        client_ip: LOCALHOST,
        body: None,
    };
    let line = ingest_rejection::log_line(
        &caller,
        "crash_reports",
        Reason::Validation,
        400,
        Some(Detail::Text(
            "bad \"x\"\n[Ingest] rejected reason=store_failed",
        )),
    );
    assert!(!line.contains('\n'));
    let unquoted = regex::Regex::new(r#""(?:[^"\\]|\\.)*""#)
        .unwrap()
        .replace_all(&line, "\"\"");
    assert!(!unquoted.contains("store_failed"), "{line}");
    assert!(!line.contains("=nil"));
    assert!(!line.contains("user_agent="));
}

#[tokio::test]
async fn ingest_rejection_record_counts_rate_limited_without_logging() {
    let relay = TestRelay::new().await;
    let h = axum::http::HeaderMap::new();
    let caller = Caller {
        path: "/feedback",
        headers: &h,
        client_ip: LOCALHOST,
        body: None,
    };
    let ((), log) = capture_logs(async {
        ingest_rejection::record(&relay.state, &caller, Reason::RateLimited, 429, None);
        ingest_rejection::record(&relay.state, &caller, Reason::StoreFailed, 500, None);
    })
    .await;
    assert_eq!(count(&relay, "feedback", "rate_limited"), 1);
    assert_eq!(count(&relay, "feedback", "store_failed"), 1);
    assert!(!log.contains("reason=rate_limited"), "{log}");
    assert!(
        log.contains("ERROR") && log.contains("reason=store_failed"),
        "{log}"
    );
}

// ---- added checks ----

/// About 1 MB of gzip (under the 1 MiB body cap) that inflates to 1000 MiB
/// of zeros: 1000 copies of one sync-flushed deflate block of 1 MiB.
fn gzip_bomb() -> Vec<u8> {
    let mut compress = flate2::Compress::new(flate2::Compression::best(), false);
    let zeros = vec![0u8; 1024 * 1024];
    let mut block = Vec::with_capacity(4096);
    compress
        .compress_vec(&zeros, &mut block, flate2::FlushCompress::Full)
        .unwrap();
    assert_eq!(compress.total_in(), zeros.len() as u64);
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    for _ in 0..1000 {
        out.extend_from_slice(&block);
    }
    // A final empty block, then a trailer nothing reaches.
    out.extend_from_slice(&[0x03, 0x00]);
    out.extend_from_slice(&[0; 8]);
    out
}

#[tokio::test]
async fn gzip_bomb_is_rejected_within_limit() {
    let bomb = gzip_bomb();
    assert!(bomb.len() <= 1_048_576, "{}", bomb.len());

    // Decoding stops at the limit, never holding more than it.
    let mut out = Vec::new();
    assert_eq!(
        ingest::gunzip_into(&bomb, LIMIT, &mut out),
        Err(DecodeError::TooLarge)
    );
    assert!(out.len() <= LIMIT, "{}", out.len());
    assert!(out.len() > LIMIT - ingest::INFLATE_CHUNK, "{}", out.len());

    let relay = TestRelay::new().await;
    let resp = post_logs(&relay, bomb).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(resp.text(), r#"{"error":"Body too large"}"#);
}

#[tokio::test]
async fn files_land_where_elixir_puts_them() {
    let relay = TestRelay::new().await;
    let lines = [
        m(meta_map(json!({}))),
        m(record_map(json!({"t": T + 5}))),
        m(record_map(json!({"t": T, "sid": null}))),
    ];
    assert_eq!(
        post_logs(&relay, gz_body(&lines)).await.status,
        StatusCode::NO_CONTENT
    );
    let chunk = all_chunks(&relay).await.remove(0);
    let today = Utc::now().date_naive().format("%Y-%m-%d");
    let pattern = format!(r"^stream/{DEVICE_ID}/{today}/{T}-[0-9a-f]{{8}}\.ndjson\.gz$");
    assert!(
        regex::Regex::new(&pattern).unwrap().is_match(&chunk.path),
        "{}",
        chunk.path
    );
    let root = relay.dir.path().join("player_logs");
    let file = root.join(&chunk.path);
    assert!(!root.join(format!("{}.tmp", chunk.path)).exists());
    let stored = gunzip_file(&file);
    let expected = format!(
        "{}\n{}\n",
        r#"{"l":"info","msg":"Opened the stream","sid":"a3f09c1e","src":"dart","t":1790085792350,"tag":"PlaybackController"}"#,
        r#"{"l":"info","msg":"Opened the stream","sid":null,"src":"dart","t":1790085792345,"tag":"PlaybackController"}"#,
    );
    assert_eq!(String::from_utf8(stored).unwrap(), expected);
    assert_eq!(
        chunk.sessions,
        r#"[{"first":1790085792345,"last":1790085792345,"n":1,"sid":null},{"first":1790085792350,"last":1790085792350,"n":1,"sid":"a3f09c1e"}]"#
    );
    // A report lands under reports/<code>/.
    let resp = post_logs(
        &relay,
        gz_body(&[
            m(meta_map(json!({"kind": "report"}))),
            m(record_map(json!({}))),
        ]),
    )
    .await;
    let code = resp.json()["code"].as_str().unwrap().to_owned();
    let report = logs(&relay)
        .chunks_for_report(&code)
        .await
        .unwrap()
        .remove(0);
    let pattern = format!(r"^reports/{code}/{T}-[0-9a-f]{{8}}\.ndjson\.gz$");
    assert!(regex::Regex::new(&pattern).unwrap().is_match(&report.path));
    assert!(root.join(&report.path).is_file());
}

const FIXTURE_DB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/elixir.db");
const FIXTURE_LOGS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/player_logs");

/// The chunk Elixir indexed in the fixture database reads back through
/// `Store`. Gzipping its lines here gives the header `:zlib.gzip/1` writes
/// and the same content; the deflate bytes themselves differ (`miniz_oxide` is
/// not zlib), which no reader depends on.
#[tokio::test]
async fn elixir_written_chunk_is_readable() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("relay.db");
    std::fs::copy(FIXTURE_DB, &db_path).unwrap();
    let relay = TestRelay::with_env(&[
        ("SQLITE_DB_PATH", db_path.to_str().unwrap()),
        ("PLAYER_LOGS_DIR", FIXTURE_LOGS),
    ])
    .await;
    let logs = logs(&relay);
    let chunk = logs
        .chunks_for_report("LOG-S5XPTS")
        .await
        .unwrap()
        .remove(0);
    let lines: Vec<Vec<u8>> = logs
        .store()
        .stream_lines(&chunk.path)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(i64::try_from(lines.len()).unwrap(), chunk.line_count);
    let first: Value = serde_json::from_slice(&lines[0]).unwrap();
    assert_eq!(first["t"].as_i64(), Some(chunk.first_t));
    assert!(lines.iter().all(|l| l.ends_with(b"\n")));

    let written = std::fs::read(logs.store().absolute(&chunk.path)).unwrap();
    assert_eq!(i64::try_from(written.len()).unwrap(), chunk.bytes);
    let ours = erl_gzip(&lines.concat());
    assert_eq!(ours[..10], written[..10]);
    assert_eq!(ingest::gunzip(&ours, LIMIT).unwrap(), lines.concat());
}

#[test]
fn store_write_goes_through_tmp_and_rename() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path());
    let date = NaiveDate::from_ymd_opt(2026, 9, 22).unwrap();
    let path = Store::stream_path(DEVICE_ID, date, 42);
    let bytes = store.write(&path, b"a\nb\n").unwrap();
    assert!(path.starts_with(&format!("stream/{DEVICE_ID}/2026-09-22/42-")));
    assert_eq!(
        std::fs::metadata(store.absolute(&path)).unwrap().len(),
        bytes
    );
    let lines: Vec<Vec<u8>> = store
        .stream_lines(&path)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(lines, [b"a\n".to_vec(), b"b\n".to_vec()]);
    let report = Store::report_path("LOG-7K2QX9", 7);
    store.write(&report, b"x").unwrap();
    assert!(report.starts_with("reports/LOG-7K2QX9/7-"));
    // Only the two files, no .tmp left over; files_older_than sees both.
    let future = Utc::now().timestamp() + 60;
    let mut all = store.files_older_than(future);
    all.sort();
    let mut expected = vec![path.clone(), report];
    expected.sort();
    assert_eq!(all, expected);
    assert!(store.files_older_than(0).is_empty());
    store.delete(&path);
    store.delete(&path);
    assert!(!store.absolute(&path).exists());
    // A file that cannot be written leaves no .tmp behind.
    std::fs::write(dir.path().join("reports").join("LOG-AAAAAA"), "x").unwrap();
    let unwritable = Store::report_path("LOG-AAAAAA", 1);
    assert!(store.write(&unwritable, b"x").is_err());
}

#[test]
fn gzip_matches_erlang_zlib_header() {
    let gz = erl_gzip(b"hello\n");
    assert_eq!(&gz[..10], &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3]);
    let mut out = String::new();
    flate2::read::GzDecoder::new(&gz[..])
        .read_to_string(&mut out)
        .unwrap();
    assert_eq!(out, "hello\n");
}

#[test]
fn gunzip_reads_only_the_first_member_and_ignores_trailing_bytes() {
    let mut two = erl_gzip(b"hello\n");
    two.extend(erl_gzip(b"world\n"));
    assert_eq!(ingest::gunzip(&two, 100).unwrap(), b"hello\n");
    let mut garbage = erl_gzip(b"hello\n");
    garbage.extend_from_slice(b"garbage");
    assert_eq!(ingest::gunzip(&garbage, 100).unwrap(), b"hello\n");
    assert_eq!(ingest::gunzip(b"", 100), Err(DecodeError::InvalidGzip));
    assert_eq!(ingest::gunzip(&erl_gzip(b""), 100).unwrap(), b"");
    assert_eq!(
        ingest::gunzip(&erl_gzip(&[b'a'; 100]), 100).unwrap().len(),
        100
    );
    assert_eq!(
        ingest::gunzip(&erl_gzip(&[b'a'; 101]), 100),
        Err(DecodeError::TooLarge)
    );
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(b"hello").unwrap();
    assert_eq!(
        ingest::gunzip(&zlib.finish().unwrap(), 100),
        Err(DecodeError::InvalidGzip)
    );
}

#[test]
fn meta_device_id_is_cast_as_ecto_uuid() {
    assert_eq!(
        ingest::cast_uuid(&json!("6F1C2A4E-9B3D-4C1E-8A2F-0D5E7B9C1A3F")).as_deref(),
        Some(DEVICE_ID)
    );
    assert_eq!(
        ingest::cast_uuid(&json!("aaaaaaaaaaaaaaaa")).as_deref(),
        Some("61616161-6161-6161-6161-616161616161")
    );
    assert_eq!(
        ingest::cast_uuid(&json!("6f1c2a4e9b3d4c1e8a2f0d5e7b9c1a3f")),
        None
    );
    assert_eq!(ingest::cast_uuid(&json!(12)), None);
}

#[test]
fn report_budget_resets_on_a_new_utc_day() {
    let budget = ReportBudget::new(100);
    let late = Utc.with_ymd_and_hms(2026, 9, 22, 23, 59, 0).unwrap();
    assert_eq!(budget.reserve(LOCALHOST, 100, late), Ok(()));
    let refused = budget.reserve(LOCALHOST, 1, late).unwrap_err();
    assert_eq!(refused.retry_after, 60);
    assert_eq!(budget.used(LOCALHOST, late), 100);
    // No timer: the next UTC day reads as zero and the next reservation
    // replaces the stale entry.
    let next = Utc.with_ymd_and_hms(2026, 9, 23, 0, 0, 1).unwrap();
    assert_eq!(budget.used(LOCALHOST, next), 0);
    budget.release(LOCALHOST, 50, next);
    assert_eq!(budget.entry(LOCALHOST), Some((late.date_naive(), 100)));
    assert_eq!(budget.reserve(LOCALHOST, 100, next), Ok(()));
    assert_eq!(budget.entry(LOCALHOST), Some((next.date_naive(), 100)));
    budget.release(LOCALHOST, 500, next);
    assert_eq!(budget.used(LOCALHOST, next), 0);
}

#[test]
fn seconds_until_midnight_is_at_least_one() {
    let late = Utc.with_ymd_and_hms(2026, 9, 22, 23, 59, 0).unwrap();
    assert_eq!(seconds_until_midnight(late), 60);
    let last = Utc.with_ymd_and_hms(2026, 9, 22, 23, 59, 59).unwrap()
        + chrono::Duration::milliseconds(999);
    assert_eq!(seconds_until_midnight(last), 1);
    let midnight = Utc.with_ymd_and_hms(2026, 9, 22, 0, 0, 0).unwrap();
    assert_eq!(seconds_until_midnight(midnight), 86_400);
}

#[test]
fn records_are_re_encoded_as_jason_writes_them() {
    let line = ingest::encode_record(5, "warn", "t\u{1}", "é\"\\", None, "rust");
    assert_eq!(
        line,
        r#"{"l":"warn","msg":"é\"\\","sid":null,"src":"rust","t":5,"tag":"t\u0001"}"#
    );
}

#[tokio::test]
async fn an_accepted_batch_is_stored_even_when_the_client_goes_away() {
    use sea_orm::{ConnectionTrait as _, TransactionTrait as _};
    let relay = TestRelay::new().await;
    // Hold SQLite's write lock so storing waits.
    let lock = relay.state.db.conn().begin().await.unwrap();
    lock.execute_unprepared("CREATE TABLE hold_write_lock (x)")
        .await
        .unwrap();
    let body = gz_body(&[
        m(meta_map(json!({"kind": "report", "note": "Audio drifts"}))),
        m(record_map(json!({}))),
    ]);
    // The client goes away mid-store: hyper drops the handler future.
    let dropped = tokio::time::timeout(Duration::from_millis(300), post_logs(&relay, body)).await;
    assert!(dropped.is_err(), "storing should still be waiting");
    lock.rollback().await.unwrap();
    // Budget, quota and storage finish together: the report and its chunk.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while all_chunks(&relay).await.is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the dropped batch was never stored"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let chunks = all_chunks(&relay).await;
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].kind, "report");
    let reports = player_log_reports::Entity::find()
        .all(relay.state.db.conn())
        .await
        .unwrap();
    assert_eq!(reports.len(), 1);
}

#[tokio::test]
async fn an_oversized_crash_report_is_not_stored() {
    let relay = TestRelay::new().await;
    let report = |size: usize| {
        json!({
            "error_type": "RuntimeError",
            "error_message": "x".repeat(size),
            "stacktrace": [],
        })
        .to_string()
    };
    let (large, small) = (report(300 * 1024), report(10));
    let resp = post_json(&relay, "/crashes/report", large).await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    let resp = post_json(&relay, "/crashes/report", small).await;
    assert_eq!(resp.status, StatusCode::CREATED);
}

/// A header that is not UTF-8 keeps the context from encoding, which leaves
/// the kind and the frames as the only text stored.
#[tokio::test]
async fn an_oversized_kind_or_frame_counts_without_a_context() {
    let relay = TestRelay::new().await;
    let long = "x".repeat(300 * 1024);
    let post = async |kind: &str, file: &str, frames: usize| {
        let frame = json!({"file": file, "line": 1, "function": "main"});
        let body = json!({
            "error_type": kind,
            "error_message": "boom",
            "stacktrace": vec![frame; frames],
        });
        let request = Request::post("/crashes/report")
            .header("content-type", "application/json")
            .header(
                "x-odd",
                axum::http::HeaderValue::from_bytes(b"\xff").unwrap(),
            )
            .body(Body::from(body.to_string()))
            .unwrap();
        relay.request(request).await.status
    };
    assert_eq!(
        post(&long, "a.dart", 1).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(post("Error", &long, 1).await, StatusCode::PAYLOAD_TOO_LARGE);
    // Short frames are stored with their field names.
    assert_eq!(post("Error", "", 5000).await, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(post("Error", "a.dart", 1).await, StatusCode::CREATED);
}
