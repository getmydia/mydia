//! Library API download control actor attribution and bounded status polling
//! (`MydiaWeb.LibrarySchema.Resolvers.Downloads`,
//! `Mydia.LibraryApi.Principal.actor_opts/1`).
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

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_graphql::{Request, Variables};
use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_downloads::Downloads;
use mydia_downloads::history::NewDownload;
use mydia_downloads::model::ClientConfigInput;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library_api::LibraryApiFeature;
use mydia_library_api::schema::{self, LibCtx, execute, to_json};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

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

async fn spawn_qbit(torrents: Value, delay_ms: u64) -> (String, QbitState) {
    let state = QbitState {
        torrents: Arc::new(Mutex::new(torrents)),
        delay_ms: Arc::new(AtomicU64::new(delay_ms)),
    };
    let app = Router::new()
        .route("/api/v2/torrents/info", get(qbit_info))
        .route("/api/v2/torrents/delete", post(qbit_ok))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), state)
}

async fn add_client(service: &Downloads, url: &str) -> String {
    let (host, port) = host_port(url);
    service
        .create_client_config(ClientConfigInput {
            name: Some("qbit-library-api".to_owned()),
            client_type: Some("qbittorrent".to_owned()),
            host: Some(host),
            port: Some(port),
            api_key: Some("test-key".to_owned()),
            ..ClientConfigInput::default()
        })
        .await
        .unwrap()
        .name
}

fn host_port(url: &str) -> (String, i32) {
    let authority = url.strip_prefix("http://").unwrap();
    let (host, port) = authority.rsplit_once(':').unwrap();
    (host.to_owned(), port.parse().unwrap())
}

async fn state_with_downloads(backend: Backend, wait: Duration) -> (TestDb, AppState) {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db();
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, db).await.unwrap(), opts);
    let events = EventBus::new(64);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2027, 1, 15, 8, 0, 0).unwrap(),
    ));
    let mut services = ServicesBuilder::default();
    LibraryApiFeature
        .provide(
            &ProvideCtx {
                db: db.clone(),
                events: events.clone(),
                clock: clock.clone(),
                config: config.clone(),
            },
            &mut services,
        )
        .unwrap();
    services
        .insert(Arc::new(
            Downloads::new(db.clone(), config.clone(), clock.clone(), events.clone())
                .with_client_status_wait(wait),
        ))
        .unwrap();
    let state = AppState {
        db: db.clone(),
        events,
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    (test_db, state)
}

fn env_principal() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

fn user_principal(id: Uuid) -> Principal {
    Principal::new(
        id,
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

async fn run_gql(state: &AppState, principal: Principal, query: &str) -> Value {
    let schema = schema::schema();
    let resp = execute(
        &schema,
        Request::new(query),
        LibCtx {
            state: state.clone(),
            principal,
        },
    )
    .await;
    to_json(&resp)
}

async fn run_gql_vars(
    state: &AppState,
    principal: Principal,
    query: &str,
    variables: Value,
) -> Value {
    let schema = schema::schema();
    let resp = execute(
        &schema,
        Request::new(query).variables(Variables::from_json(variables)),
        LibCtx {
            state: state.clone(),
            principal,
        },
    )
    .await;
    to_json(&resp)
}

fn cancelled(events: &mut Receiver<ActivityRecord>) -> Vec<ActivityRecord> {
    let mut out = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.kind == "download.cancelled" {
            out.push(event);
        }
    }
    out
}

#[tokio::test]
async fn download_control_attributes_env_key_and_database_user_actors() {
    for backend in backends() {
        let (_db, state) = state_with_downloads(backend, Duration::from_millis(100)).await;
        let (url, _qbit) = spawn_qbit(json!([]), 0).await;
        let downloads = Downloads::from_state(&state);
        let client = add_client(&downloads, &url).await;
        let mut events = state.events.subscribe::<ActivityRecord>();
        let user_id = Uuid::new_v4();

        for (principal, actor_type, actor_id) in [
            (env_principal(), "system", "library_api_key".to_owned()),
            (user_principal(user_id), "user", user_id.to_string()),
        ] {
            let download = downloads
                .create_download(NewDownload {
                    title: format!("Cancel {actor_type}"),
                    download_client: Some(client.clone()),
                    download_client_id: Some("hash-cancel".to_owned()),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            let query = format!(
                r#"mutation {{ cancelDownload(id: "{}") {{ removedId userErrors {{ field code message }} }} }}"#,
                download.id.0
            );
            let body = run_gql(&state, principal.clone(), &query).await;
            assert_eq!(
                body["data"]["cancelDownload"],
                json!({"removedId": download.id.0.to_string(), "userErrors": []}),
                "{backend:?} {actor_type} {body}"
            );
            let records = cancelled(&mut events);
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id.as_str()));

            let download = downloads
                .create_download(NewDownload {
                    title: format!("Reject {actor_type}"),
                    ..NewDownload::default()
                })
                .await
                .unwrap();
            let query = format!(
                r#"mutation {{ rejectRelease(id: "{}") {{ removedId userErrors {{ field code message }} }} }}"#,
                download.id.0
            );
            let body = run_gql(&state, principal.clone(), &query).await;
            assert_eq!(
                body["data"]["rejectRelease"],
                json!({"removedId": download.id.0.to_string(), "userErrors": []}),
                "{backend:?} {actor_type} {body}"
            );
            let records = cancelled(&mut events);
            assert_eq!(records.len(), 1, "{backend:?} {actor_type}");
            assert_eq!(records[0].actor_type.as_deref(), Some(actor_type));
            assert_eq!(records[0].actor_id.as_deref(), Some(actor_id.as_str()));
        }
    }
}

#[tokio::test]
async fn downloads_query_uses_bounded_polling_and_cached_status() {
    for backend in backends() {
        let (_db, state) = state_with_downloads(backend, Duration::from_millis(100)).await;
        let (url, qbit) = spawn_qbit(json!([torrent(HASH, "downloading", 0.25)]), 0).await;
        let downloads = Downloads::from_state(&state);
        let client = add_client(&downloads, &url).await;
        let download = downloads
            .create_download(NewDownload {
                title: "Fictional Release".to_owned(),
                download_client: Some(client),
                download_client_id: Some(HASH.to_owned()),
                ..NewDownload::default()
            })
            .await
            .unwrap();
        let query =
            "query($filter: DownloadFilter) { downloads(filter: $filter) { id status progress } }";

        // A live bounded read answers in time and caches the snapshot.
        let body = run_gql_vars(&state, env_principal(), query, json!({"filter": "ALL"})).await;
        assert_eq!(
            body["data"]["downloads"],
            json!([{"id": download.id.0.to_string(), "status": "DOWNLOADING", "progress": 25.0}]),
            "{backend:?} {body}"
        );

        // The client stops answering: Query.downloads must not hold the GraphQL
        // request for the full adapter timeout; it serves the cached status.
        qbit.delay_ms.store(1_500, Ordering::SeqCst);
        let started = Instant::now();
        let body = run_gql_vars(&state, env_principal(), query, json!({"filter": "ALL"})).await;
        let elapsed = started.elapsed();
        assert_eq!(
            body["data"]["downloads"],
            json!([{"id": download.id.0.to_string(), "status": "DOWNLOADING", "progress": 25.0}]),
            "{backend:?} {body}"
        );
        assert!(
            elapsed < Duration::from_millis(700),
            "{backend:?}: Query.downloads waited {elapsed:?} for an unresponsive client"
        );
    }
}
