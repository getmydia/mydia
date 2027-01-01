//! Deferred client removal, observed seeding/upload counters and the rqbit
//! status read guard.
#![allow(
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::unnecessary_get_then_check,
    clippy::unused_async,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Duration;
use common::{ctx, make_job, rtorrent_multicall, spawn_router, upgraded_at};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::types::UtcSeconds;
use mydia_downloads::Downloads;
use mydia_downloads::client_removal::RemovalResult;
use mydia_downloads::entities::downloads;
use mydia_downloads::history::{ListDownloads, NewDownload};
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::{ClientConfigInput, ImportedSeeding};
use mydia_downloads::queue::ClearedCompleted;
use mydia_jobs::{Outcome, Worker as _};
use sea_orm::Set;
use serde_json::{Value, json};

const HASH: &str = "abcdef0123456789abcdef0123456789abcdef01";

// ── fake rTorrent (a client that reports no seed time) ─────────────────────

#[derive(Clone, Copy)]
struct RtorrentTorrent {
    state: i64,
    active: i64,
    complete: i64,
    size_bytes: i64,
    uploaded: i64,
    ratio_milli: i64,
}

impl RtorrentTorrent {
    fn seeding() -> Self {
        Self {
            state: 1,
            active: 1,
            complete: 1,
            size_bytes: 1000,
            uploaded: 0,
            ratio_milli: 0,
        }
    }

    fn completed() -> Self {
        Self {
            state: 0,
            active: 0,
            ..Self::seeding()
        }
    }
}

#[derive(Clone)]
struct RtorrentState {
    torrent: Arc<Mutex<RtorrentTorrent>>,
    erased: Arc<Mutex<Vec<String>>>,
    stopped: Arc<AtomicUsize>,
}

impl RtorrentState {
    fn new(torrent: RtorrentTorrent) -> Self {
        Self {
            torrent: Arc::new(Mutex::new(torrent)),
            erased: Arc::default(),
            stopped: Arc::default(),
        }
    }
}

fn rtorrent_xml(inner: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/xml")],
        format!(
            "<?xml version=\"1.0\"?><methodResponse><params><param><value>{inner}</value></param></params></methodResponse>"
        ),
    )
        .into_response()
}

async fn rtorrent_rpc(State(state): State<RtorrentState>, body: Bytes) -> Response {
    let text = String::from_utf8_lossy(&body).into_owned();
    let method = text
        .split("<methodName>")
        .nth(1)
        .and_then(|rest| rest.split("</methodName>").next())
        .unwrap_or("");
    match method {
        "d.multicall2" => {
            let torrent = *state.torrent.lock().unwrap();
            let state = torrent.state.to_string();
            let active = torrent.active.to_string();
            let complete = torrent.complete.to_string();
            let size = torrent.size_bytes.to_string();
            let uploaded = torrent.uploaded.to_string();
            let ratio = torrent.ratio_milli.to_string();
            let other = [
                ("d.hash", "0F0F0F"),
                ("d.name", "Other"),
                ("d.state", "1"),
                ("d.size_bytes", "9000"),
                ("d.directory", "/downloads"),
                ("d.base_path", "/downloads/Other"),
            ];
            let torrent = [
                ("d.hash", "abc123"),
                ("d.name", "Movie"),
                ("d.state", state.as_str()),
                ("d.is_active", active.as_str()),
                ("d.complete", complete.as_str()),
                ("d.bytes_done", size.as_str()),
                ("d.size_bytes", size.as_str()),
                ("d.up.total", uploaded.as_str()),
                ("d.ratio", ratio.as_str()),
                ("d.directory", "/downloads"),
                ("d.base_path", "/downloads/Movie.mkv"),
            ];
            rtorrent_xml(&rtorrent_multicall(&text, &[&other, &torrent]))
        }
        "d.erase" => {
            let id = text
                .split("<string>")
                .nth(1)
                .and_then(|rest| rest.split("</string>").next())
                .unwrap_or("")
                .to_owned();
            state.erased.lock().unwrap().push(id);
            rtorrent_xml("<i8>0</i8>")
        }
        "d.stop" => {
            state.stopped.fetch_add(1, Ordering::SeqCst);
            rtorrent_xml("<i8>0</i8>")
        }
        _ => rtorrent_xml("<i8>0</i8>"),
    }
}

async fn spawn_rtorrent(state: RtorrentState) -> String {
    let app = Router::new()
        .route("/RPC2", post(rtorrent_rpc))
        .with_state(state);
    spawn_router(app).await
}

// ── fake rqbit (session-only upload counter) ───────────────────────────────

#[derive(Clone)]
struct RqbitState {
    torrent: Arc<Mutex<Value>>,
    deleted: Arc<Mutex<Vec<String>>>,
    delay_ms: Arc<AtomicUsize>,
    refuses_delete: Arc<AtomicBool>,
}

impl RqbitState {
    fn new(torrent: Value) -> Self {
        Self {
            torrent: Arc::new(Mutex::new(torrent)),
            deleted: Arc::default(),
            delay_ms: Arc::new(AtomicUsize::new(0)),
            refuses_delete: Arc::default(),
        }
    }
}

fn rqbit_torrent(state: &str, finished: bool, uploaded: i64, total: i64) -> Value {
    json!({
        "info_hash": HASH,
        "name": "Movie",
        "output_folder": "/dl",
        "files": [{"name": "Movie.mkv", "length": total, "included": true}],
        "stats": {
            "state": state,
            "finished": finished,
            "total_bytes": total,
            "progress_bytes": total,
            "uploaded_bytes": uploaded,
            "download_speed": {"mbps": 0.0},
            "upload_speed": {"mbps": 0.0},
            "file_progress": [total],
        }
    })
}

async fn rqbit_list(State(state): State<RqbitState>) -> Json<Value> {
    let delay = state.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(StdDuration::from_millis(delay as u64)).await;
    }
    let torrent = state.torrent.lock().unwrap().clone();
    Json(json!({"torrents": [torrent]}))
}

async fn rqbit_details(State(state): State<RqbitState>) -> Json<Value> {
    Json(state.torrent.lock().unwrap().clone())
}

async fn rqbit_stats(State(state): State<RqbitState>) -> Json<Value> {
    let torrent = state.torrent.lock().unwrap().clone();
    Json(torrent.get("stats").cloned().unwrap_or(Value::Null))
}

async fn rqbit_delete(Path(id): Path<String>, State(state): State<RqbitState>) -> StatusCode {
    if state.refuses_delete.load(Ordering::SeqCst) {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    state.deleted.lock().unwrap().push(id);
    StatusCode::OK
}

async fn rqbit_ok() -> StatusCode {
    StatusCode::OK
}

async fn spawn_rqbit(state: RqbitState) -> String {
    let app = Router::new()
        .route("/torrents", get(rqbit_list))
        .route("/torrents/{id}", get(rqbit_details))
        .route("/torrents/{id}/stats/v1", get(rqbit_stats))
        .route("/torrents/{id}/delete", post(rqbit_delete))
        .route("/torrents/{id}/forget", post(rqbit_ok))
        .with_state(state);
    spawn_router(app).await
}

// ── helpers ────────────────────────────────────────────────────────────────

async fn add_client(
    ctx: &common::Ctx,
    name: &str,
    kind: &str,
    url: &str,
    remove_completed: bool,
    connection_settings: Option<Value>,
) -> String {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some(kind.to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            api_key: (kind == "qbittorrent").then(|| "test-key".to_owned()),
            remove_completed: Some(remove_completed),
            connection_settings,
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .name
}

async fn create_download(
    service: &Downloads,
    client: &str,
    client_id: &str,
    metadata: Value,
    imported_at: Option<UtcSeconds>,
) -> downloads::Model {
    let row = service
        .create_download(NewDownload {
            title: "Movie".to_owned(),
            download_client: Some(client.to_owned()),
            download_client_id: Some(client_id.to_owned()),
            metadata: Some(metadata),
            ..NewDownload::default()
        })
        .await
        .unwrap();
    let Some(imported_at) = imported_at else {
        return row;
    };
    service
        .update_download(row, |active| {
            active.imported_at = Set(Some(imported_at));
        })
        .await
        .unwrap()
}

async fn set_metadata(
    service: &Downloads,
    row: downloads::Model,
    metadata: Value,
) -> downloads::Model {
    let text = metadata.to_string();
    service
        .update_download(row, |active| {
            active.metadata = Set(Some(text));
        })
        .await
        .unwrap()
}

fn metadata(row: &downloads::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or(Value::Null)
}

async fn finish(service: &Downloads, row: &downloads::Model) -> RemovalResult {
    let configs = service.list_client_configs().await.unwrap();
    service
        .finish_pending_client_removal(row, &configs)
        .await
        .unwrap()
}

fn all_downloads() -> ListDownloads {
    ListDownloads {
        filter: Some("all".to_owned()),
        ..ListDownloads::default()
    }
}

// ── tests ──────────────────────────────────────────────────────────────────

#[tokio::test]
async fn client_removal_reads_observed_seeding_time_without_client_counters() {
    for backend in backends() {
        let state = RtorrentState::new(RtorrentTorrent::completed());
        let url = spawn_rtorrent(state.clone()).await;
        let ctx = ctx(backend).await;
        let client = add_client(&ctx, "mock-rtorrent", "rtorrent", &url, true, None).await;
        let service = &ctx.service;
        let now = ctx.clock.now();
        let required: i64 = 3 * 86_400;
        let terms = json!({
            "tracker_terms": {"private": true, "minimum_seed_time": required}
        });
        let observed = |seconds: i64| {
            json!({
                "tracker_terms": {"private": true, "minimum_seed_time": required},
                "observed_seeding": {"seconds": seconds, "last_seen_at": Value::Null}
            })
        };
        let row = create_download(
            service,
            &client,
            "abc123",
            terms,
            Some(UtcSeconds::new(now)),
        )
        .await;
        let old_completed = UtcSeconds::new(now - Duration::days(10));
        let row = service
            .update_download(row, |active| {
                active.completed_at = Set(Some(old_completed));
            })
            .await
            .unwrap();

        // A completed torrent's old completed_at does not count as seeding
        // time, and nothing has been observed yet.
        assert_eq!(
            finish(service, &row).await,
            RemovalResult::StillSeeding,
            "{backend:?}"
        );
        assert!(state.erased.lock().unwrap().is_empty());

        let row = set_metadata(service, row, observed(required - 1)).await;
        assert_eq!(
            finish(service, &row).await,
            RemovalResult::StillSeeding,
            "{backend:?}"
        );
        assert!(state.erased.lock().unwrap().is_empty());

        let row = set_metadata(service, row, observed(required)).await;
        assert_eq!(
            finish(service, &row).await,
            RemovalResult::Removed,
            "{backend:?}"
        );
        assert_eq!(state.erased.lock().unwrap().as_slice(), ["abc123"]);
        let stamped = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(stamped.client_removed_at.is_some(), "{backend:?}");
    }
}

#[tokio::test]
async fn download_monitor_records_observed_seeding_time_and_removes_by_observation() {
    for backend in backends() {
        let state = RtorrentState::new(RtorrentTorrent::seeding());
        let url = spawn_rtorrent(state.clone()).await;
        let ctx = ctx(backend).await;
        let client = add_client(&ctx, "mock-rtorrent", "rtorrent", &url, true, None).await;
        let service = &ctx.service;
        let required: i64 = 240;
        let row = create_download(
            service,
            &client,
            "abc123",
            json!({"tracker_terms": {"private": true, "minimum_seed_time": required}}),
            Some(UtcSeconds::new(ctx.clock.now())),
        )
        .await;
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);

        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(metadata(&current)["observed_seeding"]["seconds"], json!(0));
        assert!(current.client_removed_at.is_none());

        ctx.clock.advance(Duration::seconds(120));
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            metadata(&current)["observed_seeding"]["seconds"],
            json!(120)
        );
        assert!(current.client_removed_at.is_none());
        assert!(state.erased.lock().unwrap().is_empty());

        ctx.clock.advance(Duration::seconds(120));
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            metadata(&current)["observed_seeding"]["seconds"],
            json!(required)
        );
        // The goal is met but rTorrent is still seeding: it waits for idle.
        assert!(current.client_removed_at.is_none(), "{backend:?}");
        assert!(state.erased.lock().unwrap().is_empty());

        {
            let mut torrent = state.torrent.lock().unwrap();
            torrent.state = 0;
            torrent.active = 0;
        }
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        let stored = metadata(&current);
        assert_eq!(stored["observed_seeding"]["seconds"], json!(required));
        assert_eq!(stored["observed_seeding"]["last_seen_at"], Value::Null);
        assert!(current.client_removed_at.is_some(), "{backend:?}");
        assert_eq!(state.erased.lock().unwrap().as_slice(), ["abc123"]);
    }
}

#[tokio::test]
async fn client_removal_judges_paused_session_only_upload_on_banked_total() {
    for backend in backends() {
        let state = RqbitState::new(rqbit_torrent("paused", true, 0, 1000));
        let url = spawn_rqbit(state.clone()).await;
        let ctx = ctx(backend).await;
        let client = add_client(&ctx, "mock-rqbit", "rqbit", &url, true, None).await;
        let service = &ctx.service;
        let imported_at = UtcSeconds::new(ctx.clock.now());
        let terms = |bytes: i64| {
            json!({
                "tracker_terms": {"minimum_ratio": 1.0},
                "observed_upload": {"bytes": bytes, "session": bytes}
            })
        };

        let short =
            create_download(service, &client, "short-id", terms(500), Some(imported_at)).await;
        assert_eq!(
            finish(service, &short).await,
            RemovalResult::StillSeeding,
            "{backend:?}"
        );

        let banked = create_download(
            service,
            &client,
            "banked-id",
            terms(2000),
            Some(imported_at),
        )
        .await;
        assert_eq!(
            finish(service, &banked).await,
            RemovalResult::Removed,
            "{backend:?}"
        );
        assert_eq!(state.deleted.lock().unwrap().as_slice(), ["banked-id"]);
        let stamped = service.get_download(banked.id.0).await.unwrap().unwrap();
        assert!(stamped.client_removed_at.is_some(), "{backend:?}");
    }
}

#[tokio::test]
async fn download_monitor_banks_session_only_upload_and_history_overlays_the_total() {
    for backend in backends() {
        let state = RqbitState::new(rqbit_torrent("live", true, 600, 1000));
        let url = spawn_rqbit(state.clone()).await;
        let ctx = ctx(backend).await;
        let client = add_client(&ctx, "mock-rqbit", "rqbit", &url, false, None).await;
        let service = &ctx.service;
        let row = create_download(service, &client, HASH, json!({}), None).await;
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);

        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        let stored = metadata(&current);
        assert_eq!(stored["observed_upload"]["bytes"], json!(600));
        assert_eq!(stored["observed_upload"]["session"], json!(600));

        *state.torrent.lock().unwrap() = rqbit_torrent("paused", true, 0, 1000);
        let views = service
            .list_downloads_with_status(&all_downloads())
            .await
            .unwrap();
        let view = views.iter().find(|view| view.id == row.id.0).unwrap();
        assert_eq!(view.uploaded, 600);
        assert_eq!(view.ratio, 0.6);
        assert_eq!(view.live_uploaded, Some(0));
        assert!(view.uploaded_session_only);

        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let current = service.get_download(row.id.0).await.unwrap().unwrap();
        let stored = metadata(&current);
        assert_eq!(stored["observed_upload"]["bytes"], json!(600));
        assert_eq!(stored["observed_upload"]["session"], json!(600));

        let views = service
            .list_downloads_with_status(&all_downloads())
            .await
            .unwrap();
        let recorded = service.record_observed_upload(views, ctx.clock.now()).await;
        let view = recorded
            .into_iter()
            .find(|view| view.id == row.id.0)
            .unwrap();
        assert_eq!(view.uploaded, 600);
        assert_eq!(view.ratio, 0.6);
    }
}

#[tokio::test]
async fn history_stale_snapshot_adds_only_growth_beyond_the_stored_session() {
    for backend in backends() {
        let state = RqbitState::new(rqbit_torrent("paused", true, 150, 1000));
        let url = spawn_rqbit(state.clone()).await;
        let ctx = ctx(backend).await;
        let client = add_client(&ctx, "mock-rqbit", "rqbit", &url, false, None).await;
        let service = &ctx.service;
        let row = create_download(
            service,
            &client,
            HASH,
            json!({
                "observed_upload": {
                    "bytes": 2000,
                    "session": 2000,
                    "seen_at": "1970-01-01T00:00:00Z"
                }
            }),
            None,
        )
        .await;

        let views = service
            .list_downloads_with_status(&all_downloads())
            .await
            .unwrap();
        let view = views.iter().find(|view| view.id == row.id.0).unwrap();
        assert_eq!(view.uploaded, 2150, "{backend:?}");
        assert_eq!(view.ratio, 2.15);

        state.delay_ms.store(100, Ordering::SeqCst);
        let stale_service = service
            .clone()
            .with_client_status_wait(StdDuration::from_millis(5));
        let views = stale_service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                bounded: true,
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let view = views.iter().find(|view| view.id == row.id.0).unwrap();
        assert!(view.status_as_of.is_some(), "{backend:?}");
        assert_eq!(view.uploaded, 2000, "{backend:?}");
        assert_eq!(view.ratio, 2.0);
    }
}

// ── qBittorrent share limits ───────────────────────────────────────────────

#[derive(Clone)]
struct QbitState {
    torrent: Arc<Mutex<Value>>,
    properties: Value,
    deleted: Arc<Mutex<Vec<String>>>,
}

async fn spawn_qbit(mut torrent: Value) -> (String, QbitState) {
    let properties = torrent["properties"].take();
    let state = QbitState {
        torrent: Arc::new(Mutex::new(torrent)),
        properties,
        deleted: Arc::default(),
    };
    let app = Router::new()
        .route(
            "/api/v2/torrents/info",
            get(|State(state): State<QbitState>| async move {
                Json(json!([state.torrent.lock().unwrap().clone()]))
            }),
        )
        .route(
            "/api/v2/torrents/properties",
            get(|State(state): State<QbitState>| async move { Json(state.properties) }),
        )
        .route(
            "/api/v2/torrents/delete",
            post(|State(state): State<QbitState>, body: String| async move {
                state.deleted.lock().unwrap().push(body);
                StatusCode::OK
            }),
        )
        .with_state(state.clone());
    (spawn_router(app).await, state)
}

/// A finished torrent in `state` with no share limit, changed by `over`
/// (`properties` is its answer to `/torrents/properties`).
fn qbit_torrent(state: &str, over: &Value) -> Value {
    let mut torrent = json!({
        "hash": HASH,
        "name": "Movie",
        "state": state,
        "progress": 1.0,
        "ratio": 0.1,
        "save_path": "/downloads",
        "content_path": "/downloads/Movie",
        "seeding_time": 600,
        "max_ratio": -1,
        "max_seeding_time": -1,
        "max_inactive_seeding_time": -1,
        "private": false
    });
    for (key, value) in over.as_object().unwrap() {
        if value == "absent" {
            torrent.as_object_mut().unwrap().remove(key);
        } else {
            torrent[key] = value.clone();
        }
    }
    torrent
}

#[tokio::test]
async fn qbittorrent_torrent_without_share_limits_is_removed_after_import() {
    let none = json!({});
    let terms = json!({"tracker_terms": {"private": true, "minimum_seed_time": 300}});
    let unmet = json!({"tracker_terms": {"private": true, "minimum_seed_time": 900}});
    let cases = [
        (
            "added before the import",
            "stalledUP",
            json!({"added_on": 1}),
            &none,
            true,
        ),
        (
            "added again after the import",
            "stalledUP",
            json!({"added_on": 4_000_000_000_i64}),
            &none,
            false,
        ),
        (
            "public before 5.0",
            "stalledUP",
            json!({"private": "absent", "properties": {"is_private": false}}),
            &none,
            true,
        ),
        (
            "private before 5.0",
            "stalledUP",
            json!({"private": "absent", "properties": {"is_private": true}}),
            &none,
            false,
        ),
        (
            "before 4.5.1, which does not say",
            "stalledUP",
            json!({"private": "absent", "properties": {}}),
            &none,
            false,
        ),
        ("no limit", "stalledUP", json!({}), &none, true),
        ("uploading", "uploading", json!({}), &none, true),
        ("queued", "queuedUP", json!({}), &none, true),
        (
            "before 4.6, without the inactive limit",
            "stalledUP",
            json!({"max_inactive_seeding_time": "absent"}),
            &none,
            true,
        ),
        (
            "ratio limit",
            "stalledUP",
            json!({"max_ratio": 2.0}),
            &none,
            false,
        ),
        (
            "zero ratio limit",
            "stalledUP",
            json!({"max_ratio": 0}),
            &none,
            false,
        ),
        (
            "time limit",
            "stalledUP",
            json!({"max_seeding_time": 1440}),
            &none,
            false,
        ),
        (
            "inactive limit",
            "stalledUP",
            json!({"max_inactive_seeding_time": 60}),
            &none,
            false,
        ),
        (
            "unknown limits",
            "stalledUP",
            json!({"max_ratio": "absent"}),
            &none,
            false,
        ),
        ("force-started", "forcedUP", json!({}), &none, false),
        ("checking", "checkingUP", json!({}), &none, false),
        (
            "private, rules unknown",
            "stalledUP",
            json!({"private": true}),
            &none,
            false,
        ),
        (
            "private, rules met",
            "stalledUP",
            json!({"private": true}),
            &terms,
            true,
        ),
        (
            "private, rules not met",
            "stalledUP",
            json!({"private": true}),
            &unmet,
            false,
        ),
        (
            "stopped at its limit",
            "stoppedUP",
            json!({"max_ratio": 0.1}),
            &none,
            true,
        ),
    ];
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        for (index, (case, state, over, metadata, removed)) in cases.iter().enumerate() {
            let (url, mock) = spawn_qbit(qbit_torrent(state, over)).await;
            let parsed = url::Url::parse(&url).unwrap();
            let client = service
                .create_client_config(ClientConfigInput {
                    name: Some(format!("qbit-{index}")),
                    client_type: Some("qbittorrent".to_owned()),
                    host: Some(parsed.host_str().unwrap().to_owned()),
                    port: Some(i32::from(parsed.port().unwrap())),
                    api_key: Some("test-key".to_owned()),
                    remove_completed: Some(true),
                    ..ClientConfigInput::default()
                })
                .await
                .unwrap()
                .name;
            let row = create_download(
                service,
                &client,
                &format!("{HASH}{index}"),
                (*metadata).clone(),
                Some(UtcSeconds::new(ctx.clock.now())),
            )
            .await;

            let result = service.maybe_remove_after_import(&row).await.unwrap();
            assert_eq!(
                result == RemovalResult::Removed,
                *removed,
                "{case}, {backend:?}: {result:?}"
            );
            // The monitor's later passes decide the same.
            if !removed {
                assert_eq!(
                    finish(service, &row).await,
                    RemovalResult::StillSeeding,
                    "{case}, {backend:?}"
                );
            }
            let deleted = mock.deleted.lock().unwrap().clone();
            assert_eq!(deleted.len(), usize::from(*removed), "{case}, {backend:?}");
            let stored = service.get_download(row.id.0).await.unwrap().unwrap();
            assert_eq!(stored.client_removed_at.is_some(), *removed, "{case}");
        }
    }
}

#[tokio::test]
async fn imported_torrents_say_whether_they_seed_and_can_be_paused() {
    const ACTIVE: Option<ImportedSeeding> = Some(ImportedSeeding {
        paused: false,
        can_pause: true,
    });
    const PAUSED: Option<ImportedSeeding> = Some(ImportedSeeding {
        paused: true,
        can_pause: true,
    });
    for backend in backends() {
        // The built-in client's engine: a pause never removes the torrent.
        for remove_completed in [false, true] {
            let state = RqbitState::new(rqbit_torrent("live", true, 0, 1000));
            let url = spawn_rqbit(state.clone()).await;
            let ctx = ctx(backend).await;
            let client = add_client(&ctx, "rqbit", "rqbit", &url, remove_completed, None).await;
            let row = create_download(&ctx.service, &client, HASH, json!({}), None).await;
            let view = async || {
                let view = ctx.service.download_view(row.id.0).await.unwrap();
                view.imported_seeding
            };
            assert_eq!(view().await, None, "not imported yet ({backend:?})");

            let imported = Some(UtcSeconds::new(ctx.clock.now()));
            ctx.service
                .update_download(row.clone(), |active| active.imported_at = Set(imported))
                .await
                .unwrap();
            assert_eq!(view().await, ACTIVE, "{backend:?}");
            *state.torrent.lock().unwrap() = rqbit_torrent("paused", true, 0, 1000);
            assert_eq!(view().await, PAUSED, "{backend:?}");
        }

        // Remove After Import takes a stopped rTorrent download, so it cannot be paused.
        for remove_completed in [false, true] {
            let state = RtorrentState::new(RtorrentTorrent::seeding());
            let url = spawn_rtorrent(state.clone()).await;
            let ctx = ctx(backend).await;
            let client =
                add_client(&ctx, "rtorrent", "rtorrent", &url, remove_completed, None).await;
            let imported = Some(UtcSeconds::new(ctx.clock.now()));
            let row = create_download(&ctx.service, &client, "abc123", json!({}), imported).await;
            let gone = create_download(&ctx.service, &client, "gone", json!({}), imported).await;
            let view = async |id| {
                let view = ctx.service.download_view(id).await.unwrap();
                view.imported_seeding
            };
            let expected = |paused| {
                Some(ImportedSeeding {
                    paused,
                    can_pause: !remove_completed,
                })
            };
            assert_eq!(view(row.id.0).await, expected(false), "{backend:?}");
            let paused = ctx.service.pause_download(row.clone(), "user", "1").await;
            assert_eq!(paused.is_err(), remove_completed, "{backend:?}: {paused:?}");
            assert_eq!(
                state.stopped.load(Ordering::SeqCst),
                usize::from(!remove_completed)
            );
            // rTorrent reports a stopped finished torrent as completed.
            *state.torrent.lock().unwrap() = RtorrentTorrent::completed();
            assert_eq!(view(row.id.0).await, expected(true), "{backend:?}");
            assert_eq!(view(gone.id.0).await, None, "{backend:?}");
        }
    }
}

#[tokio::test]
async fn clear_completed_takes_only_imported_downloads_still_in_a_client() {
    for backend in backends() {
        let state = RqbitState::new(rqbit_torrent("live", true, 0, 1000));
        let url = spawn_rqbit(state.clone()).await;
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let client = add_client(&ctx, "rqbit", "rqbit", &url, false, None).await;
        let row = create_download(service, &client, HASH, json!({}), None).await;
        let imported = Some(UtcSeconds::new(ctx.clock.now()));
        // Left its client: history that a clear does not touch.
        let gone = create_download(service, &client, "gone", json!({}), imported).await;
        let exists = async |id| service.get_download(id).await.unwrap().is_some();
        let clear = async || {
            service
                .clear_all_completed(true, "user", "1")
                .await
                .unwrap()
        };
        let result = |cleared, failed| ClearedCompleted { cleared, failed };

        assert_eq!(clear().await, result(0, 0), "not imported ({backend:?})");
        service
            .update_download(row.clone(), |active| active.imported_at = Set(imported))
            .await
            .unwrap();

        // The client refuses: the torrent is still there, so the row stays.
        state.refuses_delete.store(true, Ordering::SeqCst);
        assert_eq!(clear().await, result(0, 1), "{backend:?}");
        assert!(exists(row.id.0).await, "{backend:?}");

        state.refuses_delete.store(false, Ordering::SeqCst);
        assert_eq!(clear().await, result(1, 0), "{backend:?}");
        assert_eq!(*state.deleted.lock().unwrap(), [HASH]);
        // The record of the import outlives its torrent and lets go of it.
        let kept = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(kept.imported_at.is_some(), "{backend:?}");
        assert!(kept.client_removed_at.is_some(), "{backend:?}");
        assert_eq!(kept.download_client_id, None, "{backend:?}");
        assert_eq!(
            mydia_downloads::blacklist::download_info_hash(&kept).as_deref(),
            Some(HASH)
        );
        assert!(exists(gone.id.0).await, "{backend:?}");
    }
}

// ── Transmission seeding limits ────────────────────────────────────────────

#[derive(Clone)]
struct TransmissionState {
    torrent: Value,
    session: Value,
    removed: Arc<AtomicUsize>,
}

async fn transmission_rpc(
    State(state): State<TransmissionState>,
    Json(body): Json<Value>,
) -> Json<Value> {
    let arguments = match body["method"].as_str().unwrap() {
        "torrent-get" => json!({"torrents": [state.torrent]}),
        "session-get" => state.session,
        "torrent-remove" => {
            assert_eq!(body["arguments"]["delete-local-data"], json!(true));
            state.removed.fetch_add(1, Ordering::SeqCst);
            json!({})
        }
        _ => Value::Null,
    };
    Json(json!({"result": "success", "arguments": arguments}))
}

/// A finished public torrent without a limit of its own, changed by `over`, in
/// a Transmission with the global limits in `session`.
async fn spawn_transmission(over: &Value, session: &Value) -> (String, TransmissionState) {
    let mut torrent = json!({
        "id": 1,
        "hashString": HASH,
        "name": "Movie",
        "status": 6,
        "percentDone": 1.0,
        "uploadRatio": 0.1,
        "downloadDir": "/downloads",
        "addedDate": 1,
        "doneDate": 2,
        "secondsSeeding": 600,
        "isPrivate": false,
        "seedRatioMode": 0,
        "seedIdleMode": 0,
    });
    for (key, value) in over.as_object().unwrap() {
        torrent[key] = value.clone();
    }
    let state = TransmissionState {
        torrent,
        session: session.clone(),
        removed: Arc::default(),
    };
    let app = Router::new()
        .route("/transmission/rpc", post(transmission_rpc))
        .with_state(state.clone());
    (spawn_router(app).await, state)
}

#[tokio::test]
async fn transmission_torrent_without_seeding_limits_is_removed_after_import() {
    let none = json!({});
    let met = json!({"tracker_terms": {"private": true, "minimum_seed_time": 300}});
    let unmet = json!({"tracker_terms": {"private": true, "minimum_seed_time": 900}});
    let off = json!({"seedRatioLimited": false, "idle-seeding-limit-enabled": false});
    let ratio = json!({"seedRatioLimited": true, "idle-seeding-limit-enabled": false});
    let idle = json!({"seedRatioLimited": false, "idle-seeding-limit-enabled": true});
    let private = json!({"isPrivate": true});
    let cases = [
        ("no limit", &none, &off, &none, true),
        ("queued", &json!({"status": 5}), &off, &none, true),
        ("global ratio", &none, &ratio, &none, false),
        ("global idle", &none, &idle, &none, false),
        ("unknown global limits", &none, &none, &none, false),
        (
            "own ratio",
            &json!({"seedRatioMode": 1}),
            &off,
            &none,
            false,
        ),
        ("own idle", &json!({"seedIdleMode": 1}), &off, &none, false),
        (
            "told to seed forever",
            &json!({"seedRatioMode": 2}),
            &off,
            &none,
            false,
        ),
        (
            "unknown own limits",
            &json!({"seedRatioMode": null}),
            &off,
            &none,
            false,
        ),
        (
            "added again after the import",
            &json!({"addedDate": 4_000_000_000_i64}),
            &off,
            &none,
            false,
        ),
        ("private, rules unknown", &private, &off, &none, false),
        ("private, rules met", &private, &off, &met, true),
        ("private, rules not met", &private, &off, &unmet, false),
        (
            "maybe private",
            &json!({"isPrivate": null}),
            &off,
            &none,
            false,
        ),
        (
            "stopped at its limit",
            &json!({"status": 0}),
            &ratio,
            &none,
            true,
        ),
    ];
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        for (index, (case, over, session, metadata, removed)) in cases.iter().enumerate() {
            let (url, state) = spawn_transmission(over, session).await;
            let name = format!("transmission-{index}");
            let client = add_client(&ctx, &name, "transmission", &url, true, None).await;
            let row = create_download(
                service,
                &client,
                &format!("{HASH}{index}"),
                (*metadata).clone(),
                Some(UtcSeconds::new(ctx.clock.now())),
            )
            .await;
            let result = service.maybe_remove_after_import(&row).await.unwrap();
            assert_eq!(
                result == RemovalResult::Removed,
                *removed,
                "{case}, {backend:?}: {result:?}"
            );
            assert_eq!(
                state.removed.load(Ordering::SeqCst),
                usize::from(*removed),
                "{case}, {backend:?}"
            );
        }
    }
}

// ── Imports from before the upgrade to 1.0 ─────────────────────────────────

#[tokio::test]
async fn torrents_imported_before_the_upgrade_stay_until_their_client_stops_them() {
    let met = json!({"tracker_terms": {"private": true, "minimum_seed_time": 300}});
    let off = json!({"seedRatioLimited": false, "idle-seeding-limit-enabled": false});
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let upgraded = ctx.clock.now() - Duration::days(1);
        upgraded_at(&ctx, upgraded).await;
        let mut clients = Vec::new();
        for (state, seeding, stopped) in [("stalledUP", true, false), ("stoppedUP", false, true)] {
            let (url, qbit) = spawn_qbit(qbit_torrent(state, &json!({"added_on": 1}))).await;
            let name = format!("qbittorrent-{state}");
            let client = add_client(&ctx, &name, "qbittorrent", &url, true, None).await;
            let deleted = Box::new(move || qbit.deleted.lock().unwrap().len());
            clients.push((client, stopped, deleted as Box<dyn Fn() -> usize>));
            let over = json!({"status": if seeding { 6 } else { 0 }});
            let (url, transmission) = spawn_transmission(&over, &off).await;
            let name = format!("transmission-{state}");
            let client = add_client(&ctx, &name, "transmission", &url, true, None).await;
            let deleted = Box::new(move || transmission.removed.load(Ordering::SeqCst));
            clients.push((client, stopped, deleted));
        }
        for (client, stopped, deleted) in clients {
            for (case, metadata) in [("no rules", json!({})), ("rules met", met.clone())] {
                let before = deleted();
                let imported = Some(UtcSeconds::new(upgraded));
                let id = format!("{HASH}-{case}");
                let row = create_download(service, &client, &id, metadata, imported).await;
                let result = finish(service, &row).await;
                let case = format!("{client}, {case}, {backend:?}");
                assert_eq!(result == RemovalResult::Removed, stopped, "{case}");
                assert_eq!(deleted() - before, usize::from(stopped), "{case}");
                if stopped {
                    continue;
                }
                // The same torrent goes once it is imported after the upgrade.
                let row = service
                    .update_download(row, |active| {
                        let since = upgraded + Duration::seconds(1);
                        active.imported_at = Set(Some(UtcSeconds::new(since)));
                    })
                    .await
                    .unwrap();
                assert_eq!(
                    finish(service, &row).await,
                    RemovalResult::Removed,
                    "{case}"
                );
                assert_eq!(deleted() - before, 1, "{case}");
            }
        }
    }
}
