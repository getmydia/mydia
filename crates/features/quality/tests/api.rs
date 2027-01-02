//! REST endpoint tests for `/api/v1/quality/*` on both SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_quality::QualityFeature;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct StubAuth;

#[async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let role = match c.bearer.as_deref() {
            Some("admin-token") => Role::Admin,
            Some("user-token") => Role::User,
            Some(_) => return Err(AuthFailure::InvalidToken),
            None => match c.session.as_deref() {
                Some("admin-cookie") => Role::Admin,
                Some(_) => return Err(AuthFailure::InvalidToken),
                None => return Ok(None),
            },
        };
        Ok(Some(Principal::new(
            Uuid::from_u128(1),
            role,
            Restrictions::default(),
            None,
            if c.bearer.is_some() {
                AuthMethod::Bearer
            } else {
                AuthMethod::Session
            },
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

struct TestApp {
    router: Router,
    _db: TestDb,
}

impl TestApp {
    async fn new(backend: mydia_db::Backend) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, &db).await.unwrap(), opts);
        let events = EventBus::new(16);
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap(),
        ));
        let feature = QualityFeature;
        let ctx = ProvideCtx {
            db,
            events,
            clock,
            config,
        };
        let mut services = ServicesBuilder::default();
        services
            .insert::<dyn Authenticator>(Arc::new(StubAuth))
            .unwrap();
        feature.provide(&ctx, &mut services).unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(feature.settings()).unwrap()),
        };
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(QualityFeature)];
        let router = api_router(state, &features);
        Self {
            router,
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
async fn auth_and_csrf_enforced_on_quality_routes() {
    let app = TestApp::new(mydia_db::Backend::Sqlite).await;

    // Anonymous -> 401
    let (status, _) = app
        .call("GET", "/api/v1/quality/profiles", None, None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Non-admin user -> 403
    let (status, _) = app
        .call("GET", "/api/v1/quality/profiles", Some("user-token"), None)
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Cookie write without x-mydia-csrf -> 403
    let req = Request::builder()
        .method("POST")
        .uri("/api/v1/quality/profiles")
        .header(header::COOKIE, "mydia_session=admin-cookie")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn quality_rest_api_roundtrip_on_all_backends() {
    for backend in backends() {
        let app = TestApp::new(backend).await;
        let tok = Some("admin-token");

        // 1. Create profile
        let (status, created) = app
            .call(
                "POST",
                "/api/v1/quality/profiles",
                tok,
                Some(json!({
                    "name": "HD-1080p",
                    "description": "1080p releases",
                    "upgrades_allowed": true,
                    "upgrade_until_score": 85,
                    "min_upgrade_margin": 5,
                    "grab_delay_hours": 0,
                    "quality_standards": {
                        "preferred_resolutions": ["1080p"],
                        "preferred_video_codecs": ["h265", "h264"],
                        "preferred_sources": ["BluRay", "WEB-DL"],
                        "excluded_sources": ["CAM", "Telesync"]
                    }
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let profile_id = created["id"].as_str().unwrap().to_owned();
        assert_eq!(created["name"], "HD-1080p");

        // 2. List & Get profile
        let (status, list) = app.call("GET", "/api/v1/quality/profiles", tok, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 1);

        let (status, fetched) = app
            .call(
                "GET",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(fetched["id"], profile_id);

        // 3. Patch profile
        let (status, patched) = app
            .call(
                "PATCH",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                Some(json!({ "upgrade_until_score": 92 })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["upgrade_until_score"], 92);

        // An omitted `upgrade_until_score` keeps it; an explicit null clears
        // it (Elixir's changeset casts nil).
        let (status, kept) = app
            .call(
                "PATCH",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                Some(json!({ "grab_delay_hours": 3 })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(kept["upgrade_until_score"], 92);
        let (status, cleared) = app
            .call(
                "PATCH",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                Some(json!({ "upgrade_until_score": null })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(cleared["upgrade_until_score"].is_null(), "{cleared}");
        let (status, refetched) = app
            .call(
                "GET",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(refetched["upgrade_until_score"].is_null(), "{refetched}");

        // 4. Create & manage custom formats
        let (status, formats) = app
            .call("GET", "/api/v1/quality/custom-formats", tok, None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            formats.as_array().unwrap().len(),
            mydia_quality::BUILTIN_FORMATS.len()
        );

        let (status, cf) = app
            .call(
                "POST",
                "/api/v1/quality/custom-formats",
                tok,
                Some(json!({
                    "name": "Dual Audio",
                    "description": "Matches dual audio tags",
                    "patterns": ["\\bDUAL\\b"]
                })),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{cf}");
        let cf_id = cf["id"].as_str().unwrap().to_owned();
        let cf_slug = cf["slug"].as_str().unwrap().to_owned();
        assert_eq!(cf_slug, "dual-audio");

        // Override built-in by slug
        let (status, overridden) = app
            .call(
                "PATCH",
                "/api/v1/quality/custom-formats/lang-vff",
                tok,
                Some(json!({ "patterns": ["\\bVFF\\b", "\\bVFI\\b"] })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{overridden}");
        assert_eq!(overridden["overridden"], true);

        // 5. Assign scores to profile
        let (status, with_scores) = app
            .call(
                "PUT",
                &format!("/api/v1/quality/profiles/{profile_id}/scores"),
                tok,
                Some(json!({
                    "scores": [
                        { "format_slug": cf_slug, "score": 120, "reject": false },
                        { "format_slug": "lang-vostfr", "score": 0, "reject": true }
                    ]
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{with_scores}");
        assert_eq!(
            with_scores["custom_format_scores"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        // 6. Score release against profile
        let (status, scored) = app
            .call(
                "POST",
                "/api/v1/quality/score",
                tok,
                Some(json!({
                    "release_name": "Movie.2026.DUAL.1080p.BluRay.x265-GRP",
                    "profile_id": profile_id,
                    "media_type": "movie"
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{scored}");
        assert_eq!(scored["custom_formats"]["score"], 120);
        assert_eq!(scored["rejected"], false);
        assert_eq!(scored["quality_score"]["score"], 79.0);

        // Rejected by VOSTFR format
        let (status, rejected) = app
            .call(
                "POST",
                "/api/v1/quality/score",
                tok,
                Some(json!({
                    "release_name": "Movie.2026.VOSTFR.1080p.BluRay.x265-GRP",
                    "profile_id": profile_id
                })),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rejected["custom_formats"]["reject"], true);
        assert_eq!(rejected["rejected"], true);

        // 7. Reset built-in & delete operator format & delete profile
        let (status, _) = app
            .call(
                "DELETE",
                "/api/v1/quality/custom-formats/lang-vff",
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        // Un-overridden built-in cannot be deleted -> 422
        let (status, _) = app
            .call(
                "DELETE",
                "/api/v1/quality/custom-formats/lang-vff",
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

        let (status, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/quality/custom-formats/{cf_id}"),
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, _) = app
            .call(
                "DELETE",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, _) = app
            .call(
                "GET",
                &format!("/api/v1/quality/profiles/{profile_id}"),
                tok,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn presets_and_url_import_create_profiles() {
    const YAML: &str = "schema_version: 1\nname: Shared\nupgrade_until_quality: 720p\n\
                        min_upgrade_margin: lots\nversion: 3\nquality_standards:\n  \
                        preferred_resolutions: [720p]\n  preferred_sources: [BDRip, WEB-DL]\n";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let files = Router::new()
        .route("/shared.yaml", axum::routing::get(|| async { YAML }))
        .route(
            "/old.json",
            axum::routing::get(|| async { r#"{"name": "Old"}"# }),
        );
    tokio::spawn(async move { axum::serve(listener, files).await.unwrap() });

    for backend in backends() {
        let app = TestApp::new(backend).await;
        let tok = Some("admin-token");

        let (status, presets) = app.call("GET", "/api/v1/quality/presets", tok, None).await;
        assert_eq!(status, StatusCode::OK);
        let presets = presets.as_array().unwrap();
        assert_eq!(presets.len(), 23);
        // Every preset is a profile the server accepts, and only once.
        for preset in presets {
            let path = format!(
                "/api/v1/quality/presets/{}/import",
                preset["id"].as_str().unwrap()
            );
            let (status, created) = app.call("POST", &path, tok, None).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["name"], preset["profile_data"]["name"]);
            let (status, _) = app.call("POST", &path, tok, None).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
        let (status, _) = app
            .call("POST", "/api/v1/quality/presets/none/import", tok, None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let import = |file: &str| Some(json!({"url": format!("{base}/{file}")}));
        let path = "/api/v1/quality/profiles/import";
        let (status, shared) = app.call("POST", path, tok, import("shared.yaml")).await;
        assert_eq!(status, StatusCode::CREATED, "{shared}");
        assert_eq!(shared["upgrade_until_score"], 60);
        assert_eq!(shared["min_upgrade_margin"], 5);
        assert_eq!(shared["version"], 3);
        assert_eq!(shared["source_url"], format!("{base}/shared.yaml"));
        assert_eq!(
            shared["quality_standards"]["preferred_sources"],
            json!(["BluRay", "WEB-DL"])
        );
        assert!(!shared["last_synced_at"].is_null());

        for (file, status, message) in [
            (
                "shared.yaml",
                StatusCode::CONFLICT,
                "'Shared' already exists",
            ),
            (
                "old.json",
                StatusCode::UNPROCESSABLE_ENTITY,
                "missing schema_version",
            ),
            ("gone", StatusCode::UNPROCESSABLE_ENTITY, "HTTP 404"),
        ] {
            let (got, body) = app.call("POST", path, tok, import(file)).await;
            assert_eq!(got, status, "{body}");
            let text = body["error"]["message"].as_str().unwrap();
            assert!(text.contains(message), "{text}");
        }
    }
}
