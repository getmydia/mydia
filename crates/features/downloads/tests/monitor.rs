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

use crate::common;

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
use mydia_db::harness::{backends, execute_all};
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

async fn add_named_transmission_config(
    ctx: &common::Ctx,
    name: &str,
    url: &str,
    remove_completed: bool,
    enabled: bool,
) -> String {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            enabled: Some(enabled),
            remove_completed: Some(remove_completed),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .id
}

async fn add_transmission_config(ctx: &common::Ctx, url: &str, remove_completed: bool) -> String {
    add_named_transmission_config(ctx, "mock-transmission", url, remove_completed, true).await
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
        "files": [{"name": format!("{name}.mkv")}]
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
async fn download_monitor_adopts_renamed_client_and_clears_orphan_state() {
    for backend in backends() {
        let hash = "renamed-hash";
        let (url, _state) = spawn_mock(json!([torrent(hash, "Renamed", 4, 0.5)])).await;
        let ctx = ctx(backend).await;
        add_named_transmission_config(&ctx, "new-client", &url, false, true).await;
        let service = &ctx.service;
        let now = UtcSeconds::new(ctx.clock.now());
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Renamed".to_owned(),
                download_client: Some("old-client".to_owned()),
                download_client_id: Some(hash.to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(row.clone(), |active| {
                active.error_message = Set(Some(
                    "Download client 'old-client' is no longer configured in Mydia.".to_owned(),
                ));
                active.import_failure_reason = Set(Some("no_client".to_owned()));
                active.import_last_error = Set(Some(
                    "Download client 'old-client' is no longer configured in Mydia.".to_owned(),
                ));
                active.import_failed_at = Set(Some(now));
                active.import_next_retry_at = Set(Some(now));
            })
            .await
            .unwrap();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.download_client.as_deref(),
            Some("new-client"),
            "{backend:?}"
        );
        assert_eq!(updated.error_message, None, "{backend:?}");
        assert_eq!(updated.import_failure_reason, None, "{backend:?}");
        assert_eq!(updated.import_last_error, None, "{backend:?}");
        assert_eq!(updated.import_failed_at, None, "{backend:?}");
        assert_eq!(updated.import_next_retry_at, None, "{backend:?}");
        assert_eq!(
            service.list_downloads().await.unwrap().len(),
            1,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn download_monitor_heals_disabled_then_enabled_client() {
    for backend in backends() {
        let hash = "heal-hash";
        let (url, _state) = spawn_mock(json!([torrent(hash, "Healed", 4, 0.5)])).await;
        let ctx = ctx(backend).await;
        let client_id = add_named_transmission_config(&ctx, "qbit", &url, false, false).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Healed".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some(hash.to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let parked = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            parked.import_failure_reason.as_deref(),
            Some("no_client"),
            "{backend:?}"
        );
        assert!(
            parked
                .error_message
                .as_deref()
                .unwrap_or("")
                .contains("is disabled in Mydia"),
            "{backend:?}"
        );

        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(parked, |active| {
                active.import_last_error = Set(Some("disabled".to_owned()));
                active.import_failed_at = Set(Some(now));
                active.import_next_retry_at = Set(Some(now));
            })
            .await
            .unwrap();
        service
            .update_client_config(
                &client_id,
                ClientConfigInput {
                    enabled: Some(true),
                    ..ClientConfigInput::default()
                },
            )
            .await
            .unwrap();

        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let healed = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            healed.download_client.as_deref(),
            Some("qbit"),
            "{backend:?}"
        );
        assert_eq!(healed.error_message, None, "{backend:?}");
        assert_eq!(healed.import_failure_reason, None, "{backend:?}");
        assert_eq!(healed.import_last_error, None, "{backend:?}");
        assert_eq!(healed.import_failed_at, None, "{backend:?}");
        assert_eq!(healed.import_next_retry_at, None, "{backend:?}");
    }
}

#[tokio::test]
async fn download_monitor_adopts_legacy_prefix_orphan_on_own_client() {
    for backend in backends() {
        let hash = "legacy-hash";
        let (url, _state) = spawn_mock(json!([torrent(hash, "Legacy", 4, 0.5)])).await;
        let ctx = ctx(backend).await;
        add_named_transmission_config(&ctx, "qbit", &url, false, true).await;
        let service = &ctx.service;
        let legacy_message = "Removed from download client 'qbit' before import completed. \
                              The download may have been manually deleted, or the client may \
                              have encountered an error.";
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Legacy".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some(hash.to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.error_message = Set(Some(legacy_message.to_owned()));
                active.import_last_error = Set(Some(legacy_message.to_owned()));
                active.import_failed_at = Set(Some(now));
                active.import_next_retry_at = Set(Some(now));
            })
            .await
            .unwrap();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.download_client.as_deref(),
            Some("qbit"),
            "{backend:?}"
        );
        assert_eq!(updated.error_message, None, "{backend:?}");
        assert_eq!(updated.import_failure_reason, None, "{backend:?}");
        assert_eq!(updated.import_last_error, None, "{backend:?}");
        assert_eq!(updated.import_failed_at, None, "{backend:?}");
        assert_eq!(updated.import_next_retry_at, None, "{backend:?}");
    }
}

#[tokio::test]
async fn download_monitor_tags_legacy_orphan_for_grouping() {
    for backend in backends() {
        let (url, _state) = spawn_mock(json!([])).await;
        let ctx = ctx(backend).await;
        add_named_transmission_config(&ctx, "kept", &url, false, true).await;
        let service = &ctx.service;
        let legacy_message = "Removed from download client 'qbit-old' before import completed. \
                              The download may have been manually deleted, or the client may \
                              have encountered an error.";
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Legacy".to_owned(),
                download_client: Some("qbit-old".to_owned()),
                download_client_id: Some("legacy-tag-hash".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(row.clone(), |active| {
                active.error_message = Set(Some(legacy_message.to_owned()));
            })
            .await
            .unwrap();
        let mut activity = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let updated = service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            updated.import_failure_reason.as_deref(),
            Some("no_client"),
            "{backend:?}"
        );
        assert_eq!(
            updated.error_message.as_deref(),
            Some(legacy_message),
            "{backend:?}"
        );
        let mut kinds = Vec::new();
        while let Ok(event) = activity.try_recv() {
            kinds.push(event.kind);
        }
        assert!(
            !kinds.iter().any(|kind| kind == "download.failed"),
            "{backend:?} {kinds:?}"
        );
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
async fn download_monitor_restarts_only_lost_imports() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let service = &ctx.service;
        let hours_ago = |hours| UtcSeconds::new(ctx.clock.now() - Duration::hours(hours));
        let failed = async |title: &str, retry_at: Option<UtcSeconds>| {
            let row = service
                .create_download(mydia_downloads::history::NewDownload {
                    title: title.to_owned(),
                    ..Default::default()
                })
                .await
                .unwrap();
            service
                .update_download(row, |active| {
                    active.completed_at = Set(Some(hours_ago(9)));
                    active.import_failed_at = Set(Some(hours_ago(8)));
                    active.import_last_error = Set(Some("disk full".to_owned()));
                    active.import_next_retry_at = Set(retry_at);
                })
                .await
                .unwrap()
                .id
                .0
        };
        let import = async |id: uuid::Uuid, file: &str| {
            // As an earlier version queued it, without a `partial` key.
            let args = json!({
                "download_id": id,
                "target_files": [{"path": file, "episode_id": null}],
            });
            let job = mydia_library::imports::MEDIA_IMPORT.new_job(args);
            ctx.jobs.insert(job).await.unwrap().job.id
        };
        let overdue = failed("Overdue", Some(hours_ago(5))).await;
        let died = failed("Died", Some(hours_ago(5))).await;
        let waiting = failed("Waiting", Some(hours_ago(5))).await;
        let due_soon = failed("Due", Some(hours_ago(0))).await;
        let given_up = failed("Given up", None).await;
        // The server stopped while this one ran.
        let dead = import(died, "/dl/chosen.mkv").await;
        let sql = format!("UPDATE oban_jobs SET state = 'executing' WHERE id = {dead}");
        execute_all(ctx.db.db(), &[&sql]).await;
        import(waiting, "/dl/waiting.mkv").await;

        let mut activity = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        // The restarted imports wait, so the next poll leaves them alone.
        for _ in 0..2 {
            assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        }

        let imports: Vec<(Value, String, Value)> = job_rows(&ctx.db)
            .await
            .into_iter()
            .filter(|(worker, _, _, _)| worker == "Mydia.Jobs.MediaImport")
            .map(|(_, _, state, args)| (args["download_id"].clone(), state, args))
            .collect();
        let of = |id: uuid::Uuid| -> Vec<&str> {
            imports
                .iter()
                .filter(|(download, _, _)| *download == json!(id))
                .map(|(_, state, _)| state.as_str())
                .collect()
        };
        assert_eq!(of(overdue), ["available"], "{backend:?}");
        assert_eq!(of(died), ["cancelled", "available"], "{backend:?}");
        assert_eq!(of(waiting), ["available"], "{backend:?}");
        assert!(of(due_soon).is_empty(), "{backend:?}");
        assert!(of(given_up).is_empty(), "{backend:?}");
        // The files the operator had chosen are still the ones to import.
        let restarted = imports
            .iter()
            .rfind(|(download, _, _)| *download == json!(died));
        assert_eq!(
            restarted.unwrap().2["target_files"][0]["path"],
            "/dl/chosen.mkv"
        );
        let row = service.get_download(overdue).await.unwrap().unwrap();
        assert_eq!(row.import_last_error.as_deref(), Some("disk full"));
        let kinds: Vec<_> = std::iter::from_fn(|| activity.try_recv().ok())
            .map(|event| event.kind)
            .collect();
        assert!(
            !kinds.iter().any(|kind| kind == "download.failed"),
            "{backend:?} {kinds:?}"
        );
    }
}

#[tokio::test]
async fn download_monitor_keeps_a_finished_download_whose_torrent_errors() {
    for backend in backends() {
        let (url, _state) = spawn_mock(json!([torrent("moved", "Moved", 9, 1.0)])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Moved".to_owned(),
                indexer: Some("TestIndexer".to_owned()),
                metadata: Some(json!({"guid": "g-moved"})),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("moved".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(ctx.clock.now());
        service
            .update_download(row.clone(), |active| {
                active.completed_at = Set(Some(now));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let kept = service.get_download(row.id.0).await.unwrap();
        let kept = kept.expect("the download is kept");
        assert_eq!(kept.error_message, None, "{backend:?}");
        assert!(
            service
                .list_blacklist(None, 10, 0)
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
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

const TS: &str = "2026-01-01T00:00:00Z";

async fn insert_media_item(db: &mydia_db::Db, id: uuid::Uuid, kind: &str, title: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 2024, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

fn torrent_with_files(id: &str, name: &str, status: i64, percent: f64, files: Value) -> Value {
    let mut value = torrent(id, name, status, percent);
    value["files"] = files;
    value
}

#[tokio::test]
async fn download_monitor_rejects_bad_content_before_completion_and_records_cap() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([torrent_with_files(
            "badcontent",
            "BadContent",
            4,
            0.5,
            json!([{"name": "BadContent.exe"}]),
        )]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Movie").await;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                title: "BadContent".to_owned(),
                indexer: Some("idx".to_owned()),
                metadata: Some(json!({"guid": "bad-content-guid"})),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("badcontent".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        let blacklist = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(blacklist.len(), 1, "{backend:?}");
        assert_eq!(blacklist[0].failure_reason, "no_importable_files");
        assert_eq!(blacklist[0].guid, "bad-content-guid");
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "badcontent" && *delete)
        );
        let jobs = job_rows(&ctx.db).await;
        assert!(
            jobs.iter()
                .any(|(worker, _, _, args)| worker == "Mydia.Jobs.MovieSearch"
                    && args["media_item_id"] == json!(movie)),
            "{backend:?}"
        );
        let backoff = mydia_indexers::backoff::SearchBackoffs::new(ctx.db.db().clone())
            .info("auto_reject", movie, None)
            .await
            .unwrap()
            .expect("auto_reject failure recorded");
        assert_eq!(backoff.failure_count, 1, "{backend:?}");
        assert_eq!(
            backoff.last_failure_reason.as_deref(),
            Some("no_importable_files")
        );
    }
}

#[tokio::test]
async fn download_monitor_suppresses_auto_reject_at_cap_and_leaves_download_alone() {
    for backend in backends() {
        let (url, _mock) = spawn_mock(json!([torrent_with_files(
            "cap",
            "Cap",
            4,
            0.5,
            json!([{"name": "Cap.exe"}]),
        )]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Movie").await;
        execute_all(
            ctx.db.db(),
            &[&format!(
                "INSERT INTO search_backoffs (id, resource_type, resource_id, failure_count, inserted_at, updated_at) \
                 VALUES ('{}', 'auto_reject', '{movie}', 3, '{TS}', '{TS}')",
                uuid::Uuid::new_v4()
            )],
        )
        .await;
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                title: "Cap".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("cap".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let mut events = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let kept = service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(kept.content_checked_at.is_some(), "{backend:?}");
        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            kinds.push(event.kind);
        }
        assert!(
            kinds
                .iter()
                .any(|kind| kind == "download.auto_reject_suppressed"),
            "{backend:?} {kinds:?}"
        );
        assert!(
            service
                .list_blacklist(None, 10, 0)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn download_monitor_sweeps_completed_junk_downloads() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([torrent_with_files(
            "junk",
            "Junk",
            5,
            1.0,
            json!([{"name": "Junk.exe"}]),
        )]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Movie").await;
        let now = UtcSeconds::new(ctx.clock.now());
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                title: "Junk".to_owned(),
                indexer: Some("idx".to_owned()),
                metadata: Some(json!({
                    "guid": "junk-guid",
                    "import_candidates": [{
                        "path": "/downloads/Junk/Junk.exe",
                        "name": "Junk.exe",
                        "size": 100,
                        "skip_reason": "not_video_extension"
                    }]
                })),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("junk".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(row.clone(), |active| {
                active.completed_at = Set(Some(now));
                active.import_failed_at = Set(Some(now));
                active.import_failure_reason = Set(Some("no_importable_files".to_owned()));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        let blacklist = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(blacklist.len(), 1, "{backend:?}");
        assert_eq!(blacklist[0].failure_reason, "no_importable_files");
        assert_eq!(blacklist[0].guid, "junk-guid");
        assert!(
            mock.removed
                .lock()
                .unwrap()
                .iter()
                .any(|(id, delete)| id == "junk" && *delete)
        );
        let jobs = job_rows(&ctx.db).await;
        assert!(
            jobs.iter()
                .any(|(worker, _, _, args)| worker == "Mydia.Jobs.MovieSearch"
                    && args["media_item_id"] == json!(movie)),
            "{backend:?}"
        );
    }
}

/// Elixir's `sweepable_junk?` only needs `in_client?` non-nil: a torrent the
/// client already dropped (`Some(false)`) is still rejected, not left forever.
#[tokio::test]
async fn download_monitor_sweeps_junk_already_removed_from_the_client() {
    for backend in backends() {
        let (url, _mock) = spawn_mock(json!([])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Movie").await;
        let now = UtcSeconds::new(ctx.clock.now());
        let row = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                title: "Junk".to_owned(),
                indexer: Some("idx".to_owned()),
                metadata: Some(json!({
                    "guid": "junk-guid",
                    "import_candidates": [{
                        "path": "/downloads/Junk/Junk.exe",
                        "name": "Junk.exe",
                        "size": 100,
                        "skip_reason": "not_video_extension"
                    }]
                })),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("junk".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(row.clone(), |active| {
                active.completed_at = Set(Some(now));
                active.import_failed_at = Set(Some(now));
                active.import_failure_reason = Set(Some("no_importable_files".to_owned()));
            })
            .await
            .unwrap();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        assert!(service.get_download(row.id.0).await.unwrap().is_none());
        let blacklist = service.list_blacklist(None, 10, 0).await.unwrap();
        assert_eq!(blacklist.len(), 1, "{backend:?}");
        assert_eq!(blacklist[0].failure_reason, "no_importable_files");
        assert_eq!(blacklist[0].guid, "junk-guid");
        let jobs = job_rows(&ctx.db).await;
        assert!(
            jobs.iter()
                .any(|(worker, _, _, args)| worker == "Mydia.Jobs.MovieSearch"
                    && args["media_item_id"] == json!(movie)),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn download_events_carry_media_context_and_publish_on_the_bus() {
    for backend in backends() {
        let (url, _mock) = spawn_mock(json!([
            torrent("event-done", "EventDone", 6, 1.0),
            torrent("event-bad", "EventBad", 9, 0.0),
        ]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Dune").await;
        let bad_movie = uuid::Uuid::new_v4();
        insert_media_item(ctx.db.db(), bad_movie, "movie", "Other").await;

        let mut started = ctx.events.subscribe::<mydia_downloads::DownloadStarted>();
        let mut updated = ctx.events.subscribe::<mydia_downloads::DownloadUpdated>();
        let mut completed = ctx.events.subscribe::<mydia_downloads::DownloadCompleted>();
        let mut failed = ctx.events.subscribe::<mydia_downloads::DownloadFailed>();
        let mut activity = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();

        let done = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(movie),
                title: "Dune".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("event-done".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let bad = service
            .create_download(mydia_downloads::history::NewDownload {
                media_item_id: Some(bad_movie),
                title: "Other".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("event-bad".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(started.try_recv().unwrap().download_id, done.id.0);
        assert_eq!(updated.try_recv().unwrap().download_id, done.id.0);
        let _ = started.try_recv();
        let _ = updated.try_recv();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let completed_event = completed.try_recv().unwrap();
        assert_eq!(completed_event.download_id, done.id.0);
        assert_eq!(completed_event.status, "completed");
        let failed_event = failed.try_recv().unwrap();
        assert_eq!(failed_event.download_id, bad.id.0);
        assert_eq!(failed_event.status, "failed");
        assert!(failed_event.error_message.is_some());

        let mut records = Vec::new();
        while let Ok(event) = activity.try_recv() {
            records.push(event);
        }
        let completed_record = records
            .iter()
            .find(|record| record.kind == "download.completed" && record.resource_id == Some(movie))
            .expect("completed activity record");
        assert_eq!(completed_record.metadata["media_title"], json!("Dune"));
        assert_eq!(completed_record.metadata["media_type"], json!("movie"));
        let failed_record = records
            .iter()
            .find(|record| {
                record.kind == "download.failed" && record.resource_id == Some(bad_movie)
            })
            .expect("failed activity record");
        assert_eq!(failed_record.metadata["media_title"], json!("Other"));
        assert!(failed_record.metadata["error_message"].is_string());
    }
}

/// An imported row in the mock client.
async fn imported_row(ctx: &common::Ctx, id: &str) -> uuid::Uuid {
    let service = &ctx.service;
    let row = service
        .create_download(mydia_downloads::history::NewDownload {
            title: id.to_owned(),
            download_client: Some("mock-transmission".to_owned()),
            download_client_id: Some(id.to_owned()),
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
    row.id.0
}

#[tokio::test]
async fn the_monitor_notes_imported_torrents_that_left_their_client() {
    for backend in backends() {
        let seeding = || torrent("there", "There", 6, 1.0);
        let (url, mock) = spawn_mock(json!([seeding()])).await;
        let ctx = ctx(backend).await;
        let config = add_transmission_config(&ctx, &url, false).await;
        let there = imported_row(&ctx, "there").await;
        let gone = imported_row(&ctx, "gone").await;
        let worker = DownloadMonitor::new(ctx.service.clone());
        let poll = async || {
            let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
            assert_eq!(worker.perform(&job).await, Outcome::Ok);
        };
        let left = async |id| {
            let row = ctx.service.get_download(id).await.unwrap().unwrap();
            row.client_removed_at.is_some()
        };

        poll().await;
        assert!(!left(there).await, "{backend:?}");
        assert!(left(gone).await, "{backend:?}");

        // A torrent that is back, as after its client restarted, counts again.
        *mock.torrents.lock().unwrap() = json!([]);
        poll().await;
        assert!(left(there).await, "{backend:?}");
        *mock.torrents.lock().unwrap() = json!([seeding()]);
        poll().await;
        assert!(!left(there).await, "{backend:?}");

        // A client that does not answer says nothing.
        ctx.service
            .update_client_config(
                &config,
                ClientConfigInput {
                    port: Some(i32::from(mydia_core::test_support::refused_addr().port())),
                    ..ClientConfigInput::default()
                },
            )
            .await
            .unwrap();
        poll().await;
        assert!(!left(there).await, "{backend:?}");
        assert!(left(gone).await, "{backend:?}");
    }
}

#[tokio::test]
async fn removing_or_dismissing_an_import_keeps_its_record() {
    for backend in backends() {
        let (url, mock) = spawn_mock(json!([])).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url, false).await;
        let service = &ctx.service;
        let row = async |id| service.get_download(id).await.unwrap();

        // Delete in the Imported view.
        let cleared = imported_row(&ctx, "cleared").await;
        service
            .request_removal(cleared, RemovalKind::Clear, true)
            .await
            .unwrap();
        service.perform_removal(cleared, true).await.unwrap();
        let record = row(cleared).await.unwrap();
        assert!(record.client_removed_at.is_some(), "{backend:?}");
        assert!(record.removal_requested_at.is_none(), "{backend:?}");
        assert_eq!(record.download_client_id, None, "{backend:?}");
        assert_eq!(mock.removed.lock().unwrap().len(), 1, "{backend:?}");

        // A rejected release was wrong, so its record goes.
        let rejected = imported_row(&ctx, "rejected").await;
        service
            .request_removal(rejected, RemovalKind::Reject, true)
            .await
            .unwrap();
        service.perform_removal(rejected, true).await.unwrap();
        assert!(row(rejected).await.is_none(), "{backend:?}");

        // Dismissing a failed re-match leaves the torrent with its download.
        let failed = imported_row(&ctx, "failed").await;
        let now = UtcSeconds::new(ctx.clock.now());
        let before = service
            .update_download(row(failed).await.unwrap(), |active| {
                active.import_failed_at = Set(Some(now));
            })
            .await
            .unwrap();
        service.dismiss_download(before).await.unwrap();
        let after = row(failed).await.unwrap();
        assert!(after.import_failed_at.is_none(), "{backend:?}");
        assert_eq!(after.download_client_id.as_deref(), Some("failed"));

        // Files left to match by hand: Remove After Import must not delete them.
        let unresolved = imported_row(&ctx, "unresolved").await;
        let before = service
            .update_download(row(unresolved).await.unwrap(), |active| {
                active.match_status = Set(Some("unresolved_files".to_owned()));
            })
            .await
            .unwrap();
        service.dismiss_download(before).await.unwrap();
        let after = row(unresolved).await.unwrap();
        assert_eq!(after.match_status, None, "{backend:?}");
        assert_eq!(after.download_client_id, None, "{backend:?}");

        // With nothing wrong, the record itself is removed from the history.
        service.dismiss_download(after).await.unwrap();
        assert!(row(unresolved).await.is_none(), "{backend:?}");
    }
}
