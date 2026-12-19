//! Untracked-torrent matching from `DownloadMonitor` against a fake
//! Transmission RPC server: adoption, the adoption confidence bar and the
//! duplicate/already-imported filters.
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
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::ClientConfigInput;
use mydia_jobs::{Outcome, Worker as _};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Default)]
struct MockState {
    torrents: Arc<Mutex<Value>>,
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
        _ => json!({"result": "success"}),
    };
    Json(response).into_response()
}

async fn spawn_mock(torrents: Value) -> String {
    let state = MockState {
        torrents: Arc::new(Mutex::new(torrents)),
    };
    let app = Router::new()
        .route("/transmission/rpc", post(mock_rpc))
        .with_state(state);
    spawn_router(app).await
}

async fn add_transmission_config(ctx: &common::Ctx, url: &str) {
    let parsed = url::Url::parse(url).unwrap();
    ctx.service
        .create_client_config(ClientConfigInput {
            name: Some("mock-transmission".to_owned()),
            client_type: Some("transmission".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            remove_completed: Some(false),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap();
}

fn torrent(id: &str, name: &str) -> Value {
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
        "labels": [],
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

async fn insert_episode(db: &mydia_db::Db, id: Uuid, show: Uuid, season: i32, episode: i32) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {episode}, true, '{TS}', '{TS}')"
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

fn metadata_of(row: &mydia_downloads::entities::downloads::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or(Value::Null)
}

#[tokio::test]
async fn download_monitor_adopts_untracked_torrents_and_records_activity() {
    for backend in backends() {
        let url = spawn_mock(json!([
            torrent("adopt-matrix", "The.Matrix.1999.1080p.BluRay.x264-GROUP"),
            torrent("low-zephyr", "Zephyr.Station.2031.1080p.WEB-DL.x265"),
            torrent(
                "already-imported",
                "The.Matrix.1999.1080p.BluRay.x264-GROUP"
            ),
            torrent("tracked", "Tracked.Movie.2000.1080p.BluRay"),
            torrent("tv-adopt", "From.S04E07.1080p.WEB.h264-GROUP"),
        ]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url).await;
        let service = &ctx.service;

        let matrix = Uuid::new_v4();
        insert_media_item(ctx.db.db(), matrix, "movie", "The Matrix", 1999).await;
        let zephyr = Uuid::new_v4();
        insert_media_item(ctx.db.db(), zephyr, "movie", "Zephyr Station", 2030).await;
        let show = Uuid::new_v4();
        insert_media_item(ctx.db.db(), show, "tv_show", "From", 2022).await;
        let episode = Uuid::new_v4();
        insert_episode(ctx.db.db(), episode, show, 4, 7).await;
        insert_imported_file(ctx.db.db(), matrix, "mock-transmission", "already-imported").await;

        let tracked = service
            .create_download(mydia_downloads::history::NewDownload {
                title: "Tracked Movie".to_owned(),
                download_client: Some("mock-transmission".to_owned()),
                download_client_id: Some("tracked".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let mut activity = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        let downloads = service.list_downloads().await.unwrap();
        let adopted = downloads
            .iter()
            .find(|row| row.download_client_id.as_deref() == Some("adopt-matrix"))
            .expect("matched untracked torrent adopted");
        assert_eq!(
            adopted.media_item_id.as_ref().map(|id| id.0),
            Some(matrix),
            "{backend:?}"
        );
        assert!(adopted.episode_id.is_none());
        assert_eq!(adopted.title, "The.Matrix.1999.1080p.BluRay.x264-GROUP");
        assert_eq!(adopted.indexer.as_deref(), Some("manual"));
        assert_eq!(
            adopted.download_client.as_deref(),
            Some("mock-transmission")
        );
        assert!(adopted.download_url.is_none());
        let metadata = metadata_of(adopted);
        assert_eq!(metadata["size"], json!(200));
        assert_eq!(metadata["seeders"], Value::Null);
        assert_eq!(metadata["leechers"], Value::Null);
        assert_eq!(metadata["quality"], json!("1080p"));
        assert_eq!(metadata["source"], json!("BluRay"));
        assert_eq!(metadata["codec"], json!("x264"));
        assert_eq!(metadata["matched_from_client"], json!(true));
        let confidence = metadata["match_confidence"].as_f64().unwrap();
        assert!(confidence >= 0.9, "{confidence}");
        assert!(
            metadata["match_reason"]
                .as_str()
                .unwrap()
                .contains("Matched 'The Matrix' (1999)")
        );

        let tv = downloads
            .iter()
            .find(|row| row.download_client_id.as_deref() == Some("tv-adopt"))
            .expect("matched untracked TV episode adopted");
        assert_eq!(tv.media_item_id.as_ref().map(|id| id.0), Some(show));
        assert_eq!(tv.episode_id.as_ref().map(|id| id.0), Some(episode));
        assert!(metadata_of(tv)["match_confidence"].as_f64().unwrap() >= 0.9);

        assert!(
            downloads
                .iter()
                .all(|row| row.download_client_id.as_deref() != Some("low-zephyr")),
            "below-threshold torrent not adopted: {backend:?}"
        );
        assert!(
            downloads
                .iter()
                .all(|row| row.download_client_id.as_deref() != Some("already-imported")),
            "already-imported torrent not adopted: {backend:?}"
        );
        let tracked_rows: Vec<_> = downloads
            .iter()
            .filter(|row| row.download_client_id.as_deref() == Some("tracked"))
            .collect();
        assert_eq!(tracked_rows.len(), 1, "{backend:?}");
        assert_eq!(tracked_rows[0].id.0, tracked.id.0);

        let mut records = Vec::new();
        while let Ok(record) = activity.try_recv() {
            records.push(record);
        }
        let adopted_kinds: Vec<_> = records
            .iter()
            .filter(|record| record.kind == "download.adopted")
            .collect();
        assert_eq!(adopted_kinds.len(), 2, "{backend:?} {records:?}");
        let matrix_record = adopted_kinds
            .iter()
            .find(|record| record.resource_id == Some(matrix))
            .expect("adoption activity for the movie");
        assert_eq!(matrix_record.resource_type.as_deref(), Some("media_item"));
        assert_eq!(matrix_record.actor_type.as_deref(), Some("system"));
        assert_eq!(matrix_record.actor_id.as_deref(), Some("download_monitor"));
        assert_eq!(matrix_record.metadata["media_title"], json!("The Matrix"));
        assert_eq!(matrix_record.metadata["media_type"], json!("movie"));
        assert!(matrix_record.metadata["match_confidence"].as_f64().unwrap() >= 0.9);
        let tv_record = adopted_kinds
            .iter()
            .find(|record| record.resource_id == Some(show))
            .expect("adoption activity for the show");
        assert_eq!(tv_record.metadata["media_title"], json!("From"));
        assert_eq!(tv_record.metadata["media_type"], json!("tv_show"));
    }
}

#[tokio::test]
async fn download_monitor_ignores_untracked_torrent_below_adoption_confidence() {
    for backend in backends() {
        let url = spawn_mock(json!([torrent(
            "low-zephyr",
            "Zephyr.Station.2031.1080p.WEB-DL.x265",
        )]))
        .await;
        let ctx = ctx(backend).await;
        add_transmission_config(&ctx, &url).await;
        let service = &ctx.service;
        let zephyr = Uuid::new_v4();
        insert_media_item(ctx.db.db(), zephyr, "movie", "Zephyr Station", 2030).await;

        let mut activity = ctx
            .events
            .subscribe::<mydia_events::activity::ActivityRecord>();
        let worker = DownloadMonitor::new(service.clone());
        let job = make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5);
        assert_eq!(worker.perform(&job).await, Outcome::Ok, "{backend:?}");

        assert!(
            service.list_downloads().await.unwrap().is_empty(),
            "a match below the adoption confidence bar writes nothing: {backend:?}"
        );
        let mut kinds = Vec::new();
        while let Ok(record) = activity.try_recv() {
            kinds.push(record.kind);
        }
        assert!(
            !kinds.iter().any(|kind| kind == "download.adopted"),
            "{backend:?} {kinds:?}"
        );
    }
}
