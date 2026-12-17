//! `DownloadMonitor`, removal jobs and client-removal behavior against a fake
//! Transmission RPC server.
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

mod common;

use mydia_core::clock::Clock as _;

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use chrono::Duration;
use common::{ctx, job_rows, make_job, spawn_router};
use mydia_db::harness::backends;
use mydia_db::types::UtcSeconds;
use mydia_downloads::jobs::{DownloadMonitor, RemoveClientTorrent, RemoveDownload};
use mydia_downloads::model::{ClientConfigInput, RemovalKind};
use mydia_jobs::{Outcome, Worker as _};
use sea_orm::Set;
use serde_json::{Value, json};

#[derive(Clone, Default)]
struct MockState {
    torrents: Arc<Mutex<Value>>,
    removed: Arc<Mutex<Vec<(String, bool)>>>,
}

async fn mock_rpc(
    State(state): State<MockState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    if headers.get("x-transmission-session-id").is_none() {
        return (
            StatusCode::CONFLICT,
            [("x-transmission-session-id", "session-1")],
            "",
        )
            .into_response();
    }
    let method = body["method"].as_str().unwrap_or("");
    let response = match method {
        "session-get" => json!({
            "result": "success",
            "arguments": {"version": "4.0.5", "rpc-version": 17}
        }),
        "torrent-get" => json!({
            "result": "success",
            "arguments": {"torrents": state.torrents.lock().unwrap().clone()}
        }),
        "torrent-remove" => {
            let id = body["arguments"]["ids"][0]
                .as_str()
                .unwrap_or("")
                .to_owned();
            let delete = body["arguments"]["delete-local-data"]
                .as_bool()
                .unwrap_or(false);
            state.removed.lock().unwrap().push((id, delete));
            json!({"result": "success"})
        }
        "torrent-add" => json!({
            "result": "success",
            "arguments": {"torrent-added": {"hashString": "ABCDEF0123456789ABCDEF0123456789ABCDEF01"}}
        }),
        _ => json!({"result": "success"}),
    };
    Json(response).into_response()
}

async fn spawn_mock(torrents: Value) -> (String, MockState) {
    let state = MockState {
        torrents: Arc::new(Mutex::new(torrents)),
        removed: Arc::default(),
    };
    let app = Router::new()
        .route("/transmission/rpc", post(mock_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    (url, state)
}

async fn add_transmission_config(ctx: &common::Ctx, url: &str, remove_completed: bool) -> String {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some("mock-transmission".to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            remove_completed: Some(remove_completed),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .id
}

fn torrent(id: &str, name: &str, status: i64, percent: f64) -> Value {
    json!({
        "id": 1,
        "hashString": id,
        "name": name,
        "status": status,
        "percentDone": percent,
        "rateDownload": 0,
        "rateUpload": 0,
        "downloadedEver": 100,
        "uploadedEver": 0,
        "totalSize": 200,
        "eta": -1,
        "uploadRatio": 0.0,
        "downloadDir": "/downloads",
        "addedDate": 1_700_000_000,
        "doneDate": 0,
        "secondsSeeding": 0,
        "labels": [],
        "files": [{"name": name}]
    })
}

#[tokio::test]
async fn download_monitor_handles_completion_failure_missing_and_stale_grabs() {
    for backend in backends() {
        let (url, state) = spawn_mock(json!([
            torrent("done", "Done", 6, 1.0),
            torrent("bad", "Bad", 9, 0.0),
        ]))
        .await;
        let ctx = ctx(backend).await;
        let client_id = add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;

        let done = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Done".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("done".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let bad = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Bad".to_owned(),
                indexer: Some("TestIndexer".to_owned()),
                metadata: Some(json!({"guid": "g1", "indexer": "TestIndexer", "size": 1})),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("bad".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let missing = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Missing".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("gone".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let stale_grab = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Stale".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let old = UtcSeconds::new(ctx.clock.now() - Duration::minutes(11));
        service
            .update_download(stale_grab.clone(), |active| {
                active.inserted_at = Set(old);
            })
            .await
            .unwrap();

        let mut events = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);

        let done_row = service.get_download(done.id.0).await.unwrap().unwrap();
        assert!(done_row.completed_at.is_some(), "{backend:?}");
        let jobs = job_rows(&ctx.db).await;
        let media = jobs
            .iter()
            .find(|(worker, _, _, args)| {
                worker == "Mydia.Jobs.MediaImport" && args["download_id"] == json!(done.id.0)
            })
            .expect("import enqueued for completed download");
        assert_eq!(media.3["save_path"], json!("/downloads/Done"));

        assert!(service.get_download(bad.id.0).await.unwrap().is_none());
        let blacklist = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(blacklist.len(), 1);
        assert_eq!(blacklist[0].indexer, "testindexer");
        assert_eq!(blacklist[0].guid, "g1");
        assert_eq!(blacklist[0].failure_reason, "client_reported_failure");

        let missing_row = service.get_download(missing.id.0).await.unwrap().unwrap();
        assert!(
            missing_row
                .error_message
                .as_deref()
                .unwrap_or("")
                .starts_with("Removed from download client 'mock-transmission'")
        );

        let stale_row = service
            .get_download(stale_grab.id.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stale_row.error_message.as_deref(), Some("Grab timed out"));

        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            kinds.push(event.kind);
        }
        assert!(kinds.iter().any(|kind| kind == "download.completed"));
        assert!(kinds.iter().any(|kind| kind == "download.failed"));
        let _ = client_id;
        let _ = state;
    }
}

#[tokio::test]
async fn download_monitor_does_not_mark_missing_when_client_unreachable() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        service
            .create_client_config(ClientConfigInput {
                name: Some("down".to_owned()),
                client_type: Some("transmission".to_owned()),
                host: Some("127.0.0.1".to_owned()),
                port: Some(1),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Down".to_owned(),
                download_client: Some("down".to_owned()),
                download_client_id: Some("abc".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        let row = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(row.error_message.is_none());
        assert!(row.completed_at.is_none());
    }
}

#[tokio::test]
async fn download_monitor_flags_stuck_download_and_enqueues_retry() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Stuck".to_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        let old = UtcSeconds::new(ctx.clock.now() - Duration::hours(2));
        service
            .update_download(row.clone(), |active| {
                active.completed_at = Set(Some(old));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(updated.import_failed_at.is_some());
        assert!(
            updated
                .import_last_error
                .as_deref()
                .unwrap_or("")
                .contains("Import stalled")
        );
        let jobs = job_rows(&ctx.db).await;
        assert!(
            jobs.iter()
                .any(|(worker, _, _, args)| worker == "Mydia.Jobs.MediaImport"
                    && args["download_id"] == json!(row.id.0))
        );
    }
}

#[tokio::test]
async fn download_monitor_soft_stalls_then_rejects_escalated_download() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([torrent("stall", "Stall", 4, 0.5)])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Stall".to_owned(),
                indexer: Some("idx".to_owned()),
                metadata: Some(json!({"guid": "g-stall"})),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("stall".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = ctx.clock.now();
        let old_progress = mydia_db::types::UtcMicros::new(now - Duration::minutes(61));
        let recent = mydia_db::types::UtcMicros::new(now - Duration::seconds(30));
        service
            .update_download(row.clone(), |active| {
                active.last_progress_at = Set(Some(old_progress));
                active.last_known_bytes = Set(Some(100));
                active.last_observed_at = Set(Some(recent));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        let stalled = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(stalled.stalled_since.is_some());
        assert!(stalled.import_failed_at.is_none());

        // Age the soft stall past the escalation window (grace 60m * 3).
        let very_old = mydia_db::types::UtcMicros::new(now - Duration::minutes(181));
        service
            .update_download(stalled, |active| {
                active.stalled_since = Set(Some(very_old));
                active.last_progress_at = Set(Some(very_old));
                active.last_observed_at = Set(Some(recent));
                active.last_known_bytes = Set(Some(100));
            })
            .await
            .unwrap();
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        let blacklist = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(blacklist.len(), 1);
        assert_eq!(blacklist[0].failure_reason, "stalled");
        assert_eq!(blacklist[0].guid, "g-stall");
        assert_eq!(blacklist[0].expires_at, Some(now + Duration::days(1)));
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "stall" && *delete)
        );
    }
}

#[tokio::test]
async fn download_monitor_stall_escalation_emits_only_download_failed() {
    for backend in backends() {
        let (url, _mock) = spawn_mock(json!([torrent("stall", "Stall", 4, 0.5)])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Stall".to_owned(),
                indexer: Some("idx".to_owned()),
                metadata: Some(json!({"guid": "g-stall"})),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("stall".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = ctx.clock.now();
        let very_old = mydia_db::types::UtcMicros::new(now - Duration::minutes(181));
        let recent = mydia_db::types::UtcMicros::new(now - Duration::seconds(30));
        service
            .update_download(row.clone(), |active| {
                active.stalled_since = Set(Some(very_old));
                active.last_progress_at = Set(Some(very_old));
                active.last_observed_at = Set(Some(recent));
                active.last_known_bytes = Set(Some(100));
            })
            .await
            .unwrap();

        let mut events = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        assert!(service.get_download(row.id.0).await.unwrap().is_none());

        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            kinds.push(event.kind);
        }
        assert_eq!(kinds, vec!["download.failed".to_owned()], "{backend:?}");
    }
}

#[tokio::test]
async fn download_monitor_removes_imported_download_when_remove_completed() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([torrent("done", "Done", 0, 1.0)])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, true).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Done".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("done".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.completed_at = Set(Some(now));
                active.imported_at = Set(Some(now));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);
        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(updated.client_removed_at.is_some());
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "done" && *delete)
        );
    }
}

#[tokio::test]
async fn remove_download_and_remove_client_torrent_jobs() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Remove".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("rm1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let outcome = service
            .request_removal(row.id.0, RemovalKind::Cancel, true)
            .await
            .unwrap();
        assert!(matches!(
            outcome,
            mydia_downloads::removal::RemovalOutcome::Requested(_)
        ));
        let job = make_job(
            "Mydia.Jobs.RemoveDownload",
            json!({"download_id": row.id.0}),
            5,
            5,
        );
        assert_eq!(
            RemoveDownload::new(service.clone()).perform(&job).await,
            Outcome::Ok
        );
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "rm1" && *delete)
        );

        // RemoveClientTorrent removes and is a no-op while the pair is tracked.
        let client_worker = RemoveClientTorrent::new(service.clone());
        let tracked = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Tracked".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("tracked".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let job = make_job(
            "Mydia.Jobs.RemoveClientTorrent",
            json!({"client": "mock-transmission", "client_id": "tracked", "delete_files": true}),
            1,
            5,
        );
        assert_eq!(client_worker.perform(&job).await, Outcome::Ok);
        assert!(
            !mock
                .removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, _)| id == "tracked")
        );

        service.delete_download(tracked.id.0).await.unwrap();
        assert_eq!(client_worker.perform(&job).await, Outcome::Ok);
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "tracked" && *delete)
        );
    }
}
