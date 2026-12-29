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
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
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
use mydia_downloads::clients::{AdapterConfig, ClientError, adapter_for};
use mydia_downloads::history::{ListDownloads, NewDownload};
use mydia_downloads::importer::DownloadsImporter;
use mydia_downloads::jobs::DownloadMonitor;
use mydia_downloads::model::{
    AddOptions, ClientConfigInput, ClientType, DownloadState, TorrentInput,
};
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
    /// Holds the CDN reply until a permit is added, keeping the fetcher running.
    cdn_gate: Option<Arc<tokio::sync::Semaphore>>,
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
    if let Some(gate) = &state.cdn_gate {
        gate.acquire().await.unwrap().forget();
    }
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
            cdn_gate: None,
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

/// `Debrid.get_status/2` synthesizes from the download row: the synchronous
/// status read reports the local fetcher's progress and, once it wrote
/// `save_path`, a completed job with that path.
#[tokio::test]
async fn debrid_get_status_reports_the_local_fetch_state_from_the_download_row() {
    for backend in backends() {
        let payload = b"debrid status bytes".to_vec();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let state = RealDebridState {
            base: Arc::new(Mutex::new(String::new())),
            payload: Arc::new(payload.clone()),
            unrestrict_calls: Arc::new(AtomicUsize::new(0)),
            cdn_gate: Some(Arc::clone(&gate)),
        };
        let router = Router::new()
            .route("/torrents/info/{id}", get(rd_torrent_info))
            .route("/unrestrict/link", post(rd_unrestrict))
            .route("/cdn/{name}", get(rd_cdn))
            .with_state(state.clone());
        let provider_url = spawn_router(router).await;
        state.base.lock().unwrap().clone_from(&provider_url);

        let staging = tempfile::tempdir().unwrap();
        let ctx = ctx(backend).await;
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("debrid".to_owned()),
                client_type: Some("debrid".to_owned()),
                enabled: Some(true),
                api_key: Some(format!("rd-key-{}", Uuid::new_v4())),
                download_directory: Some(mydia_core::paths::to_stored(staging.path())),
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

        // Ready at the provider, nothing fetched locally yet.
        let status = ctx.service.client_status(&config, "rd-1").await.unwrap();
        assert_eq!(status.state, DownloadState::Queued, "{backend:?}");
        assert_eq!(status.save_path, "", "{backend:?}");
        assert_eq!(status.progress, 0.0, "{backend:?}");

        // The poll claims the fetcher, which now waits on the CDN.
        ctx.service
            .list_downloads_with_status(&ListDownloads::default())
            .await
            .unwrap();
        let status = ctx.service.client_status(&config, "rd-1").await.unwrap();
        assert_eq!(status.state, DownloadState::Downloading, "{backend:?}");
        assert_eq!(status.save_path, "", "{backend:?}");

        gate.add_permits(1);
        let save_path = wait_for_save_path(&ctx.service, row.id.0).await;
        let status = ctx.service.client_status(&config, "rd-1").await.unwrap();
        assert_eq!(status.state, DownloadState::Completed, "{backend:?}");
        assert_eq!(status.save_path, save_path, "{backend:?}");
        assert_eq!(status.progress, 100.0, "{backend:?}");
        assert_eq!(status.downloaded, status.size, "{backend:?}");
        assert!(status.completed_at.is_some(), "{backend:?}");
        // The synchronous read neither re-resolves URLs nor claims again.
        assert_eq!(state.unrestrict_calls.load(Ordering::SeqCst), 1);

        // The import path reads the same status and lists the fetched file.
        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        let files = importer.list_download_files(&record, None).await.unwrap();
        assert_eq!(files.len(), 1, "{backend:?}");
        assert!(
            files[0].path.ends_with("Movie Name.mkv"),
            "{backend:?}: {files:?}"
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
        "files": [{
            "id": 5,
            "name": "Movie.2024.1080p/Movie.2024.1080p.mkv",
            "short_name": "Movie.2024.1080p.mkv",
        }]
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
            json!([{
                "provider": "torbox",
                "torrent_id": 55,
                "file_id": 5,
                "name": "Movie.2024.1080p/Movie.2024.1080p.mkv",
            }]),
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
            std::fs::read(staging_dir.join("Movie.2024.1080p/Movie.2024.1080p.mkv")).unwrap(),
            payload
        );

        // The importer takes a file by its extension.
        let importer = DownloadsImporter::new(ctx.service.clone());
        let record = importer.get_download(row.id.0).await.unwrap().unwrap();
        let files = importer.list_download_files(&record, None).await.unwrap();
        assert_eq!(files.len(), 1, "{backend:?}: {files:?}");
        assert!(
            files[0].path.ends_with("/Movie.2024.1080p.mkv"),
            "{backend:?}: {files:?}"
        );
    }
}

#[derive(Clone)]
struct RealDebridErrorState {
    status: Arc<AtomicU16>,
    body: Arc<Mutex<String>>,
}

async fn rd_add_magnet_error(State(state): State<RealDebridErrorState>) -> Response {
    let status = StatusCode::from_u16(state.status.load(Ordering::SeqCst)).unwrap();
    (status, state.body.lock().unwrap().clone()).into_response()
}

fn rd_error_config(base_url: &str, api_key: String) -> AdapterConfig {
    let parsed = url::Url::parse(base_url).unwrap();
    AdapterConfig {
        client_type: ClientType::Debrid,
        host: parsed.host_str().map(str::to_owned),
        port: Some(i32::from(parsed.port().unwrap())),
        use_ssl: false,
        username: None,
        password: None,
        api_key: Some(api_key),
        url_base: None,
        connection_settings: json!({"provider": "real_debrid", "base_url": base_url}),
        categories: json!({}),
        priority_profile: json!({}),
        download_directory: None,
        incomplete_grace_minutes: None,
        built_in: None,
        indexer_client: Some(mydia_net::Client::direct()),
        other_client: Some(mydia_net::Client::direct()),
    }
}

#[tokio::test]
async fn real_debrid_error_codes_are_classified_before_http_status() {
    let state = RealDebridErrorState {
        status: Arc::new(AtomicU16::new(400)),
        body: Arc::new(Mutex::new(String::new())),
    };
    let router = Router::new()
        .route("/torrents/addMagnet", post(rd_add_magnet_error))
        .with_state(state.clone());
    let base_url = spawn_router(router).await;
    let adapter = adapter_for(ClientType::Debrid);
    let cases = [
        (
            401,
            r#"{"error_code":8,"error":"bad_token"}"#,
            ClientError::AuthenticationFailed("RD bad token".to_owned()),
        ),
        (
            404,
            r#"{"error":"unknown_ressource","error_code":7}"#,
            ClientError::InvalidTorrent("RD rejected the torrent after acceptance".to_owned()),
        ),
        (
            400,
            r#"{"error_code":7}"#,
            ClientError::InvalidTorrent("RD rejected the torrent after acceptance".to_owned()),
        ),
        (
            503,
            r#"{"error_code":8}"#,
            ClientError::AuthenticationFailed("RD bad token".to_owned()),
        ),
        (
            401,
            r#"{"error_code":9}"#,
            ClientError::AuthenticationFailed("RD auth failed".to_owned()),
        ),
        (
            401,
            "",
            ClientError::AuthenticationFailed("RD auth failed".to_owned()),
        ),
        (
            403,
            r#"{"error":"forbidden"}"#,
            ClientError::AuthenticationFailed("RD access forbidden".to_owned()),
        ),
        (429, "", ClientError::Limited("rate-limited".to_owned())),
        (
            429,
            r#"{"error_code":34}"#,
            ClientError::Limited("rate-limited".to_owned()),
        ),
        (
            404,
            "",
            ClientError::NotFound("RD resource not found".to_owned()),
        ),
        (
            404,
            r#"{"error_code":33}"#,
            ClientError::NotFound("RD resource not found".to_owned()),
        ),
        (
            503,
            "",
            ClientError::NetworkError("RD upstream unavailable".to_owned()),
        ),
        (
            503,
            r#"{"error_code":25}"#,
            ClientError::NetworkError("RD upstream unavailable".to_owned()),
        ),
        (
            400,
            r#"{"error_code":9}"#,
            ClientError::AuthenticationFailed("RD permission denied".to_owned()),
        ),
        (
            400,
            r#"{"error_code":14}"#,
            ClientError::AuthenticationFailed("RD permission denied".to_owned()),
        ),
        (
            500,
            r#"{"error_code":9}"#,
            ClientError::AuthenticationFailed("RD permission denied".to_owned()),
        ),
        (
            400,
            r#"{"error_code":21}"#,
            ClientError::Limited("RD active slot limit".to_owned()),
        ),
        (
            400,
            r#"{"error_code":23}"#,
            ClientError::Limited("RD quota exhausted".to_owned()),
        ),
        (
            400,
            r#"{"error_code":36}"#,
            ClientError::Limited("RD quota exhausted".to_owned()),
        ),
        (
            400,
            r#"{"error_code":33}"#,
            ClientError::DuplicateTorrent("RD duplicate".to_owned()),
        ),
        (
            500,
            r#"{"error_code":33}"#,
            ClientError::DuplicateTorrent("RD duplicate".to_owned()),
        ),
        (
            400,
            r#"{"error_code":34}"#,
            ClientError::Limited("RD rate-limited".to_owned()),
        ),
        (
            400,
            r#"{"error_code":5}"#,
            ClientError::Limited("RD rate-limited".to_owned()),
        ),
        (
            400,
            r#"{"error_code":35}"#,
            ClientError::InvalidTorrent("RD infringing".to_owned()),
        ),
        (
            400,
            r#"{"error_code":25}"#,
            ClientError::NetworkError("RD network error".to_owned()),
        ),
        (
            500,
            r#"{"error_code":25}"#,
            ClientError::NetworkError("RD network error".to_owned()),
        ),
        (
            500,
            "",
            ClientError::NetworkError("RD upstream error 500".to_owned()),
        ),
        (400, "", ClientError::ApiError("RD HTTP 400".to_owned())),
        (
            418,
            r#"{"error":"teapot"}"#,
            ClientError::ApiError("RD HTTP 418".to_owned()),
        ),
        (
            400,
            r#"{"error_code":99}"#,
            ClientError::ApiError("RD HTTP 400".to_owned()),
        ),
        (
            500,
            r#"{"error_code":99}"#,
            ClientError::NetworkError("RD upstream error 500".to_owned()),
        ),
        (
            400,
            r#"{"error_code":"8"}"#,
            ClientError::ApiError("RD HTTP 400".to_owned()),
        ),
        (
            400,
            "{not json",
            ClientError::ApiError("RD HTTP 400".to_owned()),
        ),
    ];

    for (index, (status, body, expected)) in cases.into_iter().enumerate() {
        state.status.store(status, Ordering::SeqCst);
        *state.body.lock().unwrap() = body.to_owned();
        let config = rd_error_config(&base_url, format!("rd-error-{}-{index}", Uuid::new_v4()));
        let error = adapter
            .add_torrent(
                &config,
                TorrentInput::Magnet(
                    "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
                ),
                &AddOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(error, expected, "HTTP {status} body {body:?}");
    }
}

/// A provider nobody can reach says nothing about its downloads: an empty list
/// would report every one of them as gone.
#[tokio::test]
async fn an_unreachable_real_debrid_fails_the_listing() {
    let adapter = adapter_for(ClientType::Debrid);
    let opts = mydia_downloads::model::ListOptions {
        tracked_ids: vec!["job-1".to_owned()],
        ..Default::default()
    };
    let unreachable = rd_error_config("http://127.0.0.1:9", "unreachable-key".to_owned());
    let error = adapter
        .list_torrents(&unreachable, &opts)
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::ConnectionFailed(_)), "{error}");

    for (status, body) in [
        (StatusCode::UNAUTHORIZED, "{}"),
        (StatusCode::TOO_MANY_REQUESTS, "{}"),
        (StatusCode::OK, "<html>maintenance</html>"),
    ] {
        let refuses = Router::new().fallback(move || async move { (status, body) });
        let config = rd_error_config(&spawn_router(refuses).await, format!("refused-{status}"));
        assert!(
            adapter.list_torrents(&config, &opts).await.is_err(),
            "{status}"
        );
    }

    let answers = Router::new().fallback(|| async { StatusCode::NOT_FOUND });
    let known = rd_error_config(&spawn_router(answers).await, "answers-key".to_owned());
    assert!(
        adapter
            .list_torrents(&known, &opts)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Only the background monitor may wait for the provider's next window.
#[tokio::test]
async fn a_listing_over_the_request_budget_gives_up_at_once() {
    let job = r#"{"id":"job","status":"downloading","progress":10}"#;
    let answers = Router::new().fallback(move || async move { job });
    let config = rd_error_config(&spawn_router(answers).await, "busy-key".to_owned());
    let opts = mydia_downloads::model::ListOptions {
        tracked_ids: (0..250).map(|n| format!("job-{n}")).collect(),
        ..Default::default()
    };
    let listing = adapter_for(ClientType::Debrid)
        .list_torrents(&config, &opts)
        .await;
    assert!(matches!(listing, Err(ClientError::Timeout(_))));
}

#[tokio::test]
async fn a_real_debrid_torrent_that_does_not_start_is_removed() {
    let deleted = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = Arc::clone(&deleted);
    let answers = Router::new().fallback(move |uri: axum::http::Uri| {
        let seen = Arc::clone(&seen);
        async move {
            match uri.path() {
                "/torrents/addMagnet" => (StatusCode::CREATED, r#"{"id":"job-1"}"#),
                "/torrents/delete/job-1" => {
                    seen.store(true, Ordering::SeqCst);
                    (StatusCode::NO_CONTENT, "")
                }
                _ => (StatusCode::SERVICE_UNAVAILABLE, "{}"),
            }
        }
    });
    let config = rd_error_config(&spawn_router(answers).await, "start-key".to_owned());
    let input = TorrentInput::Magnet("magnet:?xt=urn:btih:0".to_owned());
    let added = adapter_for(ClientType::Debrid)
        .add_torrent(&config, input, &AddOptions::default())
        .await;
    assert!(added.is_err());
    assert!(deleted.load(Ordering::SeqCst));
}
