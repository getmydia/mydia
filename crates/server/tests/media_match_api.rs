//! `POST /api/v1/media/:id/match` through the router: auth, validation,
//! statuses and response bodies. The service itself is tested in
//! `mydia-library`; here a stub `MetadataLookup` is registered in a small
//! app (accounts + library) so the route can succeed without a relay.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx};
use mydia_library::hooks::{
    CandidateMatchOutcome, LibraryPathData, MetadataFetchError, MetadataLookup, ProviderMetadata,
};
use mydia_library::scan::OutstandingCandidate;
use sea_orm::ConnectionTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Clone, Default)]
struct FakeLookup;

#[async_trait]
impl MetadataLookup for FakeLookup {
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        _fetch_episodes: bool,
        _season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        match (provider_type, media_type, provider_id) {
            ("tmdb", "movie", 603) => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 603,
                media_type: "movie".into(),
                title: "The Matrix".into(),
                original_title: Some("The Matrix".into()),
                year: Some(1999),
                tmdb_id: Some(603),
                tvdb_id: None,
                imdb_id: Some("tt0133093".into()),
                metadata_json: Some(
                    json!({
                        "title": "The Matrix",
                        "release_date": "1999-03-30",
                        "overview": "Neo.",
                        "genres": ["Action"],
                        "content_rating": "R"
                    })
                    .to_string(),
                ),
                episodes: Vec::new(),
            }),
            ("tmdb", "movie", 604) => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 604,
                media_type: "movie".into(),
                title: "Live Action Rematch".into(),
                original_title: None,
                year: Some(2015),
                tmdb_id: Some(604),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(
                    json!({
                        "title": "Live Action Rematch",
                        "release_date": "2015-06-01",
                        "genres": ["Action"]
                    })
                    .to_string(),
                ),
                episodes: Vec::new(),
            }),
            _ => Err(MetadataFetchError::NotFound),
        }
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        _candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        Ok(HashMap::new())
    }
}

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            (
                "METADATA_RELAY_URL".to_owned(),
                "http://127.0.0.1:9".to_owned(),
            ),
            ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ]);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let features: Vec<Arc<dyn mydia_http::Feature>> = vec![
            Arc::new(mydia_accounts::AccountsFeature),
            Arc::new(mydia_library::LibraryFeature),
        ];
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock,
            config,
        };
        let mut services = ServicesBuilder::default();
        for feature in &features {
            feature.provide(&ctx, &mut services).unwrap();
        }
        services
            .insert(Arc::new(FakeLookup) as Arc<dyn MetadataLookup>)
            .unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(
                mydia_server::settings_registry(&features).unwrap_or_else(|_| {
                    panic!("settings registry");
                }),
            ),
        };
        let router = mydia_server::app(state.clone(), &features);
        App {
            router,
            state,
            _db: test_db,
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        cookie: &str,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header("x-mydia-csrf", "1")
            .header(header::COOKIE, cookie);
        let body = match body {
            Some(body) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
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
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body)
    }

    async fn session(&self, username: &str, role: Role, categories: Option<&[&str]>) -> String {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        let user = accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        if let Some(categories) = categories {
            accounts
                .set_restrictions(
                    user.id,
                    categories.iter().map(|c| (*c).to_owned()).collect(),
                    None,
                )
                .await
                .unwrap();
        }
        let req = Request::builder()
            .method("POST")
            .uri("/api/v1/accounts/session")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"username": username, "password": "password1"}).to_string(),
            ))
            .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("mydia_session="))
            .and_then(|c| c.split(';').next())
            .map(str::to_owned)
            .expect("session cookie")
    }
}

async fn movie(db: &mydia_db::Db, title: &str, category: &str, age: i32) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, category, content_rating_age, \
             metadata, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', 2020, TRUE, '{category}', {age}, \
             '{{}}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn match_route_auth_validation_and_response() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let item = movie(&db, "Cartoon Original", "cartoon_movie", 0).await;
        let path = format!("/api/v1/media/{item}/match");

        // Unauthenticated is 401.
        let (status, _) = app
            .call("POST", &path, Some(json!({"provider_id": "603"})), "")
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");

        let readonly = app.session("viewer", Role::Readonly, None).await;
        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": "603"})),
                &readonly,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body["error"],
            "You do not have permission to modify media items"
        );

        let admin = app.session("admin1", Role::Admin, None).await;
        let (status, body) = app.call("POST", &path, Some(json!({})), &admin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "provider_id is required");

        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": "", "provider_type": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "provider_id is required");

        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": "603", "provider_type": "imdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body["error"],
            "invalid provider_type, must be 'tmdb' or 'tvdb'"
        );

        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": "not-a-number", "provider_type": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "provider_id must be numeric");

        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": 0, "provider_type": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "provider_id must be numeric");

        let missing = format!("/api/v1/media/{}/match", Uuid::new_v4());
        let (status, body) = app
            .call(
                "POST",
                &missing,
                Some(json!({"provider_id": "603", "provider_type": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "Media item not found");

        // Success returns message + serialized item.
        let (status, body) = app
            .call(
                "POST",
                &path,
                Some(json!({"provider_id": "603", "provider_type": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["message"],
            "Media item successfully matched and updated"
        );
        assert_eq!(body["data"]["title"], "The Matrix");
        assert_eq!(body["data"]["year"], 1999);
        assert_eq!(body["data"]["tmdb_id"], 603);
        assert_eq!(body["data"]["genres"], json!(["Action"]));
        assert_eq!(body["data"]["overview"], "Neo.");
        assert_eq!(
            body["data"]["poster_url"],
            Value::Null,
            "metadata has no poster_path"
        );
        assert_eq!(body["data"]["episodes"], json!([]));

        // A restricted user matching a cartoon original to a live-action title
        // gets the friendly 403 body.
        let cartoon = movie(&db, "Cartoon Original 2", "cartoon_movie", 0).await;
        let restricted = app
            .session("cartoonfan", Role::User, Some(&["cartoon_movie"]))
            .await;
        let (status, body) = app
            .call(
                "POST",
                &format!("/api/v1/media/{cartoon}/match"),
                Some(json!({"provider_id": "604", "provider_type": "tmdb"})),
                &restricted,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body["error"],
            "This title is outside what your account is allowed to access."
        );
        // The original row was not changed.
        let rows = {
            let mut found = None;
            let conn = db.conn();
            let rows = conn
                .query_all_raw(sea_orm::Statement::from_string(
                    conn.get_database_backend(),
                    format!("SELECT title FROM media_items WHERE id = '{cartoon}'"),
                ))
                .await
                .unwrap();
            for row in rows {
                found = Some(row.try_get_by_index::<String>(0).unwrap());
            }
            found
        };
        assert_eq!(rows.as_deref(), Some("Cartoon Original 2"));
    }
}
