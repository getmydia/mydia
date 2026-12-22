//! REST endpoint and service integration tests for `/api/v1/requests/*` on
//! both SQLite and Postgres.
#![allow(
    clippy::similar_names,
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: TMDB/TVDB ids, a setup failure or an unexpected result must fail the test"
)]

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_library::entities::{episodes, media_items};
use mydia_library::hooks::{
    CandidateMatchOutcome, LibraryPathData, LibraryPathDirectory, MetadataFetchError,
    MetadataLookup, ProviderEpisode, ProviderMetadata, ProviderSearchResult,
};
use mydia_library::scan::OutstandingCandidate;
use mydia_requests::entities::media_requests;
use mydia_requests::{
    FulfillmentContext, FulfillmentOutcome, RequestFulfillmentHook, RequestsFeature,
};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const ADMIN_ID: Uuid = Uuid::from_u128(0xA001);
const ALICE_ID: Uuid = Uuid::from_u128(0xB001);
const BOB_ID: Uuid = Uuid::from_u128(0xB002);
const RESTRICTED_ID: Uuid = Uuid::from_u128(0xB003);
const CAROL_ID: Uuid = Uuid::from_u128(0xB004);

const SEED_USERS: &[&str] = &[
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000a001', 'admin', 'Admin User', 'admin@example.test', 'admin', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b001', 'alice', 'Alice', 'alice@example.test', 'guest', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b002', 'bob', 'Bob', 'bob@example.test', 'user', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b003', 'kid', 'Kid', 'kid@example.test', 'guest', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b004', 'carol', 'Carol', 'carol@example.test', 'guest', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
];

struct StubAuth;

#[async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let (id, role, restrictions, method) = match c.bearer.as_deref() {
            Some("admin-token") => (
                ADMIN_ID,
                Role::Admin,
                Restrictions::default(),
                AuthMethod::Bearer,
            ),
            Some("alice-token") => (
                ALICE_ID,
                Role::Guest,
                Restrictions::default(),
                AuthMethod::Bearer,
            ),
            Some("bob-token") => (
                BOB_ID,
                Role::User,
                Restrictions::default(),
                AuthMethod::Bearer,
            ),
            Some("carol-token") => (
                CAROL_ID,
                Role::Guest,
                Restrictions::default(),
                AuthMethod::Bearer,
            ),
            Some("restricted-token") => (
                RESTRICTED_ID,
                Role::Guest,
                Restrictions::new(Some(vec!["movie".to_owned()]), Some(12)),
                AuthMethod::Bearer,
            ),
            Some(_) => return Err(AuthFailure::InvalidToken),
            None => match c.session.as_deref() {
                Some("alice-cookie") => (
                    ALICE_ID,
                    Role::Guest,
                    Restrictions::default(),
                    AuthMethod::Session,
                ),
                Some("admin-cookie") => (
                    ADMIN_ID,
                    Role::Admin,
                    Restrictions::default(),
                    AuthMethod::Session,
                ),
                Some(_) => return Err(AuthFailure::InvalidToken),
                None => return Ok(None),
            },
        };
        Ok(Some(Principal::new(id, role, restrictions, None, method)))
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

#[derive(Clone)]
struct StubFulfillment {
    outcome: Arc<Mutex<Result<FulfillmentOutcome, String>>>,
    calls: Arc<Mutex<Vec<Uuid>>>,
}

impl StubFulfillment {
    fn fail(message: &str) -> Self {
        Self {
            outcome: Arc::new(Mutex::new(Err(message.to_owned()))),
            calls: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn set_outcome(&self, outcome: Result<FulfillmentOutcome, String>) {
        *self.outcome.lock().unwrap() = outcome;
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait]
impl RequestFulfillmentHook for StubFulfillment {
    async fn fulfill(&self, ctx: &FulfillmentContext) -> Result<FulfillmentOutcome, String> {
        self.calls.lock().unwrap().push(ctx.request.id);
        self.outcome.lock().unwrap().clone()
    }
}

struct StubMetadata {
    entries: HashMap<i64, String>,
    /// `search_add` answers, keyed `"<provider>:<media_type>:<query>"`.
    searches: HashMap<String, Vec<ProviderSearchResult>>,
    /// Counts `fetch_by_ref` calls.
    fetches: Arc<std::sync::atomic::AtomicUsize>,
    /// When set, `fetch_by_ref` waits for a permit before answering.
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

struct TestPaths {
    paths: Vec<LibraryPathData>,
}

fn test_path(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

#[async_trait]
impl LibraryPathDirectory for TestPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.paths.clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.paths.iter().find(|path| path.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                self.paths
                    .iter()
                    .find(|path| path.id == id.to_string())
                    .map(|path| (*id, path.path.clone()))
            })
            .collect())
    }

    async fn default_path(&self, _kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }
}

fn entry_i32(value: &Value, key: &str) -> Option<i32> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())
}

fn stub_metadata(
    entries: &HashMap<i64, String>,
    provider_type: &str,
    provider_id: i64,
    media_type: &str,
) -> Result<ProviderMetadata, MetadataFetchError> {
    let metadata_json = entries
        .get(&provider_id)
        .cloned()
        .ok_or(MetadataFetchError::NotFound)?;
    let value: Value = serde_json::from_str(&metadata_json).unwrap_or(Value::Null);
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map_or_else(|| "Stub Title".to_owned(), str::to_owned);
    let year = entry_i32(&value, "year").or(Some(2024));
    let external = value.get("external_ids");
    let external_i32 = |key: &str| {
        external
            .and_then(|ids| ids.get(key))
            .and_then(Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
    };
    let (tmdb_id, tvdb_id) = if provider_type == "tmdb" {
        (
            i32::try_from(provider_id).ok(),
            entry_i32(&value, "tvdb_id").or_else(|| external_i32("tvdb")),
        )
    } else {
        (
            entry_i32(&value, "tmdb_id").or_else(|| external_i32("tmdb")),
            i32::try_from(provider_id).ok(),
        )
    };
    let episodes = value
        .get("episodes")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|episode| {
                    Some(ProviderEpisode {
                        season_number: entry_i32(episode, "season_number")?,
                        episode_number: entry_i32(episode, "episode_number")?,
                        title: episode
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        air_date: None,
                        absolute_number: None,
                        provider_episode_id: None,
                        metadata_json: Some(episode.to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ProviderMetadata {
        provider_type: provider_type.to_owned(),
        provider_id,
        media_type: media_type.to_owned(),
        title,
        original_title: value
            .get("original_title")
            .and_then(Value::as_str)
            .map(str::to_owned),
        year,
        tmdb_id,
        tvdb_id,
        imdb_id: value
            .get("imdb_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        metadata_json: Some(metadata_json),
        episodes,
    })
}

#[async_trait]
impl MetadataLookup for StubMetadata {
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        _fetch_episodes: bool,
        _season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        self.fetches
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if let Some(gate) = &self.gate {
            gate.acquire().await.unwrap().forget();
        }
        stub_metadata(&self.entries, provider_type, provider_id, media_type)
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        _candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        Ok(HashMap::new())
    }

    async fn search_add(
        &self,
        provider_type: &str,
        media_type: &str,
        query: &str,
        _year: Option<i32>,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        Ok(self
            .searches
            .get(&format!("{provider_type}:{media_type}:{query}"))
            .cloned()
            .unwrap_or_default())
    }
}

async fn exec_sql(db: &mydia_db::Db, statements: &[String]) {
    let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
    execute_all(db, &refs).await;
}

struct TestApp {
    router: Router,
    events: EventBus,
    test_db: TestDb,
    /// `MetadataLookup::fetch_by_ref` calls so far.
    fetches: Arc<std::sync::atomic::AtomicUsize>,
}

impl TestApp {
    async fn new(backend: mydia_db::Backend) -> Self {
        let mut entries = HashMap::new();
        entries.insert(70002_i64, json!({ "content_rating": "PG" }).to_string());
        entries.insert(
            438_631_i64,
            json!({ "title": "Dune", "year": 2021, "content_rating": "PG-13" }).to_string(),
        );
        entries.insert(
            555_777_i64,
            json!({ "title": "Transition Film", "year": 2021 }).to_string(),
        );
        Self::new_with_metadata(backend, entries).await
    }

    async fn new_with_metadata(backend: mydia_db::Backend, entries: HashMap<i64, String>) -> Self {
        Self::new_with_optional_hook(backend, None, entries).await
    }

    async fn new_with_optional_hook(
        backend: mydia_db::Backend,
        hook: Option<Arc<dyn RequestFulfillmentHook>>,
        entries: HashMap<i64, String>,
    ) -> Self {
        Self::build(backend, hook, entries, false, None, HashMap::new(), None).await
    }

    /// As [`Self::new_with_metadata`], with the job queue registered so an
    /// approval can enqueue `EpisodeFetch` and the search jobs.
    async fn new_with_jobs(backend: mydia_db::Backend, entries: HashMap<i64, String>) -> Self {
        Self::build(backend, None, entries, true, None, HashMap::new(), None).await
    }

    /// As [`Self::new_with_metadata`], with every metadata fetch held until a
    /// permit is added to the returned gate.
    async fn new_gated(
        backend: mydia_db::Backend,
        entries: HashMap<i64, String>,
    ) -> (Self, Arc<tokio::sync::Semaphore>) {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let app = Self::build(
            backend,
            None,
            entries,
            false,
            Some(gate.clone()),
            HashMap::new(),
            None,
        )
        .await;
        (app, gate)
    }

    async fn new_with_search_and_paths(
        backend: mydia_db::Backend,
        entries: HashMap<i64, String>,
        searches: HashMap<String, Vec<ProviderSearchResult>>,
        paths: Option<Vec<LibraryPathData>>,
    ) -> Self {
        Self::build(backend, None, entries, false, None, searches, paths).await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "test builder: hook, metadata, search, job and path variants"
    )]
    async fn build(
        backend: mydia_db::Backend,
        hook: Option<Arc<dyn RequestFulfillmentHook>>,
        entries: HashMap<i64, String>,
        with_jobs: bool,
        gate: Option<Arc<tokio::sync::Semaphore>>,
        searches: HashMap<String, Vec<ProviderSearchResult>>,
        paths: Option<Vec<LibraryPathData>>,
    ) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        execute_all(&db, SEED_USERS).await;

        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, &db).await.unwrap(), opts);
        let events = EventBus::new(64);
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap(),
        ));
        let feature = RequestsFeature;
        let ctx = ProvideCtx {
            db,
            events: events.clone(),
            clock,
            config,
        };
        let fetches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        services
            .insert::<dyn MetadataLookup>(Arc::new(StubMetadata {
                entries,
                searches,
                fetches: fetches.clone(),
                gate,
            }))
            .unwrap();
        if let Some(paths) = paths {
            services
                .insert::<dyn LibraryPathDirectory>(Arc::new(TestPaths { paths }))
                .unwrap();
        }
        if let Some(hook) = hook {
            services.insert::<dyn RequestFulfillmentHook>(hook).unwrap();
        }
        if with_jobs {
            services
                .insert::<mydia_jobs::Jobs>(Arc::new(mydia_jobs::Jobs::new(
                    ctx.db.clone(),
                    ctx.clock.clone(),
                )))
                .unwrap();
        }
        feature.provide(&ctx, &mut services).unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(feature.settings()).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(RequestsFeature)];
        let router = api_router(state, &features);
        Self {
            router,
            events,
            test_db,
            fetches,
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
        if let Some(tok) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {tok}"));
        }
        let body = match body {
            Some(v) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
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
}

#[tokio::test]
async fn auth_and_csrf_enforced_on_requests_routes() {
    let app = TestApp::new(mydia_db::Backend::Sqlite).await;
    let fake_id = Uuid::new_v4();

    // Anonymous -> 401 on every endpoint
    for (method, path) in [
        ("GET", "/api/v1/requests"),
        ("POST", "/api/v1/requests"),
        ("GET", "/api/v1/requests/me"),
        ("GET", "/api/v1/requests/stats"),
        ("GET", &format!("/api/v1/requests/{fake_id}")),
        ("DELETE", &format!("/api/v1/requests/{fake_id}")),
        ("POST", &format!("/api/v1/requests/{fake_id}/approve")),
        ("POST", &format!("/api/v1/requests/{fake_id}/reject")),
    ] {
        let (status, _) = app.call(method, path, None, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
    }

    // Non-admin user -> 403 on admin endpoints
    for (method, path, body) in [
        ("GET", "/api/v1/requests", None),
        ("GET", "/api/v1/requests/stats", None),
        ("POST", &format!("/api/v1/requests/{fake_id}/approve"), None),
        (
            "POST",
            &format!("/api/v1/requests/{fake_id}/reject"),
            Some(json!({ "rejection_reason": "No" })),
        ),
    ] {
        let (status, _) = app.call(method, path, Some("alice-token"), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
    }

    // Cookie write without x-mydia-csrf -> 403
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/requests")
        .header(header::COOKIE, "mydia_session=alice-cookie")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "media_type": "movie", "title": "Dune", "tmdb_id": 438_631 }).to_string(),
        ))
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    // Cookie write with x-mydia-csrf: 1 -> 201
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/requests")
        .header(header::COOKIE, "mydia_session=alice-cookie")
        .header("x-mydia-csrf", "1")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "media_type": "movie", "title": "Dune", "tmdb_id": 438_631 }).to_string(),
        ))
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::CREATED);

    // Only guest accounts may submit requests (Authorization.can_submit_request?/1).
    for token in ["bob-token", "admin-token"] {
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some(token),
                Some(json!({
                    "media_type": "movie",
                    "title": "Role Check",
                    "tmdb_id": 555_000
                })),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{token}: {err}");
    }
}

#[tokio::test]
async fn requests_rest_lifecycle_and_filters_on_all_backends() {
    for backend in backends() {
        let app = TestApp::new(backend).await;
        let mut rx = app.events.subscribe::<ActivityRecord>();

        // 1. Validation rejections (blank title, missing external IDs)
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({ "media_type": "movie", "title": "   ", "tmdb_id": 100 })),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");
        assert_eq!(err["error"]["code"], "invalid");

        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({ "media_type": "movie", "title": "No External Id" })),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");

        // 2. Alice submits a movie request
        let (status, dune) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Dune",
                    "original_title": "Dune",
                    "year": 2021,
                    "tmdb_id": 438_631,
                    "poster_path": "/dune.jpg",
                    "requester_notes": "4K please"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{dune}");
        let dune_id = dune["id"].as_str().unwrap().to_owned();
        assert_eq!(dune["status"], "pending");
        assert_eq!(dune["media_type"], "movie");
        assert_eq!(dune["requester_id"], ALICE_ID.to_string());
        assert_eq!(dune["requester"]["username"], "alice");
        assert_eq!(
            dune["poster_url"],
            "https://image.tmdb.org/t/p/w185/dune.jpg"
        );

        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.kind, "media_request.created");
        assert_eq!(ev.category, "requests");

        // 3. Duplicate active request -> 409; same tmdb_id with tv_show is allowed
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Dune",
                    "tmdb_id": 438_631
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{err}");
        assert_eq!(err["error"]["code"], "conflict");

        let (status, show_same_tmdb) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "tv_show",
                    "title": "Dune Prophecy",
                    "tmdb_id": 438_631,
                    "tvdb_id": 999_111
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{show_same_tmdb}");
        let show_id = show_same_tmdb["id"].as_str().unwrap().to_owned();
        let _ = rx.recv().await.unwrap();

        // 4. Bob cannot read or cancel Alice's request -> 403
        let (status, _) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{dune_id}"),
                Some("bob-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/requests/{dune_id}"),
                Some("bob-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Alice can read her own request
        let (status, fetched) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{dune_id}"),
                Some("alice-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched["id"], dune_id);

        // 5. /me filtering and admin listing filtering
        let (status, alice_mine) = app
            .call("GET", "/api/v1/requests/me", Some("alice-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(alice_mine.as_array().unwrap().len(), 1);

        let (status, alice_tv) = app
            .call(
                "GET",
                "/api/v1/requests/me?media_type=tv_show",
                Some("alice-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(alice_tv.as_array().unwrap().len(), 0);

        let (status, err) = app
            .call(
                "GET",
                "/api/v1/requests/me?status=bogus",
                Some("alice-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");

        let (status, admin_all) = app
            .call(
                "GET",
                "/api/v1/requests?status=all",
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(admin_all.as_array().unwrap().len(), 2);

        let (status, admin_tv) = app
            .call(
                "GET",
                "/api/v1/requests?media_type=tv_show",
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(admin_tv.as_array().unwrap().len(), 1);
        assert_eq!(admin_tv[0]["id"], show_id);

        let (status, admin_bob) = app
            .call(
                "GET",
                &format!("/api/v1/requests?requester_id={CAROL_ID}"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(admin_bob.as_array().unwrap().len(), 1);

        // 6. Reject validation + rejection + re-request after rejection
        let (status, err) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{show_id}/reject"),
                Some("admin-token"),
                Some(json!({ "rejection_reason": "   " })),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{err}");

        let (status, rejected) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{show_id}/reject"),
                Some("admin-token"),
                Some(json!({
                    "rejection_reason": "Not released yet",
                    "admin_notes": "Ask next month"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["status"], "rejected");
        assert_eq!(rejected["rejection_reason"], "Not released yet");
        assert_eq!(rejected["admin_notes"], "Ask next month");
        assert_eq!(rejected["approved_by_id"], ADMIN_ID.to_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.rejected");

        // Cannot reject or cancel a non-pending request -> 409
        let (status, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/requests/{show_id}"),
                Some("carol-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Re-requesting a rejected title is allowed
        let (status, re_requested) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "tv_show",
                    "title": "Dune Prophecy",
                    "tmdb_id": 438_631
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{re_requested}");
        let re_req_id = re_requested["id"].as_str().unwrap().to_owned();
        let _ = rx.recv().await.unwrap();

        // 7. Admin cancels Bob's pending request -> 204
        let (status, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/requests/{re_req_id}"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // 8. Admin approves Alice's request (no body -> defaults)
        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{dune_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "approved");
        assert_eq!(approved["approved_by_id"], ADMIN_ID.to_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_item.added");
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // Approving again is allowed (Elixir has no pending-status guard):
        // it re-approves and keeps the request linked.
        let (status, reapproved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{dune_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{reapproved}");
        assert_eq!(reapproved["status"], "approved");
        assert_eq!(reapproved["approved_by_id"], ADMIN_ID.to_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // 9. Stats endpoint (aggregate and filtered by user_id)
        let (status, summary) = app
            .call("GET", "/api/v1/requests/stats", Some("admin-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        assert_eq!(summary["pending"], 0);
        assert_eq!(summary["approved"], 1);
        assert_eq!(summary["rejected"], 1);
        assert_eq!(summary["total"], 2);
        assert_eq!(summary["users"].as_array().unwrap().len(), 2);

        let (status, alice_stats) = app
            .call(
                "GET",
                &format!("/api/v1/requests/stats?user_id={ALICE_ID}"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{alice_stats}");
        assert_eq!(alice_stats["approved"], 1);
        assert_eq!(alice_stats["total"], 1);
        assert_eq!(alice_stats["users"][0]["user"]["username"], "alice");
    }
}

#[tokio::test]
async fn request_transitions_revoke_approval_and_relink_on_all_backends() {
    for backend in backends() {
        let app = TestApp::new(backend).await;
        let mut rx = app.events.subscribe::<ActivityRecord>();

        // Alice submits a movie request.
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Transition Film",
                    "tmdb_id": 555_777
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let req_id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.created");

        // Approving before the title is in the library creates it.
        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "approved");
        let item_id = Uuid::parse_str(approved["media_item_id"].as_str().unwrap()).unwrap();
        assert!(approved["approved_at"].is_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_item.added");
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // Re-approving links the same existing item without duplicating it.
        let (status, relinked) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({ "admin_notes": "linked" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{relinked}");
        assert_eq!(relinked["status"], "approved");
        assert_eq!(relinked["media_item_id"], item_id.to_string());
        assert_eq!(relinked["admin_notes"], "linked");
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // Rejecting the approved request revokes the approval; the link and
        // approval timestamp remain, as Elixir's reject changeset leaves them.
        let (status, rejected) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/reject"),
                Some("admin-token"),
                Some(json!({
                    "rejection_reason": "Approved by mistake",
                    "admin_notes": "reverted"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{rejected}");
        assert_eq!(rejected["status"], "rejected");
        assert_eq!(rejected["rejection_reason"], "Approved by mistake");
        assert_eq!(rejected["admin_notes"], "reverted");
        assert_eq!(rejected["approved_by_id"], ADMIN_ID.to_string());
        assert_eq!(rejected["media_item_id"], item_id.to_string());
        assert!(rejected["approved_at"].is_string());
        assert!(rejected["rejected_at"].is_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.rejected");

        // Re-approving the rejected request links the existing item again.
        let (status, reapproved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({ "admin_notes": "second chance" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{reapproved}");
        assert_eq!(reapproved["status"], "approved");
        assert_eq!(reapproved["media_item_id"], item_id.to_string());
        assert_eq!(reapproved["admin_notes"], "second chance");
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // Re-approval with an explicit media item re-links the request.
        let second_id = Uuid::new_v4();
        let second_sql = format!(
            "INSERT INTO media_items (id, type, title, category, tmdb_id, inserted_at, updated_at) \
             VALUES ('{second_id}', 'movie', 'Transition Film Alt', 'movies', 555778, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
        );
        execute_all(app.test_db.db(), &[second_sql.as_str()]).await;
        let (status, relinked_again) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({ "media_item_id": second_id })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{relinked_again}");
        assert_eq!(relinked_again["status"], "approved");
        assert_eq!(relinked_again["media_item_id"], second_id.to_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");
    }
}

#[tokio::test]
async fn fulfillment_hook_duplicate_media_and_restriction_masking_on_all_backends() {
    for backend in backends() {
        let item_id = Uuid::new_v4();
        let existing_id = Uuid::new_v4();
        let hook = Arc::new(StubFulfillment::fail("relay unreachable"));
        let mut entries = HashMap::new();
        entries.insert(70002_i64, json!({ "content_rating": "PG" }).to_string());
        let app = TestApp::new_with_optional_hook(backend, Some(hook.clone()), entries).await;

        // Seed an adult-rated library item that will be hidden from the restricted user
        let item_sql = format!(
            "INSERT INTO media_items (id, type, title, category, content_rating_age, tmdb_id, inserted_at, updated_at) \
             VALUES ('{item_id}', 'movie', 'Fulfilled Film', 'movies', 18, 70001, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
        );
        let existing_sql = format!(
            "INSERT INTO media_items (id, type, title, category, content_rating_age, tmdb_id, inserted_at, updated_at) \
             VALUES ('{existing_id}', 'movie', 'Already Owned', 'family', 6, 80001, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
        );
        execute_all(
            app.test_db.db(),
            &[item_sql.as_str(), existing_sql.as_str()],
        )
        .await;

        // 1. Submitting a request for media already in the library -> 409 DuplicateMedia
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Already Owned",
                    "tmdb_id": 80001
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{err}");

        // 2. Restricted user submits a request for a movie (tmdb_id 70002)
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("restricted-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Restricted Check",
                    "tmdb_id": 70002
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let req_id = created["id"].as_str().unwrap().to_owned();

        // 3. Approval fails while fulfillment hook errors -> 503 and request stays pending
        let (status, err) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({ "admin_notes": "retry me" })),
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{err}");
        assert_eq!(hook.call_count(), 1);

        let (status, still_pending) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{req_id}"),
                Some("restricted-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(still_pending["status"], "pending");

        // 4. Hook succeeds on retry -> 200 and links media_item_id
        hook.set_outcome(Ok(FulfillmentOutcome {
            media_item_id: item_id,
            created: true,
        }));
        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({ "admin_notes": "approved now" })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{approved}");
        assert_eq!(approved["status"], "approved");
        assert_eq!(approved["media_item_id"], item_id.to_string());

        // 5. Restricted user sees the request row, but media_item_id is masked (hidden item)
        let (status, mine) = app
            .call("GET", "/api/v1/requests/me", Some("restricted-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(mine.as_array().unwrap().len(), 1);
        assert_eq!(mine[0]["id"], req_id);
        assert_eq!(mine[0]["media_item_id"], Value::Null);

        let (status, single) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{req_id}"),
                Some("restricted-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(single["media_item_id"], Value::Null);

        // Admin sees the unmasked media_item_id
        let (status, admin_single) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{req_id}"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(admin_single["media_item_id"], item_id.to_string());
    }
}

#[tokio::test]
async fn restricted_principal_request_checks_provider_metadata() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(90001_i64, json!({ "content_rating": "R" }).to_string());
        entries.insert(
            90002_i64,
            json!({
                "content_rating": "G",
                "genres": [{ "name": "Animation" }],
                "origin_country": ["JP"]
            })
            .to_string(),
        );
        entries.insert(90003_i64, json!({ "content_rating": "PG" }).to_string());
        let app = TestApp::new_with_metadata(backend, entries).await;

        // Rated R (age 17) is beyond the restricted user's max age 12.
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("restricted-token"),
                Some(json!({ "media_type": "movie", "title": "Adult", "tmdb_id": 90001 })),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}: {err}");
        assert_eq!(
            err["error"]["message"],
            "This title is outside what your account is allowed to access."
        );

        // Category anime_movie is outside the user's allowed category "movie".
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("restricted-token"),
                Some(json!({ "media_type": "movie", "title": "Anime", "tmdb_id": 90002 })),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}: {err}");

        // Allowed category and rating succeeds.
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("restricted-token"),
                Some(json!({ "media_type": "movie", "title": "Fine", "tmdb_id": 90003 })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");

        // An unrestricted user skips the metadata lookup entirely.
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({ "media_type": "movie", "title": "Adult Two", "tmdb_id": 90001 })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
    }
}

#[tokio::test]
async fn openapi_document_exposes_unique_requests_operation_ids() {
    let app = TestApp::new(mydia_db::Backend::Sqlite).await;
    let (status, doc) = app.call("GET", "/api/v1/openapi.json", None, None).await;
    assert_eq!(status, StatusCode::OK);

    let expected = [
        ("/api/v1/requests", "get", "requests_list_all"),
        ("/api/v1/requests", "post", "requests_create_request"),
        ("/api/v1/requests/me", "get", "requests_list_mine"),
        ("/api/v1/requests/stats", "get", "requests_get_stats"),
        ("/api/v1/requests/{id}", "get", "requests_get_request"),
        ("/api/v1/requests/{id}", "delete", "requests_cancel_request"),
        (
            "/api/v1/requests/{id}/approve",
            "post",
            "requests_approve_request",
        ),
        (
            "/api/v1/requests/{id}/reject",
            "post",
            "requests_reject_request",
        ),
    ];

    let mut seen = HashSet::new();
    for (path, method, op_id) in expected {
        let actual = doc["paths"][path][method]["operationId"]
            .as_str()
            .unwrap_or_else(|| panic!("missing operationId for {method} {path}"));
        assert_eq!(actual, op_id);
        assert!(seen.insert(op_id), "duplicate operationId {op_id}");
    }
}

#[tokio::test]
async fn auto_approve_matching_requests_links_pending_requests_on_all_backends() {
    use mydia_requests::{RequestMediaType, RequestStatus, RequestsService};

    for backend in backends() {
        let app = TestApp::new(backend).await;
        let mut rx = app.events.subscribe::<ActivityRecord>();

        let (status, movie_req) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Arrival",
                    "tmdb_id": 329_865
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let movie_req_id = Uuid::parse_str(movie_req["id"].as_str().unwrap()).unwrap();
        let _ = rx.recv().await.unwrap();

        let (status, show_req) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "tv_show",
                    "title": "Same TMDB Show",
                    "tmdb_id": 329_865
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        let show_req_id = Uuid::parse_str(show_req["id"].as_str().unwrap()).unwrap();
        let _ = rx.recv().await.unwrap();

        let media_item_id = Uuid::new_v4();
        let media_sql = format!(
            "INSERT INTO media_items (id, type, title, tmdb_id, inserted_at, updated_at) \
             VALUES ('{media_item_id}', 'movie', 'Arrival', 329865, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
        );
        execute_all(app.test_db.db(), &[media_sql.as_str()]).await;

        let svc = RequestsService::new(
            app.test_db.db().clone(),
            Arc::new(FixedClock::new(
                Utc.with_ymd_and_hms(2026, 12, 16, 13, 0, 0).unwrap(),
            )),
            app.events.clone(),
        );
        let approved = svc
            .auto_approve_matching_requests(
                RequestMediaType::Movie,
                Some(329_865),
                None,
                media_item_id,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(approved.len(), 1);
        assert_eq!(approved[0].id, movie_req_id);
        assert_eq!(approved[0].status, RequestStatus::Approved);
        assert_eq!(approved[0].media_item_id, Some(media_item_id));
        assert_eq!(
            approved[0].admin_notes.as_deref(),
            Some("Automatically approved: title added to library")
        );

        let ev = rx.recv().await.unwrap();
        assert_eq!(ev.kind, "media_request.approved");
        assert_eq!(ev.metadata["auto"], json!(true));

        // The TV show with the same tmdb_id remains pending
        let (status, show_after) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{show_req_id}"),
                Some("carol-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(show_after["status"], "pending");
    }
}

#[tokio::test]
async fn approval_adds_a_movie_to_the_library_with_options_and_activity() {
    for backend in backends() {
        let qp_id = Uuid::new_v4();
        let lp_id = Uuid::new_v4();
        let mut entries = HashMap::new();
        entries.insert(
            424_242_i64,
            json!({
                "title": "Req Film",
                "original_title": "Original Req",
                "year": 2021,
                "imdb_id": "tt424242",
                "content_rating": "PG-13",
                "poster_path": "/backfill424242.jpg"
            })
            .to_string(),
        );
        let app = TestApp::new_with_metadata(backend, entries).await;
        exec_sql(
            app.test_db.db(),
            &[
                format!(
                    "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                     VALUES ('{qp_id}', 'HD-1080p', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
                ),
                format!(
                    "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                     VALUES ('{lp_id}', '/movies', 'movies', true, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
                ),
            ],
        )
        .await;

        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Req Film",
                    "tmdb_id": 424_242
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        let req_id = created["id"].as_str().unwrap().to_owned();
        let mut rx = app.events.subscribe::<ActivityRecord>();

        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                Some(json!({
                    "admin_notes": "approved with profile",
                    "quality_profile_id": qp_id,
                    "library_path_id": lp_id,
                    "monitored": false
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {approved}");
        assert_eq!(approved["status"], "approved");
        let item_id = Uuid::parse_str(approved["media_item_id"].as_str().unwrap()).unwrap();

        let row = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .expect("fulfilled media item");
        assert_eq!(row.r#type, "movie", "{backend:?}");
        assert_eq!(row.title, "Req Film", "{backend:?}");
        assert_eq!(row.original_title.as_deref(), Some("Original Req"));
        assert_eq!(row.year, Some(2021), "{backend:?}");
        assert_eq!(row.tmdb_id, Some(424_242), "{backend:?}");
        assert_eq!(row.tvdb_id, None, "{backend:?}");
        assert_eq!(row.imdb_id.as_deref(), Some("tt424242"));
        assert_eq!(row.metadata_source, None, "{backend:?}");
        assert_eq!(row.monitored, Some(false), "{backend:?}");
        assert_eq!(row.quality_profile_id, Some(DbUuid(qp_id)));
        assert_eq!(row.library_path_id, Some(DbUuid(lp_id)));
        assert_eq!(row.category.as_deref(), Some("movie"));
        assert_eq!(row.content_rating_age, Some(13), "{backend:?}");

        let added = rx.recv().await.unwrap();
        assert_eq!(added.kind, "media_item.added", "{backend:?}");
        assert_eq!(added.actor_type.as_deref(), Some("user"));
        assert_eq!(
            added.actor_id.as_deref(),
            Some(ADMIN_ID.to_string().as_str())
        );
        assert_eq!(added.resource_id, Some(item_id));
        assert_eq!(added.metadata["title"], "Req Film");
        let approved_ev = rx.recv().await.unwrap();
        assert_eq!(approved_ev.kind, "media_request.approved");
        assert_eq!(approved_ev.metadata["auto"], json!(false));
    }
}

#[tokio::test]
async fn approval_adds_a_tv_show_with_tvdb_metadata_and_episodes() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            7_777_i64,
            json!({ "title": "TMDB Show", "year": 2020, "tvdb_id": 8_888 }).to_string(),
        );
        entries.insert(
            8_888_i64,
            json!({
                "title": "TVDB Show",
                "year": 2020,
                "content_rating": "TV-14",
                "poster_path": "/tvdb-show.jpg",
                "episodes": [
                    { "season_number": 1, "episode_number": 1, "title": "Pilot" },
                    { "season_number": 1, "episode_number": 2, "title": "Second" }
                ]
            })
            .to_string(),
        );
        let app = TestApp::new_with_metadata(backend, entries).await;

        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "tv_show",
                    "title": "Req Show",
                    "tmdb_id": 7_777
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        let req_id = created["id"].as_str().unwrap().to_owned();

        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {approved}");
        let item_id = Uuid::parse_str(approved["media_item_id"].as_str().unwrap()).unwrap();

        let row = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .expect("fulfilled show");
        assert_eq!(row.r#type, "tv_show", "{backend:?}");
        assert_eq!(row.title, "TVDB Show", "{backend:?}");
        assert_eq!(row.tmdb_id, Some(7_777), "{backend:?}");
        assert_eq!(row.tvdb_id, Some(8_888), "{backend:?}");
        assert_eq!(row.metadata_source.as_deref(), Some("tvdb"), "{backend:?}");
        assert_eq!(row.monitor_new_seasons.as_deref(), Some("all"));
        assert_eq!(row.content_rating_age, Some(14), "{backend:?}");
        assert!(row.seasons_refreshed_at.is_some(), "{backend:?}");

        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(item_id)))
            .all(app.test_db.db().conn())
            .await
            .unwrap();
        assert_eq!(eps.len(), 2, "{backend:?}");
        assert!(eps.iter().all(|ep| ep.monitored == Some(true)));
    }
}

async fn jobs_for(app: &TestApp, worker: &str) -> Vec<mydia_jobs::Job> {
    let jobs = mydia_jobs::Jobs::new(
        app.test_db.db().clone(),
        Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap(),
        )),
    );
    jobs.history(&mydia_jobs::HistoryFilter {
        worker: Some(worker.to_owned()),
        ..mydia_jobs::HistoryFilter::default()
    })
    .await
    .unwrap()
}

async fn submit_and_approve(
    app: &TestApp,
    media_type: &str,
    tmdb_id: i64,
    approve_body: Value,
) -> Uuid {
    let (status, created) = app
        .call(
            "POST",
            "/api/v1/requests",
            Some("carol-token"),
            Some(json!({ "media_type": media_type, "title": "Req", "tmdb_id": tmdb_id })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let req_id = created["id"].as_str().unwrap().to_owned();
    let (status, approved) = app
        .call(
            "POST",
            &format!("/api/v1/requests/{req_id}/approve"),
            Some("admin-token"),
            Some(approve_body),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{approved}");
    Uuid::parse_str(approved["media_item_id"].as_str().unwrap()).unwrap()
}

/// `MediaRequests.approve_request/4` takes `search_on_add` from `AddDefaults`:
/// approving a movie queues `MovieSearch` when the setting says so, and
/// nothing when it does not.
#[tokio::test]
async fn approval_queues_a_movie_search_only_when_search_on_add_is_set() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            424_242_i64,
            json!({ "title": "Searched", "year": 2021 }).to_string(),
        );
        entries.insert(
            424_243_i64,
            json!({ "title": "Quiet", "year": 2021 }).to_string(),
        );
        let app = TestApp::new_with_jobs(backend, entries).await;

        let quiet =
            submit_and_approve(&app, "movie", 424_243, json!({ "search_on_add": false })).await;
        assert!(
            jobs_for(&app, "Mydia.Jobs.MovieSearch").await.is_empty(),
            "{backend:?}: search_on_add=false queues nothing"
        );

        let searched =
            submit_and_approve(&app, "movie", 424_242, json!({ "search_on_add": true })).await;
        let searches = jobs_for(&app, "Mydia.Jobs.MovieSearch").await;
        assert_eq!(searches.len(), 1, "{backend:?}");
        assert_eq!(
            searches[0].args["media_item_id"],
            json!(searched.to_string()),
            "{backend:?}"
        );
        assert_eq!(searches[0].args["mode"], "specific", "{backend:?}");
        assert_eq!(searches[0].args["bypass_delay"], true, "{backend:?}");
        assert_ne!(searched, quiet);
    }
}

/// A TV approval hands `season_monitoring` and `search_on_add` to
/// `EpisodeFetch` (which searches once episodes exist) and stores the
/// `monitor_new_seasons` the season mode maps to.
#[tokio::test]
async fn approval_applies_season_monitoring_and_search_on_add_to_a_tv_show() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            7_777_i64,
            json!({ "title": "Show", "year": 2020 }).to_string(),
        );
        let app = TestApp::new_with_jobs(backend, entries).await;

        let item_id = submit_and_approve(
            &app,
            "tv_show",
            7_777,
            json!({ "season_monitoring": "first", "search_on_add": true }),
        )
        .await;

        let row = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .expect("fulfilled show");
        assert_eq!(
            row.monitor_new_seasons.as_deref(),
            Some("none"),
            "{backend:?}"
        );
        let fetches = jobs_for(&app, "Mydia.Jobs.EpisodeFetch").await;
        assert_eq!(fetches.len(), 1, "{backend:?}");
        assert_eq!(fetches[0].args["season_monitoring"], "first", "{backend:?}");
        assert_eq!(fetches[0].args["search_on_add"], true, "{backend:?}");
    }
}

#[tokio::test]
async fn approval_leaves_the_request_pending_when_metadata_fails() {
    for backend in backends() {
        let app = TestApp::new_with_metadata(backend, HashMap::new()).await;
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "No Metadata",
                    "tmdb_id": 999_999
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        let req_id = created["id"].as_str().unwrap().to_owned();
        let mut rx = app.events.subscribe::<ActivityRecord>();

        let (status, err) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{backend:?}: {err}"
        );
        assert_eq!(err["error"]["code"], "unavailable");

        let (status, still_pending) = app
            .call(
                "GET",
                &format!("/api/v1/requests/{req_id}"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(still_pending["status"], "pending");
        assert_eq!(still_pending["media_item_id"], Value::Null);
        assert!(
            media_items::Entity::find()
                .filter(media_items::Column::TmdbId.eq(999_999))
                .one(app.test_db.db().conn())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            rx.try_recv().is_err(),
            "no approved event for a failed approval"
        );
    }
}

/// Polls until the request for `tmdb_id` has a stored poster (the backfill
/// runs in a background task after the listing responds).
async fn wait_for_poster(app: &TestApp, tmdb_id: i32) -> Option<String> {
    for _ in 0..200 {
        let row = media_requests::Entity::find()
            .filter(media_requests::Column::TmdbId.eq(tmdb_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .unwrap();
        if row.poster_path.is_some() {
            return row.poster_path;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    None
}

#[tokio::test]
async fn listed_requests_backfill_missing_posters_in_the_background() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            61_000_i64,
            json!({
                "title": "Poster Film",
                "year": 2020,
                "poster_path": "/backfill61000.jpg"
            })
            .to_string(),
        );
        entries.insert(
            61_001_i64,
            json!({ "title": "No Poster", "year": 2020 }).to_string(),
        );
        let app = TestApp::new_with_metadata(backend, entries).await;

        for body in [
            json!({ "media_type": "movie", "title": "Poster Film", "tmdb_id": 61_000 }),
            json!({ "media_type": "movie", "title": "No Poster", "tmdb_id": 61_001 }),
            json!({ "media_type": "movie", "title": "IMDb Only", "imdb_id": "tt61002" }),
        ] {
            let (status, created) = app
                .call("POST", "/api/v1/requests", Some("carol-token"), Some(body))
                .await;
            assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        }

        let (status, mine) = app
            .call("GET", "/api/v1/requests/me", Some("carol-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}");
        assert_eq!(mine.as_array().unwrap().len(), 3, "{backend:?}");

        // The poster is stored in the background, and the next listing shows it.
        assert_eq!(
            wait_for_poster(&app, 61_000).await.as_deref(),
            Some("/backfill61000.jpg"),
            "{backend:?}"
        );
        let (status, mine) = app
            .call("GET", "/api/v1/requests/me", Some("carol-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}");
        let rows = mine.as_array().unwrap();
        let poster = rows
            .iter()
            .find(|row| row["title"] == "Poster Film")
            .expect("Poster Film row");
        assert_eq!(poster["poster_path"], "/backfill61000.jpg");
        assert_eq!(
            poster["poster_url"],
            "https://image.tmdb.org/t/p/w185/backfill61000.jpg"
        );
        let no_poster = rows
            .iter()
            .find(|row| row["title"] == "No Poster")
            .expect("No Poster row");
        assert_eq!(no_poster["poster_path"], Value::Null);
        let imdb_only = rows
            .iter()
            .find(|row| row["title"] == "IMDb Only")
            .expect("IMDb Only row");
        assert_eq!(imdb_only["poster_path"], Value::Null);

        let empty = media_requests::Entity::find()
            .filter(media_requests::Column::TmdbId.eq(61_001))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(empty.poster_path, None);
    }
}

/// The listing answers without waiting on the provider, and concurrent
/// listings do not start a second backfill for a request already in flight.
#[tokio::test]
async fn poster_backfill_does_not_block_the_listing_or_duplicate_fetches() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            62_000_i64,
            json!({ "title": "Slow Poster", "year": 2020, "poster_path": "/slow.jpg" }).to_string(),
        );
        let (app, gate) = TestApp::new_gated(backend, entries).await;
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({ "media_type": "movie", "title": "Slow Poster", "tmdb_id": 62_000 })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        let fetches_before = app.fetches.load(std::sync::atomic::Ordering::SeqCst);

        // The provider is held shut: a synchronous backfill would hang here.
        for _ in 0..2 {
            let (status, mine) = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                app.call("GET", "/api/v1/requests/me", Some("carol-token"), None),
            )
            .await
            .expect("listing must not wait for the poster fetch");
            assert_eq!(status, StatusCode::OK, "{backend:?}");
            assert_eq!(mine[0]["poster_path"], Value::Null, "{backend:?}");
            tokio::task::yield_now().await;
        }
        for _ in 0..20 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            app.fetches.load(std::sync::atomic::Ordering::SeqCst) - fetches_before,
            1,
            "{backend:?}: one in-flight fetch for the request"
        );

        gate.add_permits(10);
        assert_eq!(
            wait_for_poster(&app, 62_000).await.as_deref(),
            Some("/slow.jpg"),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn duplicate_checks_ignore_imdb_and_only_pending_requests_block() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            654_321_i64,
            json!({ "title": "Approved Then Deleted", "year": 2021 }).to_string(),
        );
        let app = TestApp::new_with_metadata(backend, entries).await;
        let owned_id = Uuid::new_v4();
        exec_sql(
            app.test_db.db(),
            &[format!(
                "INSERT INTO media_items (id, type, title, category, imdb_id, inserted_at, updated_at) \
                 VALUES ('{owned_id}', 'movie', 'IMDb Owned', 'movie', 'tt777', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
            )],
        )
        .await;

        // An IMDb match in the library does not block a request (Elixir checks
        // only TMDB/TVDB ids), and an IMDb duplicate pending request is allowed.
        let (status, first) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "IMDb Owned",
                    "imdb_id": "tt777"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {first}");
        let (status, second) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "IMDb Owned",
                    "imdb_id": "tt777"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {second}");

        // Pending TMDB duplicates are still rejected.
        let (status, _) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({ "media_type": "movie", "title": "First", "tmdb_id": 123_456 })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}");
        let (status, err) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({ "media_type": "movie", "title": "First", "tmdb_id": 123_456 })),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{backend:?}: {err}");

        // An approved request no longer blocks a new request once its item is
        // gone (Elixir's duplicate request check is pending-only).
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Approved Then Deleted",
                    "tmdb_id": 654_321
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");
        let req_id = created["id"].as_str().unwrap().to_owned();
        let (status, approved) = app
            .call(
                "POST",
                &format!("/api/v1/requests/{req_id}/approve"),
                Some("admin-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {approved}");
        execute_all(
            app.test_db.db(),
            &["DELETE FROM media_items WHERE tmdb_id = 654321"],
        )
        .await;
        let (status, again) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("alice-token"),
                Some(json!({
                    "media_type": "movie",
                    "title": "Approved Then Deleted",
                    "tmdb_id": 654_321
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {again}");
    }
}

fn tvdb_search_hit(id: &str, title: &str, year: i32) -> ProviderSearchResult {
    ProviderSearchResult {
        provider_id: id.to_owned(),
        provider: "tvdb".to_owned(),
        media_type: "tv_show".to_owned(),
        title: Some(title.to_owned()),
        year: Some(year),
        poster_path: None,
    }
}

/// A TMDB show with no TVDB cross-reference resolves TVDB's metadata through
/// the TVDB title/year search fallback when a request is approved.
#[tokio::test]
async fn approval_resolves_tvdb_metadata_by_title_search_for_a_tmdb_show() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            77_001_i64,
            json!({ "title": "No Xref Show", "year": 2020 }).to_string(),
        );
        entries.insert(
            99_001_i64,
            json!({
                "title": "TVDB Enriched Show",
                "year": 2020,
                "content_rating": "TV-14",
                "poster_path": "/tvdb-enriched.jpg"
            })
            .to_string(),
        );
        let searches = HashMap::from([(
            "tvdb:tv_show:No Xref Show".to_owned(),
            vec![tvdb_search_hit("99001", "TVDB Enriched Show", 2020)],
        )]);
        let app = TestApp::new_with_search_and_paths(backend, entries, searches, None).await;

        let item_id = submit_and_approve(&app, "tv_show", 77_001, json!({})).await;
        let row = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .expect("fulfilled show");
        assert_eq!(row.title, "TVDB Enriched Show", "{backend:?}");
        assert_eq!(row.tmdb_id, Some(77_001), "{backend:?}");
        assert_eq!(row.tvdb_id, Some(99_001), "{backend:?}");
        assert_eq!(row.metadata_source.as_deref(), Some("tvdb"), "{backend:?}");
        assert_eq!(row.content_rating_age, Some(14), "{backend:?}");
    }
}

/// A movie approved with no library path lands in the library most of its
/// TMDB collection already lives in.
#[tokio::test]
async fn approval_picks_franchise_library_for_a_movie_without_one() {
    for backend in backends() {
        let lp_id = Uuid::new_v4();
        let sibling_id = Uuid::new_v4();
        let mut entries = HashMap::new();
        entries.insert(
            77_002_i64,
            json!({
                "title": "Franchise Film",
                "year": 2021,
                "collection_id": 700,
                "collection_name": "Franchise"
            })
            .to_string(),
        );
        let paths = vec![test_path(lp_id, "/movies", "movies")];
        let app =
            TestApp::new_with_search_and_paths(backend, entries, HashMap::new(), Some(paths)).await;
        exec_sql(
            app.test_db.db(),
            &[
                format!(
                    "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                     VALUES ('{lp_id}', '/movies', 'movies', true, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
                ),
                format!(
                    "INSERT INTO media_items (id, type, title, year, tmdb_id, metadata, monitored, library_path_id, category_override, metadata_source_pinned, inserted_at, updated_at) \
                     VALUES ('{sibling_id}', 'movie', 'Sibling Film', 2020, 70001, '{{\"collection_id\":700}}', TRUE, '{lp_id}', FALSE, FALSE, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
                ),
            ],
        )
        .await;

        let item_id = submit_and_approve(&app, "movie", 77_002, json!({})).await;
        let row = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(app.test_db.db().conn())
            .await
            .unwrap()
            .expect("fulfilled movie");
        assert_eq!(row.title, "Franchise Film", "{backend:?}");
        assert_eq!(row.library_path_id, Some(DbUuid(lp_id)), "{backend:?}");
    }
}

/// The listing's poster backfill resolves a TMDB show with no TVDB
/// cross-reference through TVDB's title search and stores TVDB's poster.
#[tokio::test]
async fn poster_backfill_resolves_tvdb_by_title_search_for_a_tmdb_show() {
    for backend in backends() {
        let mut entries = HashMap::new();
        entries.insert(
            77_003_i64,
            json!({
                "title": "Poster Xref Show",
                "year": 2020,
                "poster_path": "/tmdb-poster.jpg"
            })
            .to_string(),
        );
        entries.insert(
            99_003_i64,
            json!({
                "title": "Poster Xref Show",
                "year": 2020,
                "poster_path": "/tvdb-search-poster.jpg"
            })
            .to_string(),
        );
        let searches = HashMap::from([(
            "tvdb:tv_show:Poster Xref Show".to_owned(),
            vec![tvdb_search_hit("99003", "Poster Xref Show", 2020)],
        )]);
        let app = TestApp::new_with_search_and_paths(backend, entries, searches, None).await;
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("carol-token"),
                Some(json!({
                    "media_type": "tv_show",
                    "title": "Poster Xref Show",
                    "tmdb_id": 77_003
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {created}");

        let (status, _mine) = app
            .call("GET", "/api/v1/requests/me", Some("carol-token"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}");
        assert_eq!(
            wait_for_poster(&app, 77_003).await.as_deref(),
            Some("/tvdb-search-poster.jpg"),
            "{backend:?}"
        );
    }
}
