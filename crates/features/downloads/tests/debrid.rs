//! Debrid local fetcher and status transition against fake provider servers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use common::{ctx, job_rows, make_job, spawn_router};
use mydia_db::harness::backends;
use mydia_downloads::Downloads;
use mydia_downloads::history::{ListDownloads, NewDownload};
use mydia_downloads::importer::DownloadsImporter;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::ClientConfigInput;
use mydia_jobs::{Outcome, Worker as _};
use mydia_library::hooks::DownloadImporter as _;
use serde_json::{Value, json};
use uuid::Uuid;

async fn wait_for_save_path(service: &Downloads, id: Uuid) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let row = service.get_download(id).await.unwrap().unwrap();
        let metadata = row_metadata(&row);
        if let Some(path) = metadata.get("save_path").and_then(Value::as_str) {
            return path.to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "debrid fetcher did not finalize in time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn row_metadata(row: &mydia_downloads::entities::downloads::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}))
}

#[derive(Clone)]
struct RealDebridState {
    base: Arc<Mutex<String>>,
    payload: Arc<Vec<u8>>,
    unrestrict_calls: Arc<AtomicUsize>,
}

async fn rd_torrent_info(State(_): State<RealDebridState>, Path(_): Path<String>) -> Json<Value> {
    Json(json!({
        "status": "downloaded",
        "progress": 1.0,
        "filename": "Movie",
        "bytes": 100,
        "files": [],
        "links": ["https://hoster.example/link-1"]
    }))
}

async fn rd_unrestrict(State(state): State<RealDebridState>, body: Bytes) -> Json<Value> {
    assert!(String::from_utf8_lossy(&body).contains("link="));
    state.unrestrict_calls.fetch_add(1, Ordering::SeqCst);
    let base = state.base.lock().unwrap().clone();
    Json(json!({"download": format!("{base}/cdn/Movie%20Name.mkv")}))
}

async fn rd_cdn(State(state): State<RealDebridState>) -> impl IntoResponse {
    (StatusCode::OK, state.payload.as_ref().clone())
}

#[tokio::test]
async fn debrid_fetch_streams_a_ready_job_into_staging_and_completes_into_import() {
    for backend in backends() {
        let payload = b"debrid movie bytes".to_vec();
        let state = RealDebridState {
            base: Arc::new(Mutex::new(String::new())),
            payload: Arc::new(payload.clone()),
            unrestrict_calls: Arc::new(AtomicUsize::new(0)),
        };
        let router = Router::new()
            .route("/torrents/info/{id}", get(rd_torrent_info))
            .route("/unrestrict/link", post(rd_unrestrict))
            .route("/cdn/{name}", get(rd_cdn))
            .with_state(state.clone());
        let provider_url = spawn_router(router).await;
        state.base.lock().unwrap().clone_from(&provider_url);

        let staging = tempfile::tempdir().unwrap();
        let staging_stored = mydia_core::paths::to_stored(staging.path());
        let ctx = ctx(backend).await;
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("debrid".to_owned()),
                client_type: Some("debrid".to_owned()),
                enabled: Some(true),
                api_key: Some(format!("rd-key-{}", Uuid::new_v4())),
                download_directory: Some(staging_stored.clone()),
                connection_settings: Some(json!({
                    "provider": "real_debrid",
                    "base_url": provider_url,
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let row = ctx
            .service
            .create_download(NewDownload {
                title: "Movie".to_owned(),
                download_client: Some(config.name.clone()),
                download_client_id: Some("rd-1".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let cdn_url = format!("{provider_url}/cdn/Movie%20Name.mkv");
        ctx.service
            .list_downloads_with_status(&ListDownloads::default())
            .await
            .unwrap();
        let claimed = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        let claimed_metadata = row_metadata(&claimed);
        let urls = claimed_metadata["debrid_urls"].as_array().unwrap();
        assert_eq!(urls.len(), 1, "{backend:?}");
        assert_eq!(urls[0]["url"], json!(cdn_url), "{backend:?}");
        assert!(
            urls[0]["resolved_at"]
                .as_str()
                .is_some_and(|stamp| stamp.ends_with('Z')),
            "{backend:?}"
        );

        let save_path = wait_for_save_path(&ctx.service, row.id.0).await;
        let staging_dir = staging.path().join(row.id.0.to_string());
        assert_eq!(save_path, mydia_core::paths::to_stored(&staging_dir));
        assert_eq!(
            std::fs::read(staging_dir.join("Movie Name.mkv")).unwrap(),
            payload
        );

        let done = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        assert_eq!(
            done.bytes_pulled,
            Some(i64::try_from(payload.len()).unwrap()),
            "{backend:?}"
        );
        // The fetcher leaves completed_at for DownloadMonitor.
        assert!(done.completed_at.is_none(), "{backend:?}");
        let done_metadata = row_metadata(&done);
        assert_eq!(done_metadata["save_path"], json!(save_path));
        assert_eq!(done_metadata["debrid_urls"].as_array().unwrap().len(), 1);
        assert_eq!(state.unrestrict_calls.load(Ordering::SeqCst), 1);

        let views = ctx
            .service
            .list_downloads_with_status(&ListDownloads::default())
            .await
            .unwrap();
        let view = views.iter().find(|view| view.id == row.id.0).unwrap();
        assert_eq!(view.status, "completed", "{backend:?}");
        assert_eq!(view.save_path.as_deref(), Some(save_path.as_str()));
        assert_eq!(view.progress, 100.0);
        assert!(view.db_completed_at.is_none());
        assert_eq!(
            state.unrestrict_calls.load(Ordering::SeqCst),
            1,
            "a saved debrid download does not re-resolve URLs"
        );

        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        let files = importer.list_download_files(&record, None).await.unwrap();
        assert_eq!(files.len(), 1, "{backend:?}");
        assert!(
            files[0].path.ends_with("Movie Name.mkv"),
            "{backend:?}: {files:?}"
        );

        let monitor = DownloadMonitor::new(ctx.service.clone());
        let outcome = monitor
            .perform(&make_job("Mydia.Jobs.DownloadMonitor", json!({}), 1, 5))
            .await;
        assert!(matches!(outcome, Outcome::Ok), "{outcome:?}");

        let completed = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        assert!(completed.completed_at.is_some(), "{backend:?}");
        let jobs = job_rows(&ctx.db).await;
        assert!(
            jobs.iter().any(|(worker, _, _, args)| {
                worker == "Mydia.Jobs.MediaImport"
                    && args["download_id"] == json!(row.id.0)
                    && args["save_path"] == json!(save_path)
            }),
            "{backend:?}: {jobs:?}"
        );
    }
}

#[derive(Clone)]
struct TorBoxState {
    api_key: String,
    payload: Arc<Vec<u8>>,
}

async fn tb_list(
    State(state): State<TorBoxState>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let torrent = json!({
        "id": 55,
        "download_finished": true,
        "download_present": true,
        "download_state": "completed",
        "progress": 1.0,
        "name": "Movie",
        "size": state.payload.len(),
        "files": [{"id": 5}]
    });
    if query.contains_key("id") {
        Json(json!({"success": true, "data": torrent}))
    } else {
        Json(json!({"success": true, "data": [torrent]}))
    }
}

async fn tb_requestdl(
    State(state): State<TorBoxState>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    assert_eq!(
        query.get("token").map(String::as_str),
        Some(state.api_key.as_str())
    );
    assert_eq!(query.get("torrent_id").map(String::as_str), Some("55"));
    assert_eq!(query.get("file_id").map(String::as_str), Some("5"));
    assert_eq!(query.get("redirect").map(String::as_str), Some("true"));
    (StatusCode::OK, state.payload.as_ref().clone()).into_response()
}

#[tokio::test]
async fn torbox_descriptors_are_persisted_tokenless_and_materialized_at_fetch_time() {
    for backend in backends() {
        let payload = b"torbox movie bytes".to_vec();
        let api_key = format!("tb-secret-{}", Uuid::new_v4());
        let state = TorBoxState {
            api_key: api_key.clone(),
            payload: Arc::new(payload.clone()),
        };
        let router = Router::new()
            .route("/torrents/mylist", get(tb_list))
            .route("/torrents/requestdl", get(tb_requestdl))
            .with_state(state);
        let provider_url = spawn_router(router).await;
        let staging = tempfile::tempdir().unwrap();
        let staging_stored = mydia_core::paths::to_stored(staging.path());
        let ctx = ctx(backend).await;
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("debrid".to_owned()),
                client_type: Some("debrid".to_owned()),
                enabled: Some(true),
                api_key: Some(api_key),
                download_directory: Some(staging_stored),
                connection_settings: Some(json!({
                    "provider": "tor_box",
                    "base_url": provider_url,
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let row = ctx
            .service
            .create_download(NewDownload {
                title: "Movie".to_owned(),
                download_client: Some(config.name.clone()),
                download_client_id: Some("55".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        ctx.service
            .list_downloads_with_status(&ListDownloads::default())
            .await
            .unwrap();
        let claimed = ctx.service.get_download(row.id.0).await.unwrap().unwrap();
        let metadata = row_metadata(&claimed);
        assert_eq!(
            metadata["debrid_urls"],
            json!([{"provider": "torbox", "torrent_id": 55, "file_id": 5}]),
            "{backend:?}"
        );
        assert!(
            !metadata.to_string().contains("token="),
            "persisted metadata must not carry the API token"
        );

        let save_path = wait_for_save_path(&ctx.service, row.id.0).await;
        let staging_dir = staging.path().join(row.id.0.to_string());
        assert_eq!(save_path, mydia_core::paths::to_stored(&staging_dir));
        assert_eq!(
            std::fs::read(staging_dir.join("torbox-55-5.bin")).unwrap(),
            payload
        );
    }
}
