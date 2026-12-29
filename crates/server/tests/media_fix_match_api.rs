//! `/api/v1/media/{id}/fix-match*` through the router: auth, validation,
//! statuses and response bodies, over a stub `MetadataLookup`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: one end-to-end route walkthrough; a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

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
    ProviderSearchResult,
};
use mydia_library::scan::OutstandingCandidate;
use sea_orm::ConnectionTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const TS: &str = "2026-08-18T21:01:36Z";

type SearchCall = (String, String, String, Option<i32>);

#[derive(Clone, Default)]
struct FakeLookup {
    search_calls: Arc<Mutex<Vec<SearchCall>>>,
}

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

    async fn search(
        &self,
        provider_type: &str,
        media_type: &str,
        query: &str,
        year: Option<i32>,
        _restrictions: &mydia_core::auth::Restrictions,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        self.record(
            provider_type.to_owned(),
            media_type.to_owned(),
            query.to_owned(),
            year,
        );
        if query == "fail" {
            return Err(MetadataFetchError::Unavailable("relay down".into()));
        }
        Ok(vec![ProviderSearchResult {
            provider_id: "603".into(),
            provider: provider_type.to_owned(),
            media_type: media_type.to_owned(),
            title: Some(format!("{query} ({})", year.unwrap_or(0))),
            year,
            poster_path: Some("/p.jpg".into()),
        }])
    }
}

impl FakeLookup {
    fn record(&self, provider: String, media_type: String, query: String, year: Option<i32>) {
        if let Ok(mut calls) = self.search_calls.lock() {
            calls.push((provider, media_type, query, year));
        }
    }

    fn calls(&self) -> Vec<SearchCall> {
        self.search_calls
            .lock()
            .map(|c| c.clone())
            .unwrap_or_default()
    }
}

struct App {
    router: Router,
    state: AppState,
    lookup: FakeLookup,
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
        let lookup = FakeLookup::default();
        services
            .insert(Arc::new(lookup.clone()) as Arc<dyn MetadataLookup>)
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
            lookup,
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

    async fn session(&self, username: &str, role: Role) -> String {
        let accounts = Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        );
        accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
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

async fn movie(db: &mydia_db::Db, title: &str, tmdb_id: i32) -> Uuid {
    let id = Uuid::new_v4();
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, category, content_rating_age, \
             tmdb_id, metadata, inserted_at, updated_at) \
             VALUES ('{id}', 'movie', '{title}', 1999, TRUE, 'movie', 0, {tmdb_id}, \
             '{{}}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn fix_match_routes_auth_validation_and_responses() {
    for backend in backends() {
        let app = App::new(backend).await;
        let db = app.state.db.clone();
        let item = movie(&db, "Wrong Movie", 1).await;
        let state_path = format!("/api/v1/media/{item}/fix-match");
        let search_path = format!("/api/v1/media/{item}/fix-match/search");
        let adopt_path = format!("/api/v1/media/{item}/fix-match/adopt");

        // Unauthenticated is 401.
        let (status, _) = app.call("GET", &state_path, None, "").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{backend:?}");

        let readonly = app.session("viewer", Role::Readonly).await;
        let (status, body) = app.call("GET", &state_path, None, &readonly).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(
            body["error"],
            "You do not have permission to modify media items"
        );

        let admin = app.session("admin1", Role::Admin).await;
        let (status, body) = app.call("GET", &state_path, None, &admin).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["provider"], "tmdb");
        assert_eq!(body["current_provider_id"], "1");

        let (status, body) = app
            .call(
                "GET",
                &format!("/api/v1/media/{}/fix-match", Uuid::new_v4()),
                None,
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"], "Media item not found");

        // Search parses the year and the movie stays on TMDB.
        let (status, body) = app
            .call(
                "POST",
                &search_path,
                Some(json!({"query": "The Matrix", "year": "1999", "provider": "tvdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["provider"], "tmdb");
        assert_eq!(body["results"][0]["provider_id"], "603");
        assert_eq!(body["results"][0]["title"], "The Matrix (1999)");
        assert_eq!(body["results"][0]["year"], 1999);
        assert_eq!(
            app.lookup.calls(),
            vec![(
                "tmdb".to_string(),
                "movie".to_string(),
                "The Matrix".to_string(),
                Some(1999)
            )]
        );
        // An out-of-range year is ignored like `parse_year/1`.
        let (status, _) = app
            .call(
                "POST",
                &search_path,
                Some(json!({"query": "The Matrix", "year": "1700"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(app.lookup.calls().last().unwrap().3, None);

        // Failures and invalid input.
        let (status, body) = app
            .call("POST", &search_path, Some(json!({"query": "fail"})), &admin)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["error"], "Search failed: relay down");
        let (status, body) = app
            .call(
                "POST",
                &adopt_path,
                Some(json!({"provider_id": "abc"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "provider_id must be numeric");
        let (status, body) = app.call("POST", &adopt_path, Some(json!({})), &admin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "provider_id is required");

        // Adopt writes the match and answers its message.
        let (status, body) = app
            .call(
                "POST",
                &adopt_path,
                Some(json!({
                    "provider_id": "603",
                    "provider": "tmdb",
                    "candidate_provider": "tmdb"
                })),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["id"], item.to_string());
        assert_eq!(body["title"], "The Matrix");
        assert_eq!(body["message"], "Match changed to The Matrix");
        let row = db
            .conn()
            .query_one_raw(sea_orm::Statement::from_string(
                db.conn().get_database_backend(),
                format!("SELECT title, tmdb_id FROM media_items WHERE id = '{item}'"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get_by_index::<String>(0).unwrap(), "The Matrix");
        assert_eq!(row.try_get_by_index::<i32>(1).unwrap(), 603);

        // Adopting an id another movie holds is a 409 with Elixir's text.
        let other = movie(&db, "Another Wrong Movie", 1).await;
        let (status, body) = app
            .call(
                "POST",
                &format!("/api/v1/media/{other}/fix-match/adopt"),
                Some(json!({"provider_id": "603", "provider": "tmdb"})),
                &admin,
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["error"],
            "The Matrix is already in your library. Use \"Not this movie\" on the files to move them there."
        );
    }
}
