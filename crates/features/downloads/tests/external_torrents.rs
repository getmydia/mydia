//! The `DownloadMonitor`'s external-torrent scan against a fake Transmission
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
use common::{ctx, make_job, spawn_router};
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::external_torrents::{ExternalScan, ExternalTorrentKind, stable_id};
use mydia_downloads::history::NewDownload;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::{ClientConfigInput, DownloadState};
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
async fn download_monitor_refreshes_external_torrents_scan() {
    for backend in backends() {
        let url = spawn_mock(
            json!([
                torrent(
                    "adopt-matrix",
                    "The.Matrix.1999.1080p.BluRay.x264-GROUP",
                    &[]
                ),
                torrent(
                    "needs-dune",
                    "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP",
                    &[]
                ),
                torrent("ext-iso", "ubuntu-24.04-desktop-amd64.iso", &[]),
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

        let scan = service.external_scan();
        assert_eq!(scan.scanned_at, Some(ctx.clock.now()), "{backend:?}");
        assert!(scan.failed_clients.is_empty(), "{backend:?}");

        assert_eq!(
            scan.needs_matching.len(),
            1,
            "{backend:?} {:?}",
            scan.needs_matching
        );
        let needs = &scan.needs_matching[0];
        assert_eq!(needs.client_name, "mock-transmission");
        assert_eq!(needs.client_id, "needs-dune");
        assert_eq!(needs.title, "Dune.Part.Two.2024.2160p.WEB-DL.x265-GROUP");
        assert_eq!(needs.kind, ExternalTorrentKind::NeedsMatching);
        assert!(!needs.excluded_by_policy);
        assert_eq!(needs.id, stable_id("mock-transmission", "needs-dune"));
        assert_eq!(needs.parsed.as_ref().unwrap().r#type, MediaType::Movie);

        assert_eq!(scan.external.len(), 1, "{backend:?} {:?}", scan.external);
        let ext = &scan.external[0];
        assert_eq!(ext.client_name, "mock-transmission");
        assert_eq!(ext.client_id, "ext-iso");
        assert_eq!(ext.title, "ubuntu-24.04-desktop-amd64.iso");
        assert_eq!(ext.kind, ExternalTorrentKind::External);
        assert!(!ext.excluded_by_policy);
        assert_eq!(ext.parsed.as_ref().unwrap().r#type, MediaType::Unknown);
        assert!(ext.suggestions.is_empty());
        assert_eq!(ext.status, DownloadState::Seeding);
        assert_eq!(ext.progress, 100.0);
        assert_eq!(ext.size, 200);
        assert_eq!(ext.save_path, "/downloads/ubuntu-24.04-desktop-amd64.iso");

        // Tracked, imported and just-adopted torrents are not in the scan.
        for client_id in ["adopt-matrix", "tracked", "imported"] {
            assert!(
                scan.needs_matching
                    .iter()
                    .chain(scan.external.iter())
                    .all(|torrent| torrent.client_id != client_id),
                "{client_id} should not be in the scan: {backend:?}"
            );
        }
        let downloads = service.list_downloads().await.unwrap();
        assert!(
            downloads
                .iter()
                .any(|row| row.download_client_id.as_deref() == Some("adopt-matrix")),
            "the adopted torrent is tracked after the pass: {backend:?}"
        );

        // The cache is readable without I/O and findable by derived id.
        assert_eq!(service.find_external_torrent(&ext.id).as_ref(), Some(ext));
        assert_eq!(
            service.find_external_torrent(&needs.id).as_ref(),
            Some(needs)
        );
        assert!(service.find_external_torrent("nope").is_none());
    }
}

#[tokio::test]
async fn external_scan_applies_the_external_torrents_setting() {
    for backend in backends() {
        // ignore: a parseable movie release stays external, flagged, and is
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
        let scan = ctx.service.external_scan();
        assert!(scan.needs_matching.is_empty(), "{backend:?}");
        assert_eq!(scan.external.len(), 1, "{backend:?}");
        assert_eq!(scan.external[0].client_id, "movie-ignored");
        assert!(scan.external[0].excluded_by_policy);
        assert!(scan.external[0].parsed.is_some());
        assert!(scan.external[0].suggestions.is_empty());

        // category_only: only a torrent carrying the configured category is
        // adopted; the other renders under External, flagged, still parsed.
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
        let scan = ctx.service.external_scan();
        assert_eq!(scan.needs_matching.len(), 1, "{backend:?}");
        assert_eq!(scan.needs_matching[0].client_id, "movie-mydia");
        assert!(!scan.needs_matching[0].excluded_by_policy);
        assert_eq!(scan.external.len(), 1, "{backend:?}");
        assert_eq!(scan.external[0].client_id, "movie-other");
        assert!(scan.external[0].excluded_by_policy);
        assert!(scan.external[0].parsed.is_some());
    }
}

#[tokio::test]
async fn external_scan_records_failed_clients() {
    for backend in backends() {
        let url = spawn_mock(json!([]), true).await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, "mock-transmission", &url, None, None).await;

        assert_eq!(ctx.service.external_scan(), ExternalScan::empty());

        let scan = ctx.service.refresh_external_torrents(None).await;
        assert_eq!(
            scan.failed_clients,
            vec!["mock-transmission".to_owned()],
            "{backend:?}"
        );
        assert!(scan.needs_matching.is_empty());
        assert!(scan.external.is_empty());
        assert!(scan.scanned_at.is_some());
        assert_eq!(ctx.service.external_scan(), scan);
    }
}
