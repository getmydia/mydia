//! Download client adapter tests against in-process fake HTTP servers and
//! temporary directories.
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

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use common::{rtorrent_multicall, spawn_router};
use mydia_downloads::clients::{AdapterConfig, ClientError, adapter_for};
use mydia_downloads::model::{
    AddOptions, ClientType, DownloadState, ListOptions, Protocol, RemoveOptions, TorrentInput,
};
use serde_json::{Value, json};

fn config(client_type: ClientType, base_url: &str) -> AdapterConfig {
    let parsed = url::Url::parse(base_url).unwrap();
    AdapterConfig {
        client_type,
        host: parsed.host_str().map(str::to_owned),
        port: Some(i32::from(parsed.port().unwrap())),
        use_ssl: false,
        username: None,
        password: None,
        api_key: None,
        url_base: None,
        connection_settings: json!({}),
        categories: json!({}),
        priority_profile: json!({}),
        download_directory: None,
        incomplete_grace_minutes: None,
        built_in: None,
        // The tests' fake servers are loopback; the production service
        // attaches the indexers egress client instead.
        indexer_client: Some(mydia_net::Client::direct()),
        other_client: Some(mydia_net::Client::direct()),
    }
}

// ── Transmission ───────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct TransmissionState {
    log: Arc<Mutex<Vec<Value>>>,
}

async fn transmission_rpc(
    State(state): State<TransmissionState>,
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
    state.log.lock().unwrap().push(body.clone());
    let method = body["method"].as_str().unwrap_or("");
    let response = match method {
        "session-get" => json!({
            "result": "success",
            "arguments": {"version": "4.0.5", "rpc-version": 17, "download-dir": "/downloads/complete"}
        }),
        "torrent-add" => json!({
            "result": "success",
            "arguments": {"torrent-added": {"hashString": "ABCDEF0123456789ABCDEF0123456789ABCDEF01"}}
        }),
        "torrent-get" => {
            let torrents = json!([
                {
                    "id": 1,
                    "hashString": "abcdef0123456789abcdef0123456789abcdef01",
                    "name": "Movie.mkv",
                    "status": 4,
                    "percentDone": 0.5,
                    "rateDownload": 1024,
                    "rateUpload": 512,
                    "downloadedEver": 500,
                    "uploadedEver": 50,
                    "totalSize": 1000,
                    "eta": 30,
                    "uploadRatio": 0.1,
                    "downloadDir": "/downloads",
                    "addedDate": 1_700_000_000,
                    "doneDate": 0,
                    "secondsSeeding": 12,
                    "labels": ["movies", ""],
                    "files": [{"name": "Movie.mkv"}]
                },
                {
                    "id": 2,
                    "hashString": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    "name": "Show",
                    "status": 6,
                    "percentDone": 1.0,
                    "downloadDir": "/downloads",
                    "labels": [],
                    "files": []
                }
            ]);
            let ids = body["arguments"]["ids"]
                .as_array()
                .map(|ids| ids.iter().filter_map(Value::as_str).count());
            let torrents = if ids.is_some() {
                json!([torrents[0].clone()])
            } else {
                torrents
            };
            json!({"result": "success", "arguments": {"torrents": torrents}})
        }
        "torrent-remove" | "torrent-stop" | "torrent-start" | "torrent-set" => {
            json!({"result": "success"})
        }
        _ => json!({"result": "unsupported"}),
    };
    Json(response).into_response()
}

async fn trap_torrent(State(hits): State<Arc<AtomicUsize>>) -> impl IntoResponse {
    hits.fetch_add(1, Ordering::SeqCst);
    (StatusCode::OK, "not a torrent")
}

#[tokio::test]
async fn transmission_add_url_does_not_fetch_locally_and_records_rpc_hash() {
    let state = TransmissionState::default();
    let app = Router::new()
        .route("/transmission/rpc", post(transmission_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;

    // A trap HTTP server: any request means Mydia fetched the .torrent itself
    // instead of handing the URL to Transmission.
    let traps = Arc::new(AtomicUsize::new(0));
    let trap_app = Router::new()
        .route("/release.torrent", get(trap_torrent))
        .with_state(traps.clone());
    let trap_url = spawn_router(trap_app).await;
    let torrent_url = format!("{trap_url}/release.torrent");

    let cfg = config(ClientType::Transmission, &url);
    let adapter = adapter_for(ClientType::Transmission);
    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Url(torrent_url.clone()),
            &AddOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(hash, "ABCDEF0123456789ABCDEF0123456789ABCDEF01");
    assert_eq!(traps.load(Ordering::SeqCst), 0);

    let log = state.log.lock().unwrap();
    let add = log
        .iter()
        .find(|entry| entry["method"] == "torrent-add")
        .unwrap();
    assert_eq!(add["arguments"]["filename"], json!(torrent_url));
}

#[tokio::test]
async fn transmission_adapter_handles_session_and_rpc() {
    let state = TransmissionState::default();
    let app = Router::new()
        .route("/transmission/rpc", post(transmission_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    let cfg = config(ClientType::Transmission, &url);
    let adapter = adapter_for(ClientType::Transmission);

    let info = adapter.test_connection(&cfg).await.unwrap();
    assert_eq!(info.version, "4.0.5");
    assert_eq!(info.rpc_version.as_deref(), Some("17"));

    let statuses = adapter
        .list_torrents(
            &cfg,
            &ListOptions {
                filter: Some("downloading".to_owned()),
                ..ListOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    let status = &statuses[0];
    assert_eq!(status.id, "abcdef0123456789abcdef0123456789abcdef01");
    assert_eq!(status.state, DownloadState::Downloading);
    assert!((status.progress - 50.0).abs() < 0.01);
    assert_eq!(status.save_path, "/downloads/Movie.mkv");
    assert_eq!(status.files, Some(vec!["/downloads/Movie.mkv".to_owned()]));
    assert_eq!(status.categories, vec!["movies".to_owned()]);
    assert_eq!(status.seeding_time, Some(12));

    let got = adapter
        .get_status(&cfg, "abcdef0123456789abcdef0123456789abcdef01")
        .await
        .unwrap();
    assert_eq!(got.name, "Movie.mkv");

    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
            ),
            &AddOptions {
                category: Some("movies".to_owned()),
                save_path: Some("/downloads".to_owned()),
                paused: true,
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hash, "ABCDEF0123456789ABCDEF0123456789ABCDEF01");

    adapter.pause_torrent(&cfg, "abc").await.unwrap();
    adapter.resume_torrent(&cfg, "abc").await.unwrap();
    adapter
        .remove_torrent(&cfg, "abc", RemoveOptions { delete_files: true })
        .await
        .unwrap();

    let log = state.log.lock().unwrap();
    let add = log
        .iter()
        .find(|entry| entry["method"] == "torrent-add")
        .unwrap();
    assert_eq!(
        add["arguments"]["filename"],
        json!("magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01")
    );
    assert_eq!(add["arguments"]["download-dir"], json!("/downloads"));
    assert_eq!(add["arguments"]["paused"], json!(true));
    assert_eq!(add["arguments"]["labels"], json!(["movies"]));
    let remove = log
        .iter()
        .find(|entry| entry["method"] == "torrent-remove")
        .unwrap();
    assert_eq!(remove["arguments"]["delete-local-data"], json!(true));
}

// ── qBittorrent ────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct QbitState {
    log: Arc<Mutex<Vec<(String, String, String)>>>,
}

async fn qbit_login(State(state): State<QbitState>, body: Bytes) -> impl IntoResponse {
    state.log.lock().unwrap().push((
        "login".to_owned(),
        String::new(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    (
        StatusCode::OK,
        [(header::SET_COOKIE, "SID=session-cookie; Path=/")],
        "Ok.",
    )
}

async fn qbit_version(State(state): State<QbitState>, headers: HeaderMap) -> impl IntoResponse {
    let cookie = headers
        .get("cookie")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    state
        .log
        .lock()
        .unwrap()
        .push(("version".to_owned(), cookie, String::new()));
    (StatusCode::OK, "v5.0.0")
}

async fn qbit_info(
    State(state): State<QbitState>,
    Query(query): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    state
        .log
        .lock()
        .unwrap()
        .push(("info".to_owned(), format!("{query:?}"), String::new()));
    let requested = query.get("hashes").cloned();
    let mut torrent = json!({
        "hash": "ABCDEF0123456789ABCDEF0123456789ABCDEF01",
        "name": "Movie.mkv",
        "state": "downloading",
        "progress": 0.5,
        "dlspeed": 1024,
        "upspeed": 512,
        "downloaded": 500,
        "uploaded": 10,
        "size": 1000,
        "eta": 30,
        "ratio": 0.02,
        "save_path": "/downloads",
        "content_path": "/downloads/Movie.mkv",
        "added_on": 1_700_000_000,
        "completion_on": 0,
        "seeding_time": 0,
        "category": "movies"
    });
    if let Some(hash) = requested {
        torrent["hash"] = json!(hash.to_ascii_lowercase());
        Json(json!([torrent]))
    } else {
        Json(json!([torrent]))
    }
}

async fn qbit_add(State(state): State<QbitState>, body: Bytes) -> impl IntoResponse {
    state.log.lock().unwrap().push((
        "add".to_owned(),
        String::new(),
        String::from_utf8_lossy(&body).into_owned(),
    ));
    (StatusCode::OK, "Ok.")
}

async fn qbit_pause() -> StatusCode {
    StatusCode::NOT_FOUND
}

async fn qbit_ok() -> StatusCode {
    StatusCode::OK
}

async fn qbit_files() -> Json<Value> {
    Json(json!([{"name": "Movie.mkv"}]))
}

fn qbit_cfg(url: &str) -> AdapterConfig {
    let mut cfg = config(ClientType::Qbittorrent, url);
    cfg.username = Some("admin".to_owned());
    cfg.password = Some("pass".to_owned());
    cfg
}

#[tokio::test]
async fn qbittorrent_adapter_logs_in_and_parses_torrents() {
    let state = QbitState::default();
    let app = Router::new()
        .route("/api/v2/auth/login", post(qbit_login))
        .route("/api/v2/app/version", get(qbit_version))
        .route("/api/v2/torrents/info", get(qbit_info))
        .route("/api/v2/torrents/add", post(qbit_add))
        .route("/api/v2/torrents/pause", post(qbit_pause))
        .route("/api/v2/torrents/stop", post(qbit_ok))
        .route("/api/v2/torrents/resume", post(qbit_ok))
        .route("/api/v2/torrents/start", post(qbit_ok))
        .route("/api/v2/torrents/delete", post(qbit_ok))
        .route("/api/v2/torrents/setShareLimits", post(qbit_ok))
        .route("/api/v2/torrents/files", get(qbit_files))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    let cfg = qbit_cfg(&url);
    let adapter = adapter_for(ClientType::Qbittorrent);

    let info = adapter.test_connection(&cfg).await.unwrap();
    assert_eq!(info.version, "v5.0.0");

    let statuses = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].state, DownloadState::Downloading);
    assert!((statuses[0].progress - 50.0).abs() < 0.01);
    assert_eq!(
        statuses[0].files,
        Some(vec!["/downloads/Movie.mkv".to_owned()])
    );
    assert_eq!(statuses[0].categories, vec!["movies".to_owned()]);

    let status = adapter
        .get_status(&cfg, "ABCDEF0123456789ABCDEF0123456789ABCDEF01")
        .await
        .unwrap();
    assert_eq!(status.name, "Movie.mkv");

    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
            ),
            &AddOptions {
                category: Some("movies".to_owned()),
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hash, "abcdef0123456789abcdef0123456789abcdef01");

    // Legacy pause answers 404, so the 5.x stop endpoint is used.
    adapter.pause_torrent(&cfg, &hash).await.unwrap();
    adapter.resume_torrent(&cfg, &hash).await.unwrap();
    adapter
        .remove_torrent(&cfg, &hash, RemoveOptions { delete_files: true })
        .await
        .unwrap();
    assert_eq!(
        adapter.list_files(&cfg, &hash).await.unwrap(),
        vec!["/downloads/Movie.mkv".to_owned()]
    );

    let log = state.log.lock().unwrap();
    assert!(
        log.iter()
            .any(|(kind, cookie, _)| kind == "version" && cookie.contains("SID=session-cookie"))
    );
    let login = log.iter().find(|(kind, _, _)| kind == "login").unwrap();
    assert!(login.2.contains("username=admin"));
    assert!(login.2.contains("password=pass"));
    let add = log.iter().find(|(kind, _, _)| kind == "add").unwrap();
    assert!(add.2.contains("urls=magnet"));
    assert!(add.2.contains("category=movies"));
}

/// A torrent without a folder of its own reports the shared save path as its
/// content path, so its files are asked for by name.
#[tokio::test]
async fn qbittorrent_names_the_files_of_a_torrent_without_a_folder() {
    let lists = Arc::new(AtomicUsize::new(0));
    let failing = Arc::new(AtomicBool::new(false));
    let info = || async {
        Json(json!([{
            "hash": "abcdef0123456789abcdef0123456789abcdef01",
            "name": "Harbor Lights",
            "state": "stalledUP",
            "progress": 1.0,
            "save_path": "/downloads/",
            "content_path": "/downloads",
        }]))
    };
    let files = {
        let (lists, failing) = (lists.clone(), failing.clone());
        move || async move {
            lists.fetch_add(1, Ordering::SeqCst);
            if failing.load(Ordering::SeqCst) {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            Json(json!([
                {"name": "harbor.lights.mkv", "priority": 1},
                {"name": "extras/notes.txt", "priority": 1},
                {"name": "extras/trailer.mkv", "priority": 0},
            ]))
            .into_response()
        }
    };
    let app = Router::new()
        .route("/api/v2/auth/login", post(qbit_login))
        .route("/api/v2/torrents/info", get(info))
        .route("/api/v2/torrents/files", get(files))
        .with_state(QbitState::default());
    let cfg = qbit_cfg(&spawn_router(app).await);
    let adapter = adapter_for(ClientType::Qbittorrent);
    let id = "abcdef0123456789abcdef0123456789abcdef01";

    let status = adapter.get_status(&cfg, id).await.unwrap();
    assert_eq!(
        status.files,
        Some(vec![
            "/downloads/harbor.lights.mkv".to_owned(),
            "/downloads/extras/notes.txt".to_owned(),
        ])
    );
    assert_eq!(lists.load(Ordering::SeqCst), 1);

    // A check of what the release holds sees the deselected files too.
    let selected = adapter.selected_files(&cfg, id).await.unwrap();
    assert_eq!(Some(&selected), status.files.as_ref());
    let all = adapter.list_files(&cfg, id).await.unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[2], "/downloads/extras/trailer.mkv");
    lists.store(1, Ordering::SeqCst);

    // Polling lists every torrent, so it does not ask per torrent.
    let polled = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(polled[0].files, None);
    assert_eq!(lists.load(Ordering::SeqCst), 1);

    // Without the names the status still answers, naming no files.
    failing.store(true, Ordering::SeqCst);
    let status = adapter.get_status(&cfg, id).await.unwrap();
    assert_eq!(status.files, None);
}

#[derive(Clone)]
struct QbitVerifyState {
    info_calls: Arc<AtomicUsize>,
    /// First `/torrents/info` call (1-based) that reports the torrent; `0`
    /// means it never appears.
    present_from_call: usize,
}

async fn qbit_verify_login() -> impl IntoResponse {
    (
        StatusCode::OK,
        [(header::SET_COOKIE, "SID=session-cookie; Path=/")],
        "Ok.",
    )
}

async fn qbit_verify_add() -> impl IntoResponse {
    (StatusCode::OK, "Ok.")
}

async fn qbit_verify_info(
    State(state): State<QbitVerifyState>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    let call = state.info_calls.fetch_add(1, Ordering::SeqCst) + 1;
    let hash = query.get("hashes").cloned().unwrap_or_default();
    if state.present_from_call != 0 && call >= state.present_from_call {
        Json(json!([{
            "hash": hash.to_ascii_lowercase(),
            "name": "Movie.mkv",
            "state": "downloading",
            "save_path": "/downloads"
        }]))
    } else {
        Json(json!([]))
    }
}

fn qbit_verify_router(state: QbitVerifyState) -> Router {
    Router::new()
        .route("/api/v2/auth/login", post(qbit_verify_login))
        .route("/api/v2/torrents/add", post(qbit_verify_add))
        .route("/api/v2/torrents/info", get(qbit_verify_info))
        .with_state(state)
}

#[tokio::test]
async fn qbittorrent_add_verifies_torrent_present_on_retry() {
    let state = QbitVerifyState {
        info_calls: Arc::default(),
        present_from_call: 2,
    };
    let url = spawn_router(qbit_verify_router(state.clone())).await;
    let mut cfg = qbit_cfg(&url);
    cfg.connection_settings = json!({
        "post_add_poll_attempts": 3,
        "post_add_poll_interval_ms": 1,
    });
    let adapter = adapter_for(ClientType::Qbittorrent);

    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
            ),
            &AddOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(hash, "abcdef0123456789abcdef0123456789abcdef01");
    assert_eq!(state.info_calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn qbittorrent_add_fails_when_torrent_never_lands() {
    let state = QbitVerifyState {
        info_calls: Arc::default(),
        present_from_call: 0,
    };
    let url = spawn_router(qbit_verify_router(state.clone())).await;
    let mut cfg = qbit_cfg(&url);
    cfg.connection_settings = json!({
        "post_add_poll_attempts": 2,
        "post_add_poll_interval_ms": 1,
    });
    let adapter = adapter_for(ClientType::Qbittorrent);

    let error = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
            ),
            &AddOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::ApiError(_)), "{error:?}");
    assert!(
        error
            .message()
            .contains("Torrent not present in qBittorrent after add"),
        "{error}"
    );
    assert_eq!(state.info_calls.load(Ordering::SeqCst), 2);
}

// ── SABnzbd ────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct GenericLog(Arc<Mutex<Vec<String>>>);

async fn sab_api(
    State(log): State<GenericLog>,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    log.0.lock().unwrap().push(format!("{query:?}"));
    let mode = query.get("mode").map_or("", String::as_str);
    match mode {
        "version" => Json(json!({"version": "4.3.0"})),
        "queue" if query.get("limit").is_some() => Json(json!({"queue": {}})),
        "queue" if query.get("name").is_some() => Json(json!({"status": true})),
        "queue" => Json(json!({
            "queue": {"slots": [{
                "nzo_id": "SABnzbd_nzo_1",
                "filename": "Show.nzb",
                "status": "Downloading",
                "mb": 100.0,
                "mbleft": 50.0,
                "kbpersec": "1024",
                "timeleft": "0:01:00",
                "storage": "/complete/Show",
                "added": 1_700_000_000
            }]}
        })),
        "history" if query.get("name").is_some() => Json(json!({"status": true})),
        "history" => Json(json!({"history": {"slots": []}})),
        "fullstatus" => Json(json!({"status": {"completedir": "/complete"}})),
        "addurl" => Json(json!({"status": true, "nzo_ids": ["SABnzbd_nzo_1"]})),
        _ => Json(json!({"status": false, "error": "unexpected"})),
    }
}

#[tokio::test]
async fn sabnzbd_adapter_reads_queue_and_controls_jobs() {
    let log = GenericLog::default();
    let app = Router::new()
        .route("/api", get(sab_api))
        .with_state(log.clone());
    let url = spawn_router(app).await;
    let mut cfg = config(ClientType::Sabnzbd, &url);
    cfg.api_key = Some("key".to_owned());
    let adapter = adapter_for(ClientType::Sabnzbd);

    let info = adapter.test_connection(&cfg).await.unwrap();
    assert_eq!(info.version, "4.3.0");
    assert_eq!(adapter.supported_protocols(), &[Protocol::Nzb]);

    let id = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Url("https://indexer/file.nzb".to_owned()),
            &AddOptions {
                category: Some("tv".to_owned()),
                priority: Some("high".to_owned()),
                title: Some("Show".to_owned()),
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(id, "SABnzbd_nzo_1");

    let list = adapter
        .list_torrents(
            &cfg,
            &ListOptions {
                filter: Some("downloading".to_owned()),
                ..ListOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    let status = &list[0];
    assert_eq!(status.name, "Show.nzb");
    assert!((status.progress - 50.0).abs() < 0.01);
    assert_eq!(status.download_speed, 1_048_576);
    assert_eq!(status.eta, Some(60));
    assert_eq!(status.save_path, "/complete/Show");
    assert_eq!(status.state, DownloadState::Downloading);

    let got = adapter.get_status(&cfg, "SABnzbd_nzo_1").await.unwrap();
    assert_eq!(got.name, "Show.nzb");
    adapter.pause_torrent(&cfg, "SABnzbd_nzo_1").await.unwrap();
    adapter.resume_torrent(&cfg, "SABnzbd_nzo_1").await.unwrap();
    adapter
        .remove_torrent(&cfg, "SABnzbd_nzo_1", RemoveOptions { delete_files: true })
        .await
        .unwrap();
    let log = log.0.lock().unwrap();
    assert!(
        log.iter()
            .any(|entry| entry.contains("\"mode\": \"addurl\"")
                && entry.contains("\"name\": \"https://indexer/file.nzb\""))
    );
    assert!(
        log.iter()
            .any(|entry| entry.contains("\"name\": \"delete\"")
                && entry.contains("\"del_files\": \"1\""))
    );
}

// ── NZBGet ─────────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct NzbgetState(Arc<Mutex<Vec<String>>>);

async fn nzbget_rpc(State(state): State<NzbgetState>, Json(body): Json<Value>) -> Json<Value> {
    let method = body["method"].as_str().unwrap_or("");
    state.0.lock().unwrap().push(method.to_owned());
    let result = match method {
        "version" => json!("21.0"),
        "append" => json!(42),
        "listgroups" => json!([{
            "NZBID": 42,
            "NZBName": "Show.nzb",
            "Status": "DOWNLOADING",
            "FileSizeMB": 10,
            "RemainingSizeMB": 5,
            "DownloadRate": 1_048_576,
            "DestDir": "/complete/Show",
            "MinPostTime": 1_700_000_000
        }]),
        "history" if body["params"][0] == json!(false) => json!([]),
        "history" => json!(true),
        "editqueue" => json!(true),
        "config" => json!([
            {"Name": "MainDir", "Value": "/main"},
            {"Name": "DestDir", "Value": "/complete"},
        ]),
        _ => json!(null),
    };
    Json(json!({"jsonrpc": "2.0", "result": result, "id": 1}))
}

#[tokio::test]
async fn nzbget_adapter_uses_json_rpc() {
    let state = NzbgetState::default();
    let app = Router::new()
        .route("/jsonrpc", post(nzbget_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    let mut cfg = config(ClientType::Nzbget, &url);
    cfg.username = Some("nzbget".to_owned());
    cfg.password = Some("pass".to_owned());
    let adapter = adapter_for(ClientType::Nzbget);

    assert_eq!(adapter.test_connection(&cfg).await.unwrap().version, "21.0");

    let id = adapter
        .add_torrent(
            &cfg,
            TorrentInput::File(b"<nzb></nzb>".to_vec()),
            &AddOptions {
                category: Some("tv".to_owned()),
                title: Some("Show".to_owned()),
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(id, "42");

    let list = adapter
        .list_torrents(
            &cfg,
            &ListOptions {
                filter: Some("downloading".to_owned()),
                ..ListOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, "42");
    assert_eq!(list[0].name, "Show.nzb");
    assert!((list[0].progress - 50.0).abs() < 0.01);
    assert_eq!(list[0].eta, Some(5));
    assert_eq!(list[0].state, DownloadState::Downloading);

    adapter.get_status(&cfg, "42").await.unwrap();
    adapter.pause_torrent(&cfg, "42").await.unwrap();
    adapter.resume_torrent(&cfg, "42").await.unwrap();
    adapter
        .remove_torrent(&cfg, "42", RemoveOptions { delete_files: true })
        .await
        .unwrap();
    let log = state.0.lock().unwrap();
    assert!(log.contains(&"append".to_owned()));
    assert!(log.contains(&"editqueue".to_owned()));
}

// ── rTorrent ───────────────────────────────────────────────────────────────

#[derive(Clone, Default)]
struct RtorrentState(Arc<Mutex<Vec<String>>>);

fn rtorrent_xml(inner: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/xml")],
        format!("<?xml version=\"1.0\"?><methodResponse><params><param><value>{inner}</value></param></params></methodResponse>"),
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
    state.0.lock().unwrap().push(method.to_owned());

    match method {
        "system.client_version" => rtorrent_xml("<string>0.9.8</string>"),
        "system.library_version" => rtorrent_xml("<string>0.13.5</string>"),
        "d.multicall2" => {
            // Hashes are upper case in rTorrent; `ABC123` is not the first row.
            let paused = [
                ("d.hash", "0F0F0F"),
                ("d.name", "Paused"),
                ("d.state", "1"),
                ("d.is_active", "0"),
                ("d.bytes_done", "100"),
                ("d.size_bytes", "9000"),
                ("d.directory", "/downloads"),
                ("d.base_path", "/downloads/Paused"),
            ];
            let movie = [
                ("d.hash", "ABC123"),
                ("d.name", "Movie"),
                ("d.state", "1"),
                ("d.is_active", "1"),
                ("d.bytes_done", "500"),
                ("d.size_bytes", "1000"),
                ("d.down.rate", "1024"),
                ("d.up.rate", "512"),
                ("d.up.total", "10"),
                ("d.ratio", "1500"),
                ("d.directory", "/downloads"),
                ("d.base_path", "/downloads/Movie.mkv"),
                ("d.timestamp.started", "1700000000"),
            ];
            rtorrent_xml(&rtorrent_multicall(&text, &[&paused, &movie]))
        }
        "directory.default" => rtorrent_xml("<string>/downloads</string>"),
        "load.start" | "load.raw_start" => rtorrent_xml("<i8>0</i8>"),
        "d.erase" | "d.stop" | "d.start" => rtorrent_xml("<i8>0</i8>"),
        _ => rtorrent_xml("<i8>0</i8>"),
    }
}

#[tokio::test]
async fn rtorrent_adapter_speaks_xml_rpc() {
    let state = RtorrentState::default();
    let app = Router::new()
        .route("/RPC2", post(rtorrent_rpc))
        .with_state(state.clone());
    let url = spawn_router(app).await;
    let cfg = config(ClientType::Rtorrent, &url);
    let adapter = adapter_for(ClientType::Rtorrent);

    let info = adapter.test_connection(&cfg).await.unwrap();
    assert_eq!(info.version, "0.9.8");
    assert_eq!(info.api_version.as_deref(), Some("0.13.5"));

    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
            ),
            &AddOptions {
                category: Some("movies".to_owned()),
                save_path: Some("/downloads".to_owned()),
                paused: true,
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hash, "ABCDEF0123456789ABCDEF0123456789ABCDEF01");

    let statuses = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(statuses.len(), 2);
    // Started but not active: the user paused it in the client.
    assert_eq!(statuses[0].state, DownloadState::Paused);
    assert_eq!(statuses[1].id, "ABC123");
    assert_eq!(statuses[1].state, DownloadState::Downloading);
    assert!((statuses[1].progress - 50.0).abs() < 0.01);
    assert_eq!(statuses[1].ratio, 1.5);
    assert_eq!(
        statuses[1].files,
        Some(vec!["/downloads/Movie.mkv".to_owned()])
    );
    // The answer holds every torrent; the one asked for is picked by its hash,
    // in either case.
    for id in ["abc123", "ABC123"] {
        let status = adapter.get_status(&cfg, id).await.unwrap();
        assert_eq!(status.name, "Movie", "{id}");
        assert_eq!(status.size, 1000, "{id}");
    }
    let gone = adapter.get_status(&cfg, "FFFFFF").await.unwrap_err();
    assert!(matches!(gone, ClientError::NotFound(_)), "{gone:?}");
    adapter.pause_torrent(&cfg, "abc123").await.unwrap();
    adapter.resume_torrent(&cfg, "abc123").await.unwrap();
    adapter
        .remove_torrent(&cfg, "abc123", RemoveOptions { delete_files: true })
        .await
        .unwrap();
    let log = state.0.lock().unwrap();
    assert!(log.contains(&"load.start".to_owned()));
    assert!(log.contains(&"d.erase".to_owned()));
    assert!(log.contains(&"d.multicall2".to_owned()));
}

// ── rqbit ──────────────────────────────────────────────────────────────────

async fn rqbit_add(
    State(log): State<GenericLog>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Json<Value> {
    log.0
        .lock()
        .unwrap()
        .push(format!("{query:?}|{}", String::from_utf8_lossy(&body)));
    Json(json!({"details": {"info_hash": "abcdef0123456789abcdef0123456789abcdef01"}}))
}

async fn rqbit_list() -> Json<Value> {
    Json(json!({
        "torrents": [{
            "info_hash": "abcdef0123456789abcdef0123456789abcdef01",
            "name": "Movie",
            "output_folder": "/dl",
            "files": [{"name": "Movie.mkv", "length": 100, "included": true}],
            "stats": {
                "state": "live",
                "finished": false,
                "total_bytes": 100,
                "progress_bytes": 50,
                "uploaded_bytes": 25,
                "download_speed": {"mbps": 1.0},
                "upload_speed": {"mbps": 0.5},
                "file_progress": [50],
                "live": {
                    "download_speed": {"mbps": 1.0},
                    "upload_speed": {"mbps": 0.5},
                    "time_remaining": {"duration": {"secs": 60}}
                }
            }
        }]
    }))
}

async fn rqbit_details() -> Json<Value> {
    Json(json!({
        "info_hash": "abcdef0123456789abcdef0123456789abcdef01",
        "name": "Movie",
        "output_folder": "/dl",
        "files": [{"name": "Movie.mkv", "length": 100, "included": true}]
    }))
}

async fn rqbit_stats() -> Json<Value> {
    Json(json!({
        "state": "live",
        "finished": false,
        "total_bytes": 100,
        "progress_bytes": 50,
        "uploaded_bytes": 25,
        "file_progress": [50],
        "live": {
            "download_speed": {"mbps": 1.0},
            "upload_speed": {"mbps": 0.5},
            "time_remaining": {"duration": {"secs": 60}}
        }
    }))
}

async fn rqbit_ok() -> StatusCode {
    StatusCode::OK
}

#[tokio::test]
async fn rqbit_adapter_uses_info_hash_and_mbps_stats() {
    let log = GenericLog::default();
    let app = Router::new()
        .route("/torrents", get(rqbit_list).post(rqbit_add))
        .route("/torrents/{id}", get(rqbit_details))
        .route("/torrents/{id}/stats/v1", get(rqbit_stats))
        .route("/torrents/{id}/pause", post(rqbit_ok))
        .route("/torrents/{id}/start", post(rqbit_ok))
        .route("/torrents/{id}/forget", post(rqbit_ok))
        .route("/torrents/{id}/delete", post(rqbit_ok))
        .route("/torrents/{id}/update_only_files", post(rqbit_ok))
        .with_state(log.clone());
    let url = spawn_router(app).await;
    let cfg = config(ClientType::Rqbit, &url);
    let adapter = adapter_for(ClientType::Rqbit);

    assert_eq!(
        adapter.test_connection(&cfg).await.unwrap().version,
        "rqbit"
    );
    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
            ),
            &AddOptions {
                save_path: Some("/dl".to_owned()),
                paused: true,
                only_files: Some(vec![0]),
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hash, "abcdef0123456789abcdef0123456789abcdef01");

    let statuses = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert_eq!(statuses[0].state, DownloadState::Downloading);
    assert!((statuses[0].progress - 50.0).abs() < 0.01);
    assert_eq!(statuses[0].download_speed, 1_048_576);
    assert_eq!(statuses[0].eta, Some(60));
    assert_eq!(statuses[0].files, Some(vec!["/dl/Movie.mkv".to_owned()]));
    assert!(statuses[0].uploaded_session_only);
    assert!(statuses[0].observed_at.is_some());

    adapter.get_status(&cfg, &hash).await.unwrap();
    adapter.pause_torrent(&cfg, &hash).await.unwrap();
    adapter.resume_torrent(&cfg, &hash).await.unwrap();
    adapter.set_file_selection(&cfg, &hash, &[0]).await.unwrap();
    adapter
        .remove_torrent(&cfg, &hash, RemoveOptions { delete_files: true })
        .await
        .unwrap();
    let log = log.0.lock().unwrap();
    assert!(
        log.iter()
            .any(|entry| entry.contains("\"is_url\": \"true\"")
                && entry.contains("\"output_folder\": \"/dl\""))
    );
}

#[derive(Clone)]
struct RqbitSlowState {
    delay_ms: Arc<AtomicUsize>,
}

async fn rqbit_slow_list(State(state): State<RqbitSlowState>) -> Json<Value> {
    let delay = state.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay as u64)).await;
    }
    rqbit_list().await
}

#[tokio::test]
async fn rqbit_slow_status_read_is_not_marked_session_only() {
    let state = RqbitSlowState {
        delay_ms: Arc::new(AtomicUsize::new(50)),
    };
    let app = Router::new()
        .route("/torrents", get(rqbit_slow_list))
        .with_state(state);
    let url = spawn_router(app).await;
    let mut cfg = config(ClientType::Rqbit, &url);
    cfg.connection_settings = json!({"max_ordered_read_ms": 5});
    let adapter = adapter_for(ClientType::Rqbit);

    let statuses = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(statuses.len(), 1);
    assert!(!statuses[0].uploaded_session_only);
    assert_eq!(statuses[0].observed_at, None);
}

// ── Blackhole ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn blackhole_adapter_writes_and_lists_files() {
    let root = tempfile::tempdir().unwrap();
    let watch = root.path().join("watch");
    let completed = root.path().join("done");
    std::fs::create_dir_all(&watch).unwrap();
    std::fs::create_dir_all(&completed).unwrap();
    let mut cfg = config(ClientType::Blackhole, "http://127.0.0.1:1");
    cfg.connection_settings = json!({
        "watch_folder": watch.to_string_lossy(),
        "completed_folder": completed.to_string_lossy(),
        "use_category_subfolders": "true"
    });
    let adapter = adapter_for(ClientType::Blackhole);
    assert_eq!(
        adapter.test_connection(&cfg).await.unwrap().version,
        "1.0.0"
    );

    let hash = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Magnet(
                "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
            ),
            &AddOptions {
                category: Some("movies".to_owned()),
                ..AddOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hash, "ABCDEF0123456789ABCDEF0123456789ABCDEF01");
    let magnet_path = watch.join("movies").join(format!("{hash}.magnet"));
    assert!(magnet_path.is_file());

    let pending = adapter
        .list_torrents(&cfg, &ListOptions::default())
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].state, DownloadState::Downloading);
    assert_eq!(pending[0].id, hash);

    // A completed folder containing the hash matches as completed.
    let done_dir = completed.join(format!("Release-{hash}"));
    std::fs::create_dir_all(&done_dir).unwrap();
    std::fs::write(done_dir.join("movie.mkv"), vec![0u8; 2048]).unwrap();
    let status = adapter.get_status(&cfg, &hash).await.unwrap();
    assert_eq!(status.state, DownloadState::Completed);
    assert_eq!(status.progress, 100.0);
    assert_eq!(status.size, 2048);

    adapter
        .remove_torrent(&cfg, &hash, RemoveOptions { delete_files: true })
        .await
        .unwrap();
    assert!(!magnet_path.exists());
    assert!(!done_dir.exists());
    assert!(matches!(
        adapter.pause_torrent(&cfg, &hash).await,
        Err(ClientError::ApiError(_))
    ));
}

// ── Debrid ─────────────────────────────────────────────────────────────────

async fn debrid_router() -> Router {
    Router::new()
        .route("/user", get(|| async { Json(json!({"type": "premium", "premium": 10})) }))
        .route(
            "/torrents/addMagnet",
            post(|| async { (StatusCode::CREATED, Json(json!({"id": "rd1"}))) }),
        )
        .route(
            "/torrents/selectFiles/{id}",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/torrents/info/{id}",
            get(|| async {
                Json(json!({
                    "status": "downloaded",
                    "progress": 1.0,
                    "filename": "Movie",
                    "bytes": 100,
                    "files": [],
                    "links": []
                }))
            }),
        )
        .route("/torrents/delete/{id}", delete(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/v4/user",
            get(|| async {
                Json(json!({"status": "success", "data": {"user": {"isPremium": true, "premiumUntil": 9_999_999_999i64}}}))
            }),
        )
        .route(
            "/v4/magnet/upload",
            post(|| async {
                Json(json!({"status": "success", "data": {"magnets": [{"id": 123}]}}))
            }),
        )
        .route(
            "/v4.1/magnet/status",
            post(|body: Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                if text.contains("id=") {
                    Json(json!({"status": "success", "data": {"magnets": {
                        "id": 123, "statusCode": 4, "downloaded": 100, "size": 100,
                        "filename": "Movie"
                    }}}))
                } else {
                    Json(json!({"status": "success", "data": {"magnets": [{
                        "id": 123, "statusCode": 4, "downloaded": 100, "size": 100,
                        "filename": "Movie"
                    }]}}))
                }
            }),
        )
        .route(
            "/v4/magnet/delete",
            post(|| async { Json(json!({"status": "success", "data": []})) }),
        )
        .route(
            "/account/info",
            get(|| async { Json(json!({"status": "success", "premium_until": 9_999_999_999i64})) }),
        )
        .route(
            "/transfer/create",
            post(|| async { Json(json!({"status": "success", "id": "pm1"})) }),
        )
        .route(
            "/transfer/list",
            get(|| async {
                Json(json!({"status": "success", "transfers": [{
                    "id": "pm1", "status": "finished", "progress": 1.0, "name": "Movie", "size": 100
                }]}))
            }),
        )
        .route(
            "/transfer/delete",
            post(|| async { Json(json!({"status": "success"})) }),
        )
        .route(
            "/user/me",
            get(|| async {
                Json(json!({"success": true, "data": {"plan": 1, "premium_expires_at": "2030-01-01"}}))
            }),
        )
        .route(
            "/torrents/createtorrent",
            post(|| async { Json(json!({"success": true, "data": {"torrent_id": 55}})) }),
        )
        .route(
            "/torrents/mylist",
            get(|Query(query): Query<HashMap<String, String>>| async move {
                let torrent = json!({
                    "id": 55, "download_finished": true, "download_present": true,
                    "download_state": "completed", "progress": 1.0, "name": "Movie", "size": 100
                });
                if query.contains_key("id") {
                    Json(json!({"success": true, "data": torrent}))
                } else {
                    Json(json!({"success": true, "data": [torrent]}))
                }
            }),
        )
        .route(
            "/torrents/controltorrent",
            post(|| async { Json(json!({"success": true, "data": null})) }),
        )
}

#[tokio::test]
async fn debrid_adapter_supports_all_four_providers() {
    let url = spawn_router(debrid_router().await).await;
    let adapter = adapter_for(ClientType::Debrid);
    let cases = [
        ("real_debrid", "rd1"),
        ("all_debrid", "123"),
        ("premiumize", "pm1"),
        ("tor_box", "55"),
    ];
    for (provider, expected_id) in cases {
        let mut cfg = config(ClientType::Debrid, &url);
        cfg.api_key = Some("secret".to_owned());
        cfg.connection_settings = json!({"provider": provider, "base_url": url});
        let info = adapter
            .test_connection(&cfg)
            .await
            .unwrap_or_else(|err| panic!("{provider}: {err}"));
        assert!(info.version.starts_with("Debrid ("), "{provider}");
        let id = adapter
            .add_torrent(
                &cfg,
                TorrentInput::Magnet(
                    "magnet:?xt=urn:btih:abcdef0123456789abcdef0123456789abcdef01".to_owned(),
                ),
                &AddOptions::default(),
            )
            .await
            .unwrap_or_else(|err| panic!("{provider} add: {err}"));
        assert_eq!(id, expected_id, "{provider}");
        let status = adapter
            .get_status(&cfg, &id)
            .await
            .unwrap_or_else(|err| panic!("{provider} status: {err}"));
        assert_eq!(status.size, 100, "{provider}");
        assert_eq!(status.state, DownloadState::Queued, "{provider}");
        let listed = adapter
            .list_torrents(
                &cfg,
                &ListOptions {
                    tracked_ids: vec![id.clone()],
                    ..ListOptions::default()
                },
            )
            .await
            .unwrap_or_else(|err| panic!("{provider} list: {err}"));
        assert_eq!(listed.len(), 1, "{provider}");
        adapter
            .remove_torrent(&cfg, &id, RemoveOptions::default())
            .await
            .unwrap_or_else(|err| panic!("{provider} remove: {err}"));
    }

    // Unknown provider is invalid config.
    let mut bad = config(ClientType::Debrid, &url);
    bad.api_key = Some("key".to_owned());
    bad.connection_settings = json!({"provider": "unknown"});
    assert!(matches!(
        adapter.test_connection(&bad).await,
        Err(ClientError::InvalidConfig(_))
    ));
}

#[tokio::test]
async fn real_debrid_progress_is_parsed_verbatim_on_the_0_to_100_scale() {
    let app = Router::new().route(
        "/torrents/info/{id}",
        get(|| async {
            Json(json!({
                "status": "downloading",
                "progress": 42.5,
                "filename": "Movie",
                "bytes": 1_000_000,
                "files": [],
                "links": []
            }))
        }),
    );
    let url = spawn_router(app).await;
    let mut cfg = config(ClientType::Debrid, &url);
    cfg.api_key = Some("secret".to_owned());
    cfg.connection_settings = json!({"provider": "real_debrid", "base_url": url});
    let adapter = adapter_for(ClientType::Debrid);

    let status = adapter.get_status(&cfg, "RD123").await.unwrap();
    assert_eq!(status.state, DownloadState::Downloading);
    assert!((status.progress - 42.5).abs() < 0.01);
    assert_eq!(status.size, 1_000_000);
    assert_eq!(status.downloaded, 425_000);
}

/// Elixir's `Debrid.fetch_torrent_bytes/1` is `Egress.get(:indexers, url)`:
/// a release's `.torrent` link goes through the indexers client, and an
/// adapter config without one refuses instead of fetching direct.
#[tokio::test]
async fn debrid_torrent_url_uses_the_indexers_client_and_never_goes_direct() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    let proxy = Router::new().fallback(move |uri: axum::http::Uri| {
        let log = Arc::clone(&log);
        async move {
            log.lock().unwrap().push(uri.to_string());
            StatusCode::NOT_FOUND
        }
    });
    let proxy_url = spawn_router(proxy).await;
    let adapter = adapter_for(ClientType::Debrid);
    let torrent_url = "http://torrents.example.test/release.torrent".to_owned();

    let mut cfg = config(ClientType::Debrid, "http://127.0.0.1:9");
    cfg.api_key = Some("secret".to_owned());
    cfg.connection_settings = json!({"provider": "real_debrid", "base_url": "http://127.0.0.1:9"});
    cfg.indexer_client = Some(mydia_net::Client::for_proxy(
        &url::Url::parse(&proxy_url).unwrap(),
        &[],
    ));
    let err = adapter
        .add_torrent(
            &cfg,
            TorrentInput::Url(torrent_url.clone()),
            &AddOptions::default(),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("HTTP 404"), "{err}");
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["http://torrents.example.test/release.torrent"],
        "the fetch went through the proxy"
    );

    cfg.indexer_client = None;
    let err = adapter
        .add_torrent(&cfg, TorrentInput::Url(torrent_url), &AddOptions::default())
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::InvalidConfig(_)), "{err}");
    assert_eq!(seen.lock().unwrap().len(), 1, "no second (direct) fetch");
}

#[tokio::test]
async fn debrid_provider_requests_are_rate_limited_per_token() {
    let url = spawn_router(debrid_router().await).await;
    let adapter = adapter_for(ClientType::Debrid);
    let token = format!("limit-{}", uuid::Uuid::new_v4());
    let mut cfg = config(ClientType::Debrid, &url);
    cfg.api_key = Some(token);
    cfg.connection_settings = json!({"provider": "premiumize", "base_url": url});

    // Premiumize's budget is 30 requests per 60s.
    for _ in 0..30 {
        adapter.test_connection(&cfg).await.unwrap();
    }
    let error = adapter.test_connection(&cfg).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("rate-limited by debrid provider"),
        "{error}"
    );

    // A different token has its own budget.
    let mut other = cfg.clone();
    other.api_key = Some(format!("limit-{}", uuid::Uuid::new_v4()));
    adapter.test_connection(&other).await.unwrap();
}

/// A debrid provider is an internet service: its API follows the `other`
/// egress client, and is refused rather than sent direct without one.
#[tokio::test]
async fn debrid_api_calls_use_the_other_egress_client() {
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = Arc::clone(&seen);
    let proxy = Router::new().fallback(move |uri: axum::http::Uri| {
        let log = Arc::clone(&log);
        async move {
            log.lock().unwrap().push(uri.to_string());
            Json(json!({"type": "premium", "premium": 1000}))
        }
    });
    let proxy_url = spawn_router(proxy).await;
    let mut cfg = config(ClientType::Debrid, "http://127.0.0.1:9");
    cfg.api_key = Some("other-egress-key".to_owned());
    cfg.connection_settings =
        json!({"provider": "real_debrid", "base_url": "http://debrid.example.test"});
    cfg.other_client = Some(mydia_net::Client::for_proxy(
        &url::Url::parse(&proxy_url).unwrap(),
        &[],
    ));
    let adapter = adapter_for(ClientType::Debrid);
    adapter.test_connection(&cfg).await.unwrap();
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["http://debrid.example.test/user"]
    );

    cfg.other_client = None;
    let err = adapter.test_connection(&cfg).await.unwrap_err();
    assert!(matches!(err, ClientError::InvalidConfig(_)), "{err}");
}

/// The folder a Download Directory is another name for.
#[tokio::test]
async fn clients_name_their_default_save_folder() {
    let qbittorrent = Router::new().route(
        "/api/v2/app/defaultSavePath",
        get(|| async { "/downloads" }),
    );
    let transmission = Router::new()
        .route("/transmission/rpc", post(transmission_rpc))
        .with_state(TransmissionState::default());
    let sabnzbd = Router::new()
        .route("/api", get(sab_api))
        .with_state(GenericLog::default());
    let nzbget = Router::new()
        .route("/jsonrpc", post(nzbget_rpc))
        .with_state(NzbgetState::default());
    let rtorrent = Router::new()
        .route("/RPC2", post(rtorrent_rpc))
        .with_state(RtorrentState::default());
    for (client_type, app, expected) in [
        (ClientType::Qbittorrent, qbittorrent, Some("/downloads")),
        (
            ClientType::Transmission,
            transmission,
            Some("/downloads/complete"),
        ),
        (ClientType::Sabnzbd, sabnzbd, Some("/complete")),
        (ClientType::Nzbget, nzbget, Some("/complete")),
        (ClientType::Rtorrent, rtorrent, Some("/downloads")),
        // rqbit's API does not say.
        (ClientType::Rqbit, Router::new(), None),
    ] {
        let mut cfg = config(client_type, &spawn_router(app).await);
        cfg.api_key = matches!(client_type, ClientType::Qbittorrent | ClientType::Sabnzbd)
            .then(|| "key".to_owned());
        cfg.username = Some("user".to_owned());
        cfg.password = Some("pass".to_owned());
        let folder = adapter_for(client_type).default_save_path(&cfg).await;
        assert_eq!(folder.unwrap().as_deref(), expected, "{client_type:?}");
    }
}
