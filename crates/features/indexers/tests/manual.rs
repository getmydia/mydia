//! Manual search with grab: profile-aware manual ranking and the dialog's
//! download context, plus the manual grab endpoint and its hook contract.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::format_push_string,
    clippy::await_holding_lock,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use chrono::{DateTime, Utc};
use common::FakeServer;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_indexers::IndexersFeature;
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput, TrackerRuleInput};
use mydia_indexers::hooks::{
    AutoGrabError, DownloadGrab, FilePreviewError, GrabError, GrabTarget, ManualSearchDownloads,
    TrackerGrabCounts,
};
use mydia_indexers::model::{
    BlockingDownload, GrabDownload, ManualFilePreview, ManualGrabInput, ManualGrabOutcome,
    ManualGrabTarget, ManualSearchContext, PreviewFile, PriorAttempt, SearchResult,
};
use mydia_quality::{
    QualityDirectory, QualityProfileInput, QualityProfileView, QualityService, QualityStandards,
};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_stream::StreamExt as _;
use tower::ServiceExt as _;
use uuid::Uuid;

pub(crate) struct StubAuth;

#[async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let role = match c.bearer.as_deref() {
            Some("admin-token") => Role::Admin,
            Some("user-token") => Role::User,
            Some("readonly-token") => Role::Readonly,
            Some("guest-token") => Role::Guest,
            Some(_) => return Err(AuthFailure::InvalidToken),
            None => return Ok(None),
        };
        Ok(Some(Principal::new(
            Uuid::from_u128(1),
            role,
            Restrictions::default(),
            None,
            AuthMethod::Bearer,
        )))
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

#[derive(Clone, Default)]
struct TestHooks {
    grab: Option<Arc<dyn DownloadGrab>>,
    manual: Option<Arc<dyn ManualSearchDownloads>>,
    counts: Option<Arc<dyn TrackerGrabCounts>>,
}

struct TestApp {
    router: Router,
    state: AppState,
    quality: QualityService,
    _db: TestDb,
}

impl TestApp {
    async fn new(backend: mydia_db::Backend, hooks: TestHooks) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let events = EventBus::new(32);
        let quality = QualityService::new(
            test_db.db().clone(),
            config.clone(),
            events.clone(),
            clock.clone(),
        );
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events,
            clock,
            config,
        };
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        services
            .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
            .unwrap();
        IndexersFeature.provide(&ctx, &mut services).unwrap();
        if let Some(grab) = hooks.grab {
            services.insert::<dyn DownloadGrab>(grab).unwrap();
        }
        if let Some(manual) = hooks.manual {
            services
                .insert::<dyn ManualSearchDownloads>(manual)
                .unwrap();
        }
        if let Some(counts) = hooks.counts {
            services.insert::<dyn TrackerGrabCounts>(counts).unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(IndexersFeature.settings()).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(IndexersFeature)];
        let router = api_router(state.clone(), &features);
        Self {
            router,
            state,
            quality,
            _db: test_db,
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match body {
            Some(value) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, json)
    }

    async fn call_manual_search(
        &self,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let (status, events) = self.manual_search_events(token, body).await;
        if status != StatusCode::OK {
            return (status, events.into_iter().next().unwrap_or(Value::Null));
        }
        let response = events
            .into_iter()
            .rev()
            .find(|event| event["type"] == "done")
            .map_or(Value::Null, |event| event["response"].clone());
        (status, response)
    }

    async fn manual_search_events(
        &self,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Vec<Value>) {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/v1/indexers/search/manual");
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match body {
            Some(value) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .router
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let is_stream = res
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            == Some("application/x-ndjson");
        if is_stream {
            assert_eq!(res.headers().get("x-accel-buffering").unwrap(), "no");
        }
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        if !is_stream {
            let json = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            return (status, vec![json]);
        }
        let events = String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (status, events)
    }

    async fn open_manual_search(
        &self,
        token: &str,
        body: Value,
    ) -> (StatusCode, axum::body::BodyDataStream) {
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/indexers/search/manual")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        (status, res.into_body().into_data_stream())
    }

    async fn create_jackett(&self, base_url: &str, name: &str) {
        ConfigStore::new(self.state.db.clone(), self.state.config.clone())
            .create_indexer(IndexerConfigInput {
                name: Some(name.to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(base_url.to_owned()),
                api_key: Some("key".to_owned()),
                ..IndexerConfigInput::default()
            })
            .await
            .unwrap();
    }

    async fn create_profile(&self, name: &str, standards: QualityStandards) -> QualityProfileView {
        self.quality
            .create_profile(QualityProfileInput {
                name: name.to_owned(),
                description: None,
                upgrades_allowed: Some(true),
                upgrade_until_score: Some(85),
                min_upgrade_margin: Some(5),
                grab_delay_hours: Some(0),
                quality_standards: standards,
            })
            .await
            .unwrap()
    }
}

const TS: &str = "2026-01-01T00:00:00Z";

async fn insert_media_item(
    db: &mydia_db::Db,
    id: Uuid,
    kind: &str,
    title: &str,
    year: i32,
    profile_id: Option<Uuid>,
) {
    let profile = profile_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, quality_profile_id, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {year}, true, {profile}, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode(
    db: &mydia_db::Db,
    id: Uuid,
    media_item_id: Uuid,
    season: i32,
    episode: i32,
    air_date: &str,
) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, air_date, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', {season}, {episode}, true, '{air_date}', '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_movie_file(
    db: &mydia_db::Db,
    media_item_id: Uuid,
    relative_path: &str,
    resolution: &str,
    codec: &str,
    size: i64,
) {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, relative_path, resolution, codec, size, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', '{relative_path}', '{resolution}', '{codec}', {size}, '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode_file(
    db: &mydia_db::Db,
    media_item_id: Uuid,
    episode_id: Uuid,
    relative_path: &str,
    resolution: &str,
    codec: &str,
    size: i64,
) {
    let file_id = Uuid::new_v4();
    let link_id = Uuid::new_v4();
    execute_all(
        db,
        &[
            &format!(
                "INSERT INTO media_files (id, media_item_id, episode_id, relative_path, resolution, codec, size, inserted_at, updated_at) \
                 VALUES ('{file_id}', '{media_item_id}', '{episode_id}', '{relative_path}', '{resolution}', '{codec}', {size}, '{TS}', '{TS}')"
            ),
            &format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{link_id}', '{file_id}', '{episode_id}', '{TS}', '{TS}')"
            ),
        ],
    )
    .await;
}

fn torznab_xml(items: &[(&str, &str, i64)]) -> String {
    let mut body = String::from(
        r#"<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#,
    );
    for (title, guid, seeders) in items {
        body.push_str("<item>");
        body.push_str(&format!("<title>{title}</title>"));
        body.push_str(&format!("<guid>{guid}</guid>"));
        body.push_str(&format!(
            r#"<enclosure url="http://example.test/{guid}.torrent" length="1000"/>"#
        ));
        body.push_str(r#"<torznab:attr name="category" value="2040"/>"#);
        body.push_str(&format!(
            r#"<torznab:attr name="seeders" value="{seeders}"/>"#
        ));
        body.push_str(r#"<torznab:attr name="peers" value="2"/>"#);
        body.push_str("</item>");
    }
    body.push_str("</channel></rss>");
    body
}

/// Reads newline-delimited JSON events from a manual-search response stream.
struct StreamEvents {
    stream: axum::body::BodyDataStream,
    buffer: String,
}

impl StreamEvents {
    fn new(stream: axum::body::BodyDataStream) -> Self {
        Self {
            stream,
            buffer: String::new(),
        }
    }

    async fn next_event(&mut self) -> Option<Value> {
        loop {
            if let Some(index) = self.buffer.find('\n') {
                let line = self.buffer[..index].trim().to_owned();
                self.buffer.drain(..=index);
                if !line.is_empty() {
                    return Some(serde_json::from_str(&line).unwrap());
                }
                continue;
            }
            let chunk = self.stream.next().await?;
            self.buffer
                .push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        }
    }
}

/// A Jackett-compatible indexer server that holds every answer until the test
/// releases its gate.
async fn gated_indexer_server(released: watch::Receiver<bool>) -> FakeServer {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new()
        .fallback(gated_indexer_response)
        .with_state(released);
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    FakeServer {
        base: format!("http://{addr}"),
        requests: Arc::new(Mutex::new(Vec::new())),
        addr,
    }
}

async fn gated_indexer_response(State(mut released): State<watch::Receiver<bool>>) -> Response {
    loop {
        let open = *released.borrow();
        if open || released.changed().await.is_err() {
            break;
        }
    }
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/xml")
        .body(Body::from(torznab_xml(&[(
            "Slow Release 1999 1080p WEB-DL x264",
            "slow",
            10,
        )])))
        .unwrap()
}

struct FakeManual {
    target: Mutex<Option<ManualSearchContext>>,
    prior: Mutex<HashMap<String, PriorAttempt>>,
    blocking: Mutex<Vec<BlockingDownload>>,
    fail: bool,
}

impl FakeManual {
    fn new() -> Self {
        Self {
            target: Mutex::new(None),
            prior: Mutex::new(HashMap::new()),
            blocking: Mutex::new(Vec::new()),
            fail: false,
        }
    }

    fn with_failure() -> Self {
        Self {
            fail: true,
            ..Self::new()
        }
    }
}

#[async_trait]
impl ManualSearchDownloads for FakeManual {
    async fn blocking_downloads(
        &self,
        target: &ManualSearchContext,
    ) -> Result<Vec<BlockingDownload>, String> {
        if self.fail {
            return Err("boom".to_owned());
        }
        *self.target.lock().unwrap() = Some(target.clone());
        Ok(self.blocking.lock().unwrap().clone())
    }

    async fn prior_attempts(
        &self,
        target: &ManualSearchContext,
        _results: &[SearchResult],
    ) -> Result<HashMap<String, PriorAttempt>, String> {
        if self.fail {
            return Err("boom".to_owned());
        }
        *self.target.lock().unwrap() = Some(target.clone());
        Ok(self.prior.lock().unwrap().clone())
    }
}

#[derive(Default)]
struct FakeGrab {
    calls: Mutex<Vec<ManualGrabInput>>,
    error: Mutex<Option<GrabError>>,
}

#[async_trait]
impl DownloadGrab for FakeGrab {
    async fn initiate(
        &self,
        _result: &SearchResult,
        _target: &GrabTarget,
    ) -> Result<(), AutoGrabError> {
        Ok(())
    }

    async fn initiate_manual(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError> {
        self.calls.lock().unwrap().push(request.clone());
        if let Some(error) = self.error.lock().unwrap().clone() {
            return Err(error);
        }
        let season_pack = request.episode_id.is_none() && request.season_number.is_some();
        let now = Utc::now();
        Ok(ManualGrabOutcome {
            download: GrabDownload {
                id: Uuid::from_u128(7),
                title: request.result.title.clone(),
                indexer: Some(request.result.indexer.clone()),
                download_url: Some(request.result.download_url.clone()),
                media_item_id: request.media_item_id,
                episode_id: request.episode_id,
                library_path_id: request.library_path_id,
                download_client: request.client_name.clone(),
                download_client_id: Some("client-id-1".to_owned()),
                metadata: json!({"season_pack": season_pack}),
                inserted_at: now,
                updated_at: now,
            },
            target: ManualGrabTarget {
                media_item_id: request.media_item_id,
                episode_id: request.episode_id,
                season_number: request.season_number,
                season_pack,
                library_path_id: request.library_path_id,
                client_name: request.client_name.clone(),
                category: request.category.clone(),
            },
        })
    }

    async fn file_choice_available(&self) -> bool {
        true
    }

    async fn preview_files(
        &self,
        request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        self.calls.lock().unwrap().push(request.clone());
        if self.error.lock().unwrap().is_some() {
            return Err(FilePreviewError::Failed("secret url".to_owned()));
        }
        Ok(ManualFilePreview {
            id: Uuid::from_u128(9),
            files: vec![PreviewFile {
                index: 0,
                path: "Pack/a.mkv".to_owned(),
                size: 10,
                included: true,
                importable: true,
            }],
        })
    }
}

struct FakeCounts {
    counts: HashMap<String, i64>,
}

#[async_trait]
impl TrackerGrabCounts for FakeCounts {
    async fn grab_counts(&self) -> Result<HashMap<String, i64>, String> {
        Ok(self.counts.clone())
    }
}

fn standards(preferred: &[&str]) -> QualityStandards {
    QualityStandards {
        preferred_resolutions: Some(preferred.iter().map(|s| (*s).to_owned()).collect()),
        ..QualityStandards::default()
    }
}

fn search_result_json(title: &str, url: &str) -> Value {
    json!({
        "title": title,
        "size": 1_000_000,
        "seeders": 20,
        "leechers": 2,
        "download_url": url,
        "indexer": "Test",
    })
}

#[tokio::test]
async fn manual_search_ranks_with_profile_limits_and_identity_kept_and_reports_context() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[
                    ("The Matrix 1999 1080p WEB-DL x264", "clean", 20),
                    ("The Matrix 1999 720p WEB-DL x264", "lowres", 500),
                    ("The Matrix Reloaded 1999 1080p WEB-DL x264", "decoy", 100),
                ]),
            )
        }))
        .await;
        let manual = Arc::new(FakeManual::new());
        manual.prior.lock().unwrap().insert(
            "http://example.test/clean.torrent".to_owned(),
            PriorAttempt {
                kind: "failed".to_owned(),
                reason: Some("boom".to_owned()),
                at: Utc::now(),
            },
        );
        let blocking_id = Uuid::new_v4();
        let blocking_at = Utc::now();
        manual.blocking.lock().unwrap().push(BlockingDownload {
            id: blocking_id,
            title: "An existing download".to_owned(),
            indexer: Some("Test".to_owned()),
            download_url: None,
            media_item_id: None,
            episode_id: None,
            library_path_id: None,
            download_client: Some("client".to_owned()),
            download_client_id: Some("id".to_owned()),
            status: "downloading".to_owned(),
            metadata: json!({}),
            inserted_at: blocking_at,
            updated_at: blocking_at,
        });
        let hooks = TestHooks {
            manual: Some(manual.clone()),
            counts: Some(Arc::new(FakeCounts {
                counts: HashMap::from([("test".to_owned(), 5)]),
            })),
            ..TestHooks::default()
        };
        let app = TestApp::new(backend, hooks).await;
        app.create_jackett(&server.base, "Test").await;
        ConfigStore::new(app.state.db.clone(), app.state.config.clone())
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("Test".to_owned()),
                grab_limit: Some(5),
                ..TrackerRuleInput::default()
            })
            .await
            .unwrap();

        let mut profile_standards = standards(&["1080p"]);
        profile_standards.min_resolution = Some("1080p".to_owned());
        let profile = app.create_profile("Manual 1080p", profile_standards).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(
            &app.state.db,
            movie_id,
            "movie",
            "The Matrix",
            1999,
            Some(profile.id),
        )
        .await;
        insert_movie_file(
            &app.state.db,
            movie_id,
            "The Matrix (1999)/The.Matrix.1999.1080p.BluRay.x264.mkv",
            "1080p",
            "h264",
            555,
        )
        .await;

        let (status, body) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"media_item_id": movie_id, "min_seeders": 0})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["query"], "The Matrix 1999");
        assert_eq!(body["indexers_searched"], 1, "{body}");
        assert!(body["indexer_errors"].as_array().unwrap().is_empty());
        let results = body["results"].as_array().unwrap();
        assert_eq!(results.len(), 3, "{body}");

        // Manual ranking keeps the profile limit violator and the identity
        // mismatch visible, below the clean release.
        assert_eq!(results[0]["result"]["guid"], "clean");
        assert_eq!(results[0]["stream_position"], 0);
        assert!(results[0]["limit_violation"].is_null());
        assert!(results[0]["breakdown"]["limit_violation"].is_null());
        assert_eq!(results[0]["score"], results[0]["breakdown"]["total"]);
        assert_eq!(results[0]["prior_attempt"]["kind"], "failed");
        assert_eq!(results[0]["prior_attempt"]["reason"], "boom");
        assert_eq!(results[0]["limit_reason"], "daily grab limit reached (5/5)");

        assert_eq!(results[1]["result"]["guid"], "lowres");
        assert_eq!(results[1]["stream_position"], 1);
        assert!(
            results[1]["limit_violation"]
                .as_str()
                .unwrap()
                .contains("resolution_below_minimum: 720p"),
            "{body}"
        );
        assert_eq!(
            results[1]["breakdown"]["limit_violation"],
            results[1]["limit_violation"]
        );

        assert_eq!(results[2]["result"]["guid"], "decoy");
        assert_eq!(results[2]["stream_position"], 2);

        // Existing files on disk.
        let existing = &body["existing_files"];
        assert_eq!(existing["kind"], "file");
        assert_eq!(
            existing["filename"],
            "The.Matrix.1999.1080p.BluRay.x264.mkv"
        );
        assert_eq!(existing["resolution"], "1080p");
        assert_eq!(existing["codec"], "AVC");
        assert_eq!(existing["source"], "BluRay");
        assert_eq!(existing["size"], 555);
        assert_eq!(existing["extra_count"], 0);

        // Blocking downloads and prior attempts came from the hook, scoped to
        // the movie context.
        assert_eq!(body["blocking_downloads"][0]["id"], blocking_id.to_string());
        let target = manual.target.lock().unwrap().clone().unwrap();
        assert_eq!(target.media_item_id, Some(movie_id));
        assert_eq!(target.episode_id, None);
        assert_eq!(target.season_number, None);
        assert_eq!(target.media_kind.as_deref(), Some("movie"));
    }
}

#[tokio::test]
async fn manual_search_season_and_episode_contexts_and_existing_files() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let query = req.query_value("q").unwrap_or("");
            if query.starts_with("Test Show S01E01") {
                common::xml_response(
                    200,
                    torznab_xml(&[("Test Show S01E01 1080p WEB-DL x264", "ep-1", 30)]),
                )
            } else {
                common::xml_response(
                    200,
                    torznab_xml(&[("Test Show S01 1080p WEB-DL x264", "pack-1", 40)]),
                )
            }
        }))
        .await;
        let manual = Arc::new(FakeManual::new());
        let app = TestApp::new(
            backend,
            TestHooks {
                manual: Some(manual.clone()),
                ..TestHooks::default()
            },
        )
        .await;
        app.create_jackett(&server.base, "Test").await;
        let show_id = Uuid::new_v4();
        insert_media_item(&app.state.db, show_id, "tv_show", "Test Show", 2020, None).await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        let future_ep = Uuid::new_v4();
        insert_episode(&app.state.db, ep1, show_id, 1, 1, "2020-01-01").await;
        insert_episode(&app.state.db, ep2, show_id, 1, 2, "2020-01-02").await;
        insert_episode(&app.state.db, future_ep, show_id, 1, 3, "2099-01-01").await;
        insert_episode_file(
            &app.state.db,
            show_id,
            ep1,
            "Test Show/Season 01/Test.Show.S01E01.1080p.WEB-DL.x264.mkv",
            "1080p",
            "h264",
            900,
        )
        .await;

        // Season search: existing_files is the season summary, and the target
        // carries the season number for season-pack duplicate scoping.
        let (status, body) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({
                    "media_item_id": show_id,
                    "season_number": 1,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["query"], "Test Show S01");
        let existing = &body["existing_files"];
        assert_eq!(existing["kind"], "season", "{body}");
        assert_eq!(existing["on_disk"], 1);
        // ep1 and ep2 have aired (ep3 is in the future).
        assert_eq!(existing["total"], 2);
        assert_eq!(existing["resolution"], "1080p");
        assert_eq!(existing["codec"], "AVC");
        assert_eq!(existing["source"], "WEB-DL");
        let target = manual.target.lock().unwrap().clone().unwrap();
        assert_eq!(target.media_item_id, Some(show_id));
        assert_eq!(target.season_number, Some(1));
        assert_eq!(target.media_kind.as_deref(), Some("tv_show"));

        // Episode search: resolves the episode's show and derives the query.
        let (status, body) = app
            .call_manual_search(Some("user-token"), Some(json!({"episode_id": ep1})))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["query"], "Test Show S01E01");
        let existing = &body["existing_files"];
        assert_eq!(existing["kind"], "file", "{body}");
        assert_eq!(
            existing["filename"],
            "Test.Show.S01E01.1080p.WEB-DL.x264.mkv"
        );
        assert_eq!(existing["resolution"], "1080p");
        assert_eq!(existing["codec"], "AVC");
        assert_eq!(existing["source"], "WEB-DL");
        assert_eq!(existing["size"], 900);
        let target = manual.target.lock().unwrap().clone().unwrap();
        assert_eq!(target.media_item_id, Some(show_id));
        assert_eq!(target.episode_id, Some(ep1));
    }
}

#[tokio::test]
async fn manual_search_degrades_context_on_hook_error_and_validates_requests() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("The Matrix 1999 1080p WEB-DL x264", "clean", 20)]),
            )
        }))
        .await;
        let app = TestApp::new(
            backend,
            TestHooks {
                manual: Some(Arc::new(FakeManual::with_failure())),
                ..TestHooks::default()
            },
        )
        .await;
        app.create_jackett(&server.base, "Test").await;

        // A failed context hook leaves blocking_downloads empty and the rows
        // without prior attempts instead of failing the search.
        let (status, body) = app
            .call_manual_search(Some("user-token"), Some(json!({"query": "Matrix"})))
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["blocking_downloads"], json!([]));
        assert!(body["results"][0]["prior_attempt"].is_null());
        assert!(body["existing_files"].is_null());

        // Anonymous search is rejected.
        let (status, _) = app
            .call_manual_search(None, Some(json!({"query": "Matrix"})))
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // No context and no query is a validation error.
        let (status, body) = app
            .call_manual_search(Some("user-token"), Some(json!({})))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["error"]["code"], "invalid");

        // A season number without a media item, and a negative season.
        let (status, _) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"query": "Test", "season_number": 1})),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        let (status, _) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"query": "Test", "season_number": -1})),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        // Missing media item and episode are 404.
        let (status, _) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"media_item_id": Uuid::new_v4()})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        let (status, _) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"episode_id": Uuid::new_v4()})),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Season number on a movie is rejected.
        let movie_id = Uuid::new_v4();
        insert_media_item(&app.state.db, movie_id, "movie", "The Matrix", 1999, None).await;
        let (status, _) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({"media_item_id": movie_id, "season_number": 1})),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
}

#[tokio::test]
async fn manual_search_streams_progress_and_reports_the_fast_indexer_first() {
    for backend in backends() {
        let (release_tx, release_rx) = watch::channel(false);
        let slow = gated_indexer_server(release_rx).await;
        let fast = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Fast Release 1999 1080p WEB-DL x264", "fast", 80)]),
            )
        }))
        .await;
        let app = TestApp::new(backend, TestHooks::default()).await;
        app.create_jackett(&slow.base, "Slow Indexer").await;
        app.create_jackett(&fast.base, "Fast Indexer").await;

        let (status, stream) = app
            .open_manual_search("user-token", json!({"query": "Release 1999"}))
            .await;
        assert_eq!(status, StatusCode::OK);
        let mut events = StreamEvents::new(stream);

        let start = tokio::time::timeout(Duration::from_secs(5), events.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(start["type"], "start", "{start}");
        assert_eq!(start["total"], 2);
        assert_eq!(start["file_choice"], false);
        let pending = start["indexers"].as_array().unwrap();
        assert_eq!(pending.len(), 2);
        assert!(
            pending.iter().all(|entry| entry["status"] == "pending"),
            "{start}"
        );
        assert!(
            pending
                .iter()
                .any(|entry| entry["indexer"] == "Slow Indexer")
        );

        // The fast indexer settles and its row streams while the slow indexer
        // is still blocked on its request.
        let fast_event = tokio::time::timeout(Duration::from_secs(5), events.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(fast_event["type"], "indexer_result", "{fast_event}");
        assert_eq!(fast_event["indexer"]["indexer"], "Fast Indexer");
        assert_eq!(fast_event["indexer"]["status"], "ok");
        assert_eq!(fast_event["indexer"]["completed"], 1);
        assert_eq!(fast_event["indexer"]["total"], 2);
        assert_eq!(fast_event["indexer"]["result_count"], 1);
        let rows = fast_event["indexer"]["results"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{fast_event}");
        assert_eq!(rows[0]["result"]["guid"], "fast");
        assert_eq!(rows[0]["stream_position"], 0);
        assert!(rows[0]["score"].is_number());

        release_tx.send(true).unwrap();
        let slow_event = tokio::time::timeout(Duration::from_secs(5), events.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(slow_event["indexer"]["indexer"], "Slow Indexer");
        assert_eq!(slow_event["indexer"]["status"], "ok");
        assert_eq!(slow_event["indexer"]["completed"], 2);
        assert_eq!(
            slow_event["indexer"]["results"].as_array().unwrap().len(),
            2
        );

        let done = tokio::time::timeout(Duration::from_secs(5), events.next_event())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(done["type"], "done", "{done}");
        assert_eq!(done["response"]["query"], "Release 1999");
        assert_eq!(done["response"]["indexers_searched"], 2);
        assert_eq!(done["response"]["results"].as_array().unwrap().len(), 2);
        assert!(events.next_event().await.is_none());
    }
}

#[tokio::test]
async fn manual_search_names_paused_indexers_and_a_retry_keeps_the_known_results() {
    for backend in backends() {
        let till = (Utc::now() + chrono::Duration::hours(2))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let prowlarr = FakeServer::start(FakeServer::handler(move |req| match req.path.as_str() {
            "/api/v1/indexer" => FakeServer::json(
                200,
                &json!([{"id": 1, "name": "Amber Tracker", "enable": true}]),
            ),
            "/api/v1/indexerstatus" => {
                FakeServer::json(200, &json!([{"indexerId": 1, "disabledTill": till}]))
            }
            "/api/v1/search" => FakeServer::json(200, &json!([])),
            _ => FakeServer::text(404, "not found"),
        }))
        .await;
        let jackett = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Retried Release 1999 1080p WEB-DL x264", "retried", 80)]),
            )
        }))
        .await;
        let app = TestApp::new(backend, TestHooks::default()).await;
        app.create_jackett(&jackett.base, "Retried Indexer").await;
        ConfigStore::new(app.state.db.clone(), app.state.config.clone())
            .create_indexer(IndexerConfigInput {
                name: Some("Hub".to_owned()),
                kind: Some("prowlarr".to_owned()),
                base_url: Some(prowlarr.base.clone()),
                api_key: Some("key".to_owned()),
                ..IndexerConfigInput::default()
            })
            .await
            .unwrap();

        let (status, events) = app
            .manual_search_events(Some("user-token"), Some(json!({"query": "Release 1999"})))
            .await;
        assert_eq!(status, StatusCode::OK);
        let start = &events[0];
        assert_eq!(start["type"], "start", "{start}");
        assert_eq!(start["profile"], false);
        assert_eq!(start["cardigann"]["engine"], "builtin", "{start}");
        let settled = |name: &str| {
            events
                .iter()
                .find(|event| {
                    event["type"] == "indexer_result" && event["indexer"]["indexer"] == name
                })
                .map(|event| event["indexer"].clone())
                .unwrap()
        };
        assert_eq!(settled("Hub")["paused"][0]["name"], "Amber Tracker");
        let retried = settled("Retried Indexer");
        assert_eq!(retried["paused"], json!([]));

        // Retrying one indexer ranks its answer with what is already listed,
        // and a release listed twice stays one row.
        let mut known = retried["results"][0]["result"].clone();
        known["title"] = json!("Known Release 1999 1080p WEB-DL x264");
        known["download_url"] = json!("http://example.test/known.torrent");
        known["indexer"] = json!("Other Indexer");
        let (status, response) = app
            .call_manual_search(
                Some("user-token"),
                Some(json!({
                    "query": "Release 1999",
                    "indexer_ids": [retried["indexer_id"]],
                    "known_results": [known, retried["results"][0]["result"]],
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(response["indexers_searched"], 1);
        let mut titles: Vec<&str> = response["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["result"]["title"].as_str().unwrap())
            .collect();
        titles.sort_unstable();
        assert_eq!(
            titles,
            [
                "Known Release 1999 1080p WEB-DL x264",
                "Retried Release 1999 1080p WEB-DL x264"
            ]
        );
    }
}

#[tokio::test]
async fn grab_files_lists_the_picks_and_the_grab_passes_the_choice_on() {
    for backend in backends() {
        let grab = Arc::new(FakeGrab::default());
        let app = TestApp::new(
            backend,
            TestHooks {
                grab: Some(grab.clone()),
                ..TestHooks::default()
            },
        )
        .await;
        let mut body = json!({
            "result": search_result_json("Test Show S01 1080p", "http://example.test/pack.torrent"),
        });
        let path = "/api/v1/indexers/grab/files";

        let (status, response) = app
            .call("POST", path, Some("user-token"), Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let id = Uuid::from_u128(9);
        assert_eq!(
            response,
            json!({"status": "ready", "preview": {"id": id, "files": [
                {"index": 0, "path": "Pack/a.mkv", "size": 10, "included": true, "importable": true},
            ]}})
        );

        body["file_choice"] = json!({"preview_id": id, "indexes": [0]});
        let (status, response) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("user-token"),
                Some(body.clone()),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        let choice = grab.calls.lock().unwrap()[1].file_choice.clone().unwrap();
        assert_eq!((choice.preview_id, choice.indexes), (id, vec![0]));

        // A failure answers its kind only: the message may name the tracker URL.
        *grab.error.lock().unwrap() = Some(GrabError::Internal(String::new()));
        let (status, response) = app
            .call("POST", path, Some("user-token"), Some(body.clone()))
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            response,
            json!({"status": "unavailable", "reason": "failed"})
        );

        let (status, _) = app
            .call("POST", path, Some("readonly-token"), Some(body))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn manual_grab_endpoint_creates_through_hook_and_maps_errors_and_validation() {
    for backend in backends() {
        let grab = Arc::new(FakeGrab::default());
        let app = TestApp::new(
            backend,
            TestHooks {
                grab: Some(grab.clone()),
                ..TestHooks::default()
            },
        )
        .await;
        let show_id = Uuid::new_v4();
        insert_media_item(&app.state.db, show_id, "tv_show", "Test Show", 2020, None).await;
        let episode_id = Uuid::new_v4();
        insert_episode(&app.state.db, episode_id, show_id, 1, 1, "2020-01-01").await;

        let library_path_id = Uuid::new_v4();
        let body = json!({
            "result": search_result_json("Test Show S01 1080p", "http://example.test/pack.torrent"),
            "media_item_id": show_id,
            "season_number": 1,
            "library_path_id": library_path_id,
            "client_name": "client-a",
            "category": "tv-category",
        });
        let (status, response) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("user-token"),
                Some(body),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        assert_eq!(response["download"]["title"], "Test Show S01 1080p");
        assert_eq!(response["download"]["media_item_id"], show_id.to_string());
        assert_eq!(response["download"]["download_client"], "client-a");
        assert_eq!(response["target"]["season_number"], 1);
        assert_eq!(response["target"]["season_pack"], true);
        assert_eq!(
            response["target"]["library_path_id"],
            library_path_id.to_string()
        );
        assert_eq!(response["target"]["category"], "tv-category");
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            let input = &calls[0];
            assert_eq!(input.media_item_id, Some(show_id));
            assert_eq!(input.season_number, Some(1));
            assert_eq!(input.client_name.as_deref(), Some("client-a"));
            assert_eq!(input.actor_type.as_deref(), Some("user"));
            assert_eq!(input.actor_id.as_deref(), Some("manual_search"));
        }

        // Episode context resolves the show when only the episode id is sent.
        let (status, response) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("user-token"),
                Some(json!({
                    "result": search_result_json("Test Show S01E01 1080p", "http://example.test/ep.torrent"),
                    "episode_id": episode_id,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        assert_eq!(response["target"]["season_pack"], false);
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].media_item_id, Some(show_id));
        assert_eq!(calls[1].episode_id, Some(episode_id));
        assert_eq!(calls[1].season_number, None);
        drop(calls);

        // Hook conflict maps to 409 with the Elixir error code as the message.
        *grab.error.lock().unwrap() = Some(GrabError::Conflict("duplicate_download".to_owned()));
        let (status, response) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("user-token"),
                Some(json!({
                    "result": search_result_json("Test Show S01 1080p", "http://example.test/pack.torrent"),
                    "media_item_id": show_id,
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
        assert_eq!(response["error"]["code"], "conflict");
        assert_eq!(response["error"]["message"], "duplicate_download");
        *grab.error.lock().unwrap() = None;

        // Auth: guest/readonly are refused (editor role required), anonymous 401.
        let (status, _) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("readonly-token"),
                Some(json!({
                    "result": search_result_json("Test", "http://example.test/x.torrent"),
                })),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = app
            .call(
                "POST",
                "/api/v1/indexers/grab",
                None,
                Some(json!({
                    "result": search_result_json("Test", "http://example.test/x.torrent"),
                })),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // Validation: missing download_url, negative season, episode/season
        // mismatch, and ids that do not resolve.
        for (body_value, expected) in [
            (
                json!({"result": search_result_json("Title", "  ")}),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "media_item_id": show_id,
                    "season_number": -1,
                }),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "episode_id": episode_id,
                    "season_number": 2,
                }),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "media_item_id": show_id,
                    "episode_id": episode_id,
                }),
                StatusCode::CREATED,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "media_item_id": Uuid::new_v4(),
                }),
                StatusCode::NOT_FOUND,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "episode_id": Uuid::new_v4(),
                }),
                StatusCode::NOT_FOUND,
            ),
            (
                json!({
                    "result": search_result_json("Title", "http://example.test/x.torrent"),
                    "media_item_id": Uuid::new_v4(),
                    "episode_id": episode_id,
                }),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ] {
            let (status, response) = app
                .call(
                    "POST",
                    "/api/v1/indexers/grab",
                    Some("user-token"),
                    Some(body_value.clone()),
                )
                .await;
            assert_eq!(status, expected, "{body_value}: {response}");
        }

        // A missing grab hook is a wiring error (500), not a silent fallback.
        let no_hook = TestApp::new(backend, TestHooks::default()).await;
        let (status, response) = no_hook
            .call(
                "POST",
                "/api/v1/indexers/grab",
                Some("user-token"),
                Some(json!({
                    "result": search_result_json("Test", "http://example.test/x.torrent"),
                })),
            )
            .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
        assert_eq!(response["error"]["code"], "internal");
    }
}

/// A guest may look, but gets no link: it would carry the indexer's API key.
#[tokio::test]
async fn manual_search_withholds_the_links_from_callers_who_may_not_grab() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(
            200,
            torznab_xml(&[
                ("The Matrix 1999 1080p WEB-DL x264", "one", 20),
                ("The Matrix 1999 720p WEB-DL x264", "two", 10),
            ]),
        )
    }))
    .await;
    let app = TestApp::new(backends()[0], TestHooks::default()).await;
    app.create_jackett(&server.base, "Jackett").await;
    let body = || Some(json!({"query": "The Matrix"}));
    for token in ["guest-token", "readonly-token"] {
        let (status, events) = app.manual_search_events(Some(token), body()).await;
        assert_eq!(status, StatusCode::OK);
        let sent = serde_json::to_string(&events).unwrap();
        assert!(!sent.contains("example.test"), "{sent}");
        let rows = events.last().unwrap()["response"]["results"].clone();
        let id = |row: usize| rows[row]["result"]["download_url"].as_str().unwrap();
        assert!(id(0).starts_with("release:"), "{rows}");
        assert_ne!(id(0), id(1), "clients tell rows apart by it");
    }
    let (_, response) = app.call_manual_search(Some("user-token"), body()).await;
    let link = response["results"][0]["result"]["download_url"].clone();
    assert!(link.as_str().unwrap().starts_with("http"), "{response}");
}

/// `/search` lets a guest retry an indexer too, which sends the listed
/// results back: without their links they still merge with the same release.
#[tokio::test]
async fn a_retry_merges_results_whose_links_were_withheld() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        common::xml_response(
            200,
            torznab_xml(&[
                ("The Matrix 1999 1080p WEB-DL x264", "magnet", 20),
                ("The Matrix 1999 720p WEB-DL x264", "file", 10),
            ])
            .replace(
                "http://example.test/magnet.torrent",
                &format!("magnet:?xt=urn:btih:{hash}&amp;tr=http://example.test/PASSKEY"),
            ),
        )
    }))
    .await;
    let app = TestApp::new(backends()[0], TestHooks::default()).await;
    app.create_jackett(&server.base, "Jackett").await;
    let ids = |response: &Value| -> Vec<String> {
        response["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["result"]["download_url"].as_str().unwrap().to_owned())
            .collect()
    };
    let (_, first) = app
        .call_manual_search(Some("guest-token"), Some(json!({"query": "The Matrix"})))
        .await;
    assert!(!first.to_string().contains("example.test"), "{first}");
    let mut known: Vec<Value> = first["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["result"].clone())
        .collect();
    // Listed with more seeders than the retry finds.
    for result in &mut known {
        result["seeders"] = json!(500);
    }
    assert_eq!(known.len(), 2, "{first}");
    let (_, retried) = app
        .call_manual_search(
            Some("guest-token"),
            Some(json!({"query": "The Matrix", "known_results": known})),
        )
        .await;
    assert_eq!(ids(&retried), ids(&first));
    for row in retried["results"].as_array().unwrap() {
        assert_ne!(row["result"]["seeders"], 500, "{retried}");
    }
}
