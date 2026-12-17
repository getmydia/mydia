//! REST endpoint and service integration tests for `/api/v1/requests/*` on
//! both SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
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
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_library::hooks::{
    CandidateMatchOutcome, LibraryPathData, MetadataFetchError, MetadataLookup, ProviderMetadata,
};
use mydia_library::scan::OutstandingCandidate;
use mydia_requests::{
    FulfillmentContext, FulfillmentOutcome, RequestFulfillmentHook, RequestsFeature,
};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const ADMIN_ID: Uuid = Uuid::from_u128(0xA001);
const ALICE_ID: Uuid = Uuid::from_u128(0xB001);
const BOB_ID: Uuid = Uuid::from_u128(0xB002);
const RESTRICTED_ID: Uuid = Uuid::from_u128(0xB003);

const SEED_USERS: &[&str] = &[
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000a001', 'admin', 'Admin User', 'admin@example.test', 'admin', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b001', 'alice', 'Alice', 'alice@example.test', 'guest', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b002', 'bob', 'Bob', 'bob@example.test', 'user', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
    "INSERT INTO users (id, username, display_name, email, role, inserted_at, updated_at) \
     VALUES ('00000000-0000-0000-0000-00000000b003', 'kid', 'Kid', 'kid@example.test', 'guest', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')",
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
        let metadata_json = self
            .entries
            .get(&provider_id)
            .cloned()
            .ok_or(MetadataFetchError::NotFound)?;
        Ok(ProviderMetadata {
            provider_type: provider_type.to_owned(),
            provider_id,
            media_type: media_type.to_owned(),
            title: "Stub Title".to_owned(),
            original_title: None,
            year: Some(2024),
            tmdb_id: (provider_type == "tmdb")
                .then(|| i32::try_from(provider_id).ok())
                .flatten(),
            tvdb_id: (provider_type == "tvdb")
                .then(|| i32::try_from(provider_id).ok())
                .flatten(),
            imdb_id: None,
            metadata_json: Some(metadata_json),
            episodes: Vec::new(),
        })
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        _candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        Ok(HashMap::new())
    }
}

struct TestApp {
    router: Router,
    events: EventBus,
    test_db: TestDb,
}

impl TestApp {
    async fn new(
        backend: mydia_db::Backend,
        hook: Option<Arc<dyn RequestFulfillmentHook>>,
    ) -> Self {
        let mut entries = HashMap::new();
        entries.insert(70002_i64, json!({ "content_rating": "PG" }).to_string());
        Self::new_with_metadata(backend, hook, entries).await
    }

    async fn new_with_metadata(
        backend: mydia_db::Backend,
        hook: Option<Arc<dyn RequestFulfillmentHook>>,
        entries: HashMap<i64, String>,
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
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        services
            .insert::<dyn MetadataLookup>(Arc::new(StubMetadata { entries }))
            .unwrap();
        if let Some(hook) = hook {
            services.insert::<dyn RequestFulfillmentHook>(hook).unwrap();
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
    let app = TestApp::new(mydia_db::Backend::Sqlite, None).await;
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
}

#[tokio::test]
async fn requests_rest_lifecycle_and_filters_on_all_backends() {
    for backend in backends() {
        let app = TestApp::new(backend, None).await;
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
                Some("bob-token"),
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
                Some("bob-token"),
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
                &format!("/api/v1/requests?requester_id={BOB_ID}"),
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
                Some("bob-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT);

        // Re-requesting a rejected title is allowed
        let (status, re_requested) = app
            .call(
                "POST",
                "/api/v1/requests",
                Some("bob-token"),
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
        let app = TestApp::new(backend, None).await;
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

        // Approve before the title is in the library: approved, with no link yet.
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
        assert_eq!(approved["media_item_id"], Value::Null);
        assert!(approved["approved_at"].is_string());
        assert_eq!(rx.recv().await.unwrap().kind, "media_request.approved");

        // Once the item exists in the library, re-approving links it.
        let item_id = Uuid::new_v4();
        let item_sql = format!(
            "INSERT INTO media_items (id, type, title, category, tmdb_id, inserted_at, updated_at) \
             VALUES ('{item_id}', 'movie', 'Transition Film', 'movies', 555777, '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z')"
        );
        execute_all(app.test_db.db(), &[item_sql.as_str()]).await;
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
        let app = TestApp::new(backend, Some(hook.clone())).await;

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
        let app = TestApp::new_with_metadata(backend, None, entries).await;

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
    let app = TestApp::new(mydia_db::Backend::Sqlite, None).await;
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
        let app = TestApp::new(backend, None).await;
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
                Some("bob-token"),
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
                Some("bob-token"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(show_after["status"], "pending");
    }
}
