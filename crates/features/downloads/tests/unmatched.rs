//! The `DownloadMonitor`'s unmatched-torrent scan against a fake Transmission
//! RPC server: the cached scan lists torrents Mydia does not track, drops
//! tracked and already-imported ones, applies the client's `external_torrents`
//! setting, and records failed clients.
#![allow(
    clippy::float_cmp,
    clippy::match_same_arms,
    clippy::unused_async,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::{ctx, job_rows, make_job, spawn_router};
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::DownloadsError;
use mydia_downloads::history::NewDownload;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::{ClientConfigInput, DownloadState};
use mydia_downloads::unmatched::{UnmatchedScan, stable_id};
use mydia_jobs::{Outcome, Worker as _};
use mydia_release_parser::MediaType;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockState {
    torrents: Arc<Mutex<Value>>,
    fail_torrent_get: bool,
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
    if method == "torrent-get" && state.fail_torrent_get {
        return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
    }
    if method == "torrent-remove" {
        let removed = body["arguments"]["ids"][0].clone();
        if let Value::Array(torrents) = &mut *state.torrents.lock().unwrap() {
            torrents.retain(|torrent| torrent["hashString"] != removed);
        }
    }
    let response = match method {
        "session-get" => json!({
            "result": "success",
            "arguments": {"version": "4.0.5", "rpc-version": 17}
        }),
        "torrent-get" => json!({
            "result": "success",
            "arguments": {"torrents": state.torrents.lock().unwrap().clone()}
        }),
        _ => json!({"result": "success"}),
    };
    Json(response).into_response()
}

async fn spawn_mock(torrents: Value, fail_torrent_get: bool) -> String {
    let state = MockState {
        torrents: Arc::new(Mutex::new(torrents)),
        fail_torrent_get,
    };
    let app = Router::new()
        .route("/transmission/rpc", post(mock_rpc))
        .with_state(state);
    spawn_router(app).await
}

async fn add_transmission_config(
    ctx: &common::Ctx,
    name: &str,
    url: &str,
    external_torrents: Option<&str>,
    category: Option<&str>,
) {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            remove_completed: Some(false),
            external_torrents: external_torrents.map(str::to_owned),
            category: category.map(str::to_owned),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
}

fn torrent(id: &str, name: &str, labels: &[&str]) -> Value {
    json!({
        "id": 1,
        "hashString": id,
        "name": name,
        "status": 6,
        "percentDone": 1.0,
        "rateDownload": 0,
        "rateUpload": 0,
        "downloadedEver": 200,
        "uploadedEver": 0,
        "totalSize": 200,
        "eta": -1,
        "uploadRatio": 0.0,
        "downloadDir": "/downloads",
        "addedDate": 1_700_000_000,
        "doneDate": 0,
        "secondsSeeding": 0,
        "labels": labels,
        "files": [{"name": format!("{name}.mkv")}]
    })
}

const TS: &str = "2026-01-01T00:00:00Z";

async fn insert_media_item(db: &mydia_db::Db, id: Uuid, kind: &str, title: &str, year: i32) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {year}, true, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_imported_file(db: &mydia_db::Db, media_item: Uuid, client: &str, client_id: &str) {
    let id = Uuid::new_v4();
    let metadata = json!({
        "download_client": client,
        "download_client_id": client_id,
    });
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, relative_path, size, metadata, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item}', 'chosen/{id}.mkv', 100, '{metadata}', '{TS}', '{TS}')"
        )],
    )
    .await;
}

#[tokio::test]
async fn download_monitor_refreshes_the_unmatched_scan() {
    for backend in backends() {
        let url = spawn_mock(
            json!([
                torrent(
                    "adopt-matrix",
                    "The.Matrix.1999.1080p.BluRay.x264-GROUP",
                    &[]
                ),
                torrent(
                    "unmatched-dune",
                    "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                    &[]
                ),
                torrent("iso", "ubuntu-24.04-desktop-amd64.iso", &[]),
                torrent("tracked", "Tracked.Movie.2000.1080p.BluRay", &[]),
                torrent("imported", "Imported.Movie.2001.1080p.BluRay", &[]),
            ]),
            false,
        )
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, "mock-transmission", &url, None, None).await;
        let service = &ctx.service;

        let matrix = Uuid::new_v4();
        insert_media_item(ctx.db.db(), matrix, "movie", "The Matrix", 1999).await;
        insert_imported_file(ctx.db.db(), matrix, "mock-transmission", "imported").await;
        service
            .create_download(NewDownload {
                title: "Tracked Movie".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("tracked".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let scan = service.unmatched_scan();
        assert_eq!(scan.scanned_at, Some(ctx.clock.now()), "{backend:?}");
        assert!(scan.failed_clients.is_empty(), "{backend:?}");

        // One list, whether the name reads as a release or not; the tracked,
        // imported and just-adopted torrents are not in it.
        let mut ids: Vec<&str> = scan.torrents.iter().map(|t| t.client_id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["iso", "unmatched-dune"], "{backend:?}");
        let found = |id: &str| scan.torrents.iter().find(|t| t.client_id == id).unwrap();
        let release = found("unmatched-dune");
        assert_eq!(release.client_name, "mock-transmission");
        assert_eq!(release.client_id, "unmatched-dune");
        assert_eq!(release.title, "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP");
        assert!(!release.excluded_by_policy);
        assert_eq!(release.id, stable_id("mock-transmission", "unmatched-dune"));
        assert_eq!(release.parsed.as_ref().unwrap().r#type, MediaType::Movie);

        let iso = found("iso");
        assert_eq!(iso.client_name, "mock-transmission");
        assert_eq!(iso.client_id, "iso");
        assert_eq!(iso.title, "ubuntu-24.04-desktop-amd64.iso");
        assert!(!iso.excluded_by_policy);
        assert_eq!(iso.parsed.as_ref().unwrap().r#type, MediaType::Unknown);
        assert!(iso.suggestions.is_empty());
        assert_eq!(iso.status, DownloadState::Seeding);
        assert_eq!(iso.progress, 100.0);
        assert_eq!(iso.size, 200);
        assert_eq!(iso.save_path, "/downloads/ubuntu-24.04-desktop-amd64.iso");

        let downloads = service.list_downloads().await.unwrap();
        assert!(
            downloads
                .iter()
                .any(|row| row.download_client_id.as_deref() == Some("adopt-matrix")),
            "the adopted torrent is tracked after the pass: {backend:?}"
        );

        // The cache is readable without I/O and findable by derived id.
        assert_eq!(service.find_unmatched_torrent(&iso.id).as_ref(), Some(iso));
        assert_eq!(
            service.find_unmatched_torrent(&release.id).as_ref(),
            Some(release)
        );
        assert!(service.find_unmatched_torrent("nope").is_none());
    }
}

#[tokio::test]
async fn unmatched_scan_applies_the_external_torrents_setting() {
    for backend in backends() {
        // ignore: a parseable movie release is listed, flagged, and is
        // not scored for suggestions.
        let url = spawn_mock(
            json!([torrent(
                "movie-ignored",
                "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                &["mydia"]
            )]),
            false,
        )
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(
            &ctx,
            "mock-transmission",
            &url,
            Some("ignore"),
            Some("mydia"),
        )
        .await;
        let worker = DownloadMonitor::new(ctx.service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let scan = ctx.service.unmatched_scan();
        assert_eq!(scan.torrents.len(), 1, "{backend:?}");
        assert_eq!(scan.torrents[0].client_id, "movie-ignored");
        assert!(scan.torrents[0].excluded_by_policy);
        assert!(scan.torrents[0].parsed.is_some());
        assert!(scan.torrents[0].suggestions.is_empty());

        // category_only: only a torrent carrying the configured category is
        // adopted; the other is listed too, flagged, still parsed.
        let url = spawn_mock(
            json!([
                torrent(
                    "movie-mydia",
                    "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                    &["mydia"]
                ),
                torrent(
                    "movie-other",
                    "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                    &["other"]
                ),
            ]),
            false,
        )
        .await;
        let ctx = common::ctx(backend).await;
        add_transmission_config(
            &ctx,
            "mock-transmission",
            &url,
            Some("category_only"),
            Some("mydia"),
        )
        .await;
        let worker = DownloadMonitor::new(ctx.service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");
        let scan = ctx.service.unmatched_scan();
        let mut listed: Vec<(&str, bool, bool)> = scan
            .torrents
            .iter()
            .map(|t| {
                (
                    t.client_id.as_str(),
                    t.excluded_by_policy,
                    t.parsed.is_some(),
                )
            })
            .collect();
        listed.sort_unstable();
        assert_eq!(
            listed,
            [("movie-mydia", false, true), ("movie-other", true, true)],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn unmatched_scan_records_failed_clients() {
    for backend in backends() {
        let url = spawn_mock(json!([]), true).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, "mock-transmission", &url, None, None).await;

        assert_eq!(ctx.service.unmatched_scan(), UnmatchedScan::empty());

        let scan = ctx.service.refresh_unmatched_torrents(None).await;
        assert_eq!(
            scan.failed_clients,
            vec!["mock-transmission".to_owned()],
            "{backend:?}"
        );
        assert!(scan.torrents.is_empty());
        assert!(scan.scanned_at.is_some());
        assert_eq!(ctx.service.unmatched_scan(), scan);
    }
}

#[tokio::test]
async fn an_adopted_torrent_is_tracked_and_queued_for_import() {
    for backend in backends() {
        let url = spawn_mock(
            json!([torrent(
                "h-1",
                "Quiet.Harbor.2024.1080p.WEB-DL.x264-GROUP",
                &[]
            )]),
            false,
        )
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, "mock-transmission", &url, None, None).await;
        let movie = Uuid::new_v4();
        insert_media_item(ctx.db.db(), movie, "movie", "Lighthouse Road", 2024).await;
        let scan = ctx.service.refresh_unmatched_torrents(None).await;
        let found = scan.torrents[0].clone();

        let row = ctx
            .service
            .adopt_unmatched_torrent(&found, movie, None)
            .await
            .unwrap();
        assert_eq!(row.indexer.as_deref(), Some("manual"));
        assert_eq!(row.download_client.as_deref(), Some("mock-transmission"));
        assert_eq!(row.download_client_id.as_deref(), Some("h-1"));
        assert_eq!(row.media_item_id.as_ref().map(|id| id.0), Some(movie));
        assert_eq!(row.match_status, None);
        let metadata: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(
            metadata,
            json!({"size": 200, "save_path": found.save_path, "matched_from_client": true})
        );
        let jobs = job_rows(&ctx.db).await;
        assert_eq!(jobs.len(), 1, "{backend:?} {jobs:?}");
        assert_eq!(jobs[0].0, "Mydia.Jobs.MediaImport");
        assert_eq!(
            jobs[0].3,
            json!({
                "download_id": row.id.0,
                "save_path": found.save_path,
                "cleanup_client": true,
                "use_hardlinks": true,
                "partial": false,
            })
        );
        assert!(ctx.service.find_unmatched_torrent(&found.id).is_none());

        // A second tab that still shows the torrent.
        let again = ctx
            .service
            .adopt_unmatched_torrent(&found, movie, None)
            .await;
        assert!(
            matches!(&again, Err(DownloadsError::Conflict(code)) if code == "already_tracked"),
            "{backend:?} {again:?}"
        );
        assert_eq!(job_rows(&ctx.db).await.len(), 1);
    }
}

#[tokio::test]
async fn a_removed_unmatched_torrent_leaves_the_client_and_the_scan() {
    for backend in backends() {
        let url = spawn_mock(
            json!([
                torrent("iso-1", "some-distribution-24.04-amd64.iso", &[]),
                torrent("iso-2", "other-distribution-12-amd64.iso", &[]),
            ]),
            false,
        )
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, "mock-transmission", &url, None, None).await;
        let scan = ctx.service.refresh_unmatched_torrents(None).await;
        let mut events = ctx.events.subscribe_all();

        ctx.service
            .remove_unmatched_torrent(&scan.torrents[0], false)
            .await
            .unwrap();
        assert_eq!(
            events.recv().await.unwrap().topic,
            "download.unmatched_updated"
        );
        let left = |scan: UnmatchedScan| -> Vec<String> {
            scan.torrents.into_iter().map(|t| t.client_id).collect()
        };
        assert_eq!(left(ctx.service.unmatched_scan()), ["iso-2"]);
        let rescanned = ctx.service.refresh_unmatched_torrents(None).await;
        assert_eq!(left(rescanned), ["iso-2"], "{backend:?}");
    }
}
