//! Bounded download status polling: per-client deadline, last-known-status
//! cache and parallel client polls (`Mydia.Downloads.History` +
//! `Mydia.Downloads.ClientStatusCache`).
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

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use common::{ctx, spawn_router};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_downloads::Downloads;
use mydia_downloads::history::{DEFAULT_CLIENT_STATUS_WAIT, ListDownloads, NewDownload};
use mydia_downloads::model::ClientConfigInput;
use serde_json::{Value, json};

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

#[derive(Clone)]
struct QbitState {
    torrents: Arc<Mutex<Value>>,
    delay_ms: Arc<AtomicU64>,
}

async fn qbit_info(State(state): State<QbitState>) -> Json<Value> {
    let delay = state.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    let torrents = state.torrents.lock().unwrap().clone();
    Json(torrents)
}

async fn qbit_ok() -> StatusCode {
    StatusCode::OK
}

async fn spawn_qbit(torrents: Value, delay_ms: u64) -> (String, QbitState) {
    let state = QbitState {
        torrents: Arc::new(Mutex::new(torrents)),
        delay_ms: Arc::new(AtomicU64::new(delay_ms)),
    };
    let app = Router::new()
        .route("/api/v2/torrents/info", get(qbit_info))
        .route("/api/v2/torrents/delete", post(qbit_ok))
        .with_state(state.clone());
    (spawn_router(app).await, state)
}

fn torrent(id: &str, state: &str, progress: f64) -> Value {
    json!({
        "hash": id,
        "name": "Fictional Release",
        "state": state,
        "progress": progress,
        "dlspeed": 0,
        "upspeed": 0,
        "downloaded": 100,
        "uploaded": 0,
        "size": 200,
        "eta": 30,
        "ratio": 0.0,
        "save_path": "/downloads",
        "added_on": 1_700_000_000,
        "completion_on": 0,
        "seeding_time": 0,
        "category": ""
    })
}

async fn add_client(service: &Downloads, name: &str, url: &str) -> String {
    let parsed = url::Url::parse(url).unwrap();
    service
        .create_client_config(ClientConfigInput {
            name: Some(name.to_owned()),
            client_type: Some("qbittorrent".to_owned()),
            host: Some(parsed.host_str().unwrap().to_owned()),
            port: Some(i32::from(parsed.port().unwrap())),
            api_key: Some("test-key".to_owned()),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .name
}

fn find(
    rows: &[mydia_downloads::model::DownloadView],
    id: uuid::Uuid,
) -> &mydia_downloads::model::DownloadView {
    rows.iter()
        .find(|row| row.id == id)
        .expect("missing download")
}

#[tokio::test]
async fn bounded_poll_falls_back_to_cached_status_and_dates_it() {
    assert_eq!(DEFAULT_CLIENT_STATUS_WAIT, Duration::from_secs(2));
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (url, state) = spawn_qbit(json!([torrent(HASH, "downloading", 0.25)]), 0).await;
        let name = add_client(&ctx.service, "qbit-history", &url).await;
        let download = ctx
            .service
            .create_download(NewDownload {
                title: "Fictional Release".to_owned(),
                download_client: Some(name),
                download_client_id: Some(HASH.to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();

        // Nothing is cached yet: the download counts, without speed or progress.
        let summary = ctx.service.activity_summary().await.unwrap();
        assert_eq!((summary.active, summary.speed), (1, None), "{backend:?}");
        assert_eq!(summary.progress, None);

        // An unbounded read waits for the answer and caches it.
        let live = ctx
            .service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let view = find(&live, download.id.0);
        assert_eq!(view.status, "downloading", "{backend:?}");
        assert!((view.progress - 25.0).abs() < 0.01);
        assert!(view.status_as_of.is_none());

        // The client stops answering: a bounded read returns the snapshot and
        // reports when it was taken, within its deadline.
        state.delay_ms.store(1_000, Ordering::SeqCst);
        let bounded = ctx
            .service
            .clone()
            .with_client_status_wait(Duration::from_millis(100));
        let started = Instant::now();
        let rows = bounded
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                bounded: true,
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let elapsed = started.elapsed();
        let view = find(&rows, download.id.0);
        assert_eq!(view.status, "downloading", "{backend:?}");
        assert!((view.progress - 25.0).abs() < 0.01);
        assert_eq!(view.status_as_of, Some(ctx.clock.now()));
        assert!(
            elapsed < Duration::from_millis(500),
            "{backend:?}: bounded read took {elapsed:?}"
        );

        // The Home tile reads the cached answer until it is five minutes old.
        let summary = ctx.service.activity_summary().await.unwrap();
        assert_eq!((summary.active, summary.speed), (1, Some(0)), "{backend:?}");
        assert!((summary.progress.unwrap() - 0.25).abs() < 0.001);
        ctx.clock.advance(chrono::TimeDelta::seconds(301));
        let summary = ctx.service.activity_summary().await.unwrap();
        assert_eq!((summary.active, summary.speed), (1, None), "{backend:?}");
    }
}

#[tokio::test]
async fn bounded_poll_without_cache_is_unreachable_and_absent_snapshot_is_unknown() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let (url, state) = spawn_qbit(json!([torrent(HASH, "downloading", 0.25)]), 1_000).await;
        let name = add_client(&ctx.service, "qbit-late", &url).await;
        let download = ctx
            .service
            .create_download(NewDownload {
                title: "Fictional Release".to_owned(),
                download_client: Some(name),
                download_client_id: Some(HASH.to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let bounded = ctx
            .service
            .clone()
            .with_client_status_wait(Duration::from_millis(100));

        // A late client with no snapshot reads as unreachable, not missing.
        let started = Instant::now();
        let rows = bounded
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                bounded: true,
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let elapsed = started.elapsed();
        let view = find(&rows, download.id.0);
        assert_eq!(view.status, "unknown", "{backend:?}");
        assert!(view.status_as_of.is_none());
        assert!(
            elapsed < Duration::from_millis(500),
            "{backend:?}: bounded read took {elapsed:?}"
        );

        // Cache an empty answer, then serve it after the client goes quiet:
        // the torrent absent from the snapshot is unknown, never missing.
        state.delay_ms.store(0, Ordering::SeqCst);
        *state.torrents.lock().unwrap() = json!([]);
        let live = ctx
            .service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        assert_eq!(find(&live, download.id.0).status, "missing", "{backend:?}");

        state.delay_ms.store(1_000, Ordering::SeqCst);
        let rows = bounded
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                bounded: true,
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let view = find(&rows, download.id.0);
        assert_eq!(view.status, "unknown", "{backend:?}");
        assert!(view.status_as_of.is_none());
    }
}

#[tokio::test]
async fn client_polls_run_in_parallel() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let mut ids = Vec::new();
        for index in 0..3 {
            let hash = format!("{index:040x}");
            let (url, _state) = spawn_qbit(json!([torrent(&hash, "downloading", 0.5)]), 500).await;
            let name = add_client(&ctx.service, &format!("qbit-par-{index}"), &url).await;
            let download = ctx
                .service
                .create_download(NewDownload {
                    title: format!("Release {index}"),
                    download_client: Some(name),
                    download_client_id: Some(hash),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            ids.push(download.id.0);
        }

        let started = Instant::now();
        let rows = ctx
            .service
            .list_downloads_with_status(&ListDownloads {
                filter: Some("all".to_owned()),
                bounded: true,
                ..ListDownloads::default()
            })
            .await
            .unwrap();
        let elapsed = started.elapsed();
        for id in ids {
            let view = find(&rows, id);
            assert_eq!(view.status, "downloading", "{backend:?}");
            assert!((view.progress - 50.0).abs() < 0.01);
        }
        // Three 500 ms answers sequentially would take 1.5 s.
        assert!(
            elapsed < Duration::from_millis(1_300),
            "{backend:?}: polls serialized ({elapsed:?})"
        );
    }
}
