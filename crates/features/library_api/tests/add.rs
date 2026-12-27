//! The add flow: the Library GraphQL `addMovie`/`addTvShow` inputs flow
//! omitted fields through `Media.AddDefaults.resolve/3`, and the REST
//! cookie-authenticated add routes on `/api/v1/library/add/*` behave the
//! same way through `EditorUser`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{Request, Variables};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request as HttpRequest, Response as HttpResponse, StatusCode, header};
use chrono::{TimeZone as _, Utc};
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx, api_router};
use mydia_jobs::{HistoryFilter, Jobs};
use mydia_library::LibraryFeature;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library_api::LibraryApiFeature;
use mydia_library_api::schema::{self, LibCtx, execute, to_json};
use sea_orm::ConnectionTrait as _;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const PATH_ID: &str = "11111111-1111-4111-8111-111111111111";
/// A `series` library: not a place for a movie.
const SERIES_PATH_ID: &str = "22222222-2222-4222-8222-222222222222";
/// A `movies` library: not a place for a TV show.
const MOVIES_PATH_ID: &str = "33333333-3333-4333-8333-333333333333";

struct FakePaths {
    path: LibraryPathData,
    /// Libraries `get` answers for besides `path`, which `list` and
    /// `default_path` never offer.
    others: Vec<LibraryPathData>,
}

#[async_trait]
impl LibraryPathDirectory for FakePaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(std::iter::once(&self.path)
            .chain(&self.others)
            .cloned()
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(std::iter::once(&self.path)
            .chain(&self.others)
            .find(|path| path.id == id)
            .cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                std::iter::once(&self.path)
                    .chain(&self.others)
                    .find(|path| path.id == id.to_string())
                    .map(|path| (*id, path.path.clone()))
            })
            .collect())
    }

    async fn default_path(&self, kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(matches!(kind, "movies" | "series").then(|| self.path.clone()))
    }
}

fn fake_path(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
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

struct App {
    router: Router,
    state: AppState,
    _db: TestDb,
}

impl App {
    async fn with_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                 VALUES ('{PATH_ID}', '/library', 'mixed', true, \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            ), &format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                 VALUES ('{SERIES_PATH_ID}', '/library/series', 'series', true, \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            ), &format!(
                "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
                 VALUES ('{MOVIES_PATH_ID}', '/library/movies', 'movies', true, \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            )],
        )
        .await;
        let mut env = HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ]);
        for (key, value) in extra {
            env.insert((*key).to_owned(), (*value).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2027, 1, 15, 8, 0, 0).unwrap(),
        ));
        let features: Vec<Arc<dyn mydia_http::Feature>> = vec![
            Arc::new(AccountsFeature),
            Arc::new(LibraryFeature),
            Arc::new(LibraryApiFeature),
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
            .insert::<dyn LibraryPathDirectory>(Arc::new(FakePaths {
                path: fake_path(Uuid::parse_str(PATH_ID).unwrap(), "/library", "mixed"),
                others: vec![
                    fake_path(
                        Uuid::parse_str(SERIES_PATH_ID).unwrap(),
                        "/library/series",
                        "series",
                    ),
                    fake_path(
                        Uuid::parse_str(MOVIES_PATH_ID).unwrap(),
                        "/library/movies",
                        "movies",
                    ),
                ],
            }))
            .unwrap();
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        assert!(state.services.get::<dyn Authenticator>().is_some());
        let router = api_router(state.clone(), &features);
        App {
            router,
            state,
            _db: test_db,
        }
    }

    async fn send(&self, req: HttpRequest<Body>) -> (StatusCode, Value, Option<String>) {
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cookie = res
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("mydia_session="))
            .and_then(|value| value.split(';').next())
            .map(str::to_owned);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, body, cookie)
    }

    async fn json(
        &self,
        path: &str,
        body: Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = HttpRequest::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-mydia-csrf", "1");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::from(body.to_string())).unwrap())
            .await
    }

    fn accounts(&self) -> Accounts {
        Accounts::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.events.clone(),
        )
    }

    async fn create_user(&self, username: &str, role: Role) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    async fn login(&self, username: &str) -> String {
        let (status, body, cookie) = self
            .json(
                "/api/v1/accounts/session",
                json!({"username": username, "password": "password1"}),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        cookie.expect("session cookie")
    }

    async fn jobs(&self) -> Vec<mydia_jobs::Job> {
        Jobs::new(self.state.db.clone(), self.state.clock.clone())
            .history(&HistoryFilter {
                limit: 200,
                ..HistoryFilter::default()
            })
            .await
            .unwrap()
    }
}

/// An in-process fake metadata relay; returns its URL.
async fn mock_relay(
    respond: impl Fn(&str, &str) -> (u16, Value) + Send + Sync + 'static,
) -> String {
    let respond = Arc::new(respond);
    let router = Router::new().fallback(move |req: HttpRequest<Body>| {
        let respond = respond.clone();
        async move {
            let path = req.uri().path().to_owned();
            let query = req.uri().query().unwrap_or("").to_owned();
            let (status, body) = respond(&path, &query);
            HttpResponse::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    format!("http://{addr}")
}

fn tmdb_movie_body(id: i32, title: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "release_date": "2021-03-04",
        "poster_path": "/poster.jpg",
        "overview": "x",
        "credits": {"cast": [], "crew": []},
        "genres": []
    })
}

fn tmdb_tv_body(id: i32, title: &str) -> Value {
    json!({
        "id": id,
        "name": title,
        "original_name": title,
        "first_air_date": "2020-01-01",
        "overview": "x",
        "poster_path": "/show.jpg",
        "genres": [],
        "content_ratings": {"results": []},
        "external_ids": {"imdb_id": "tt123"},
        "credits": {"cast": [], "crew": []},
        "seasons": []
    })
}

fn tvdb_series_body(id: i32, title: &str) -> Value {
    json!({
        "status": "success",
        "data": {
            "id": id,
            "name": title,
            "firstAired": "2011-04-17",
            "seasons": [],
            "remoteIds": []
        }
    })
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

async fn run_gql(state: &AppState, principal: Principal, query: &str, variables: Value) -> Value {
    let resp = execute(
        &schema::schema(),
        Request::new(query).variables(Variables::from_json(variables)),
        LibCtx {
            state: state.clone(),
            principal,
        },
    )
    .await;
    to_json(&resp)
}

#[tokio::test]
async fn graphql_add_inputs_flow_omitted_fields_through_instance_defaults() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/920" => (200, tmdb_movie_body(920, "Default Movie")),
        "/tmdb/movies/921" => (200, tmdb_movie_body(921, "Explicit Movie")),
        "/tvdb/series/930/extended" => (200, tvdb_series_body(930, "Default Show")),
        "/tvdb/series/931/extended" => (200, tvdb_series_body(931, "Explicit Show")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(
            backend,
            &[
                ("METADATA_RELAY_URL", relay.as_str()),
                ("MONITOR_BY_DEFAULT", "false"),
                ("DEFAULT_SEASON_MONITORING", "first"),
                ("AUTO_SEARCH_ON_ADD", "false"),
            ],
        )
        .await;
        let add_movie = "mutation($input: AddMovieInput!) { addMovie(input: $input) { mediaItem { id title tmdbId monitored type } userErrors { field code message } } }";

        // Omitted monitored/searchNow use the instance settings: unmonitored
        // and no automatic search.
        let body = run_gql(
            &app.state,
            env_principal(),
            add_movie,
            json!({"input": {"tmdbId": 920}}),
        )
        .await;
        assert_eq!(body["data"]["addMovie"]["userErrors"], json!([]), "{body}");
        assert_eq!(body["data"]["addMovie"]["mediaItem"]["monitored"], false);
        let default_movie = body["data"]["addMovie"]["mediaItem"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            app.jobs()
                .await
                .iter()
                .all(|job| job.worker != "Mydia.Jobs.MovieSearch")
        );

        // Explicit values win over the instance defaults.
        let body = run_gql(
            &app.state,
            env_principal(),
            add_movie,
            json!({"input": {"tmdbId": 921, "monitored": true, "searchNow": true}}),
        )
        .await;
        assert_eq!(body["data"]["addMovie"]["userErrors"], json!([]), "{body}");
        assert_eq!(body["data"]["addMovie"]["mediaItem"]["monitored"], true);
        let explicit_movie = body["data"]["addMovie"]["mediaItem"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.MovieSearch"
                && job.args["media_item_id"] == json!(explicit_movie)
        }));

        let add_show = "mutation($input: AddTvShowInput!) { addTvShow(input: $input) { mediaItem { id title monitored type } userErrors { field code message } } }";

        // Omitted monitored/seasonMonitoring/searchNow use the instance
        // settings: unmonitored, season monitoring `first` and no search.
        let body = run_gql(
            &app.state,
            env_principal(),
            add_show,
            json!({"input": {"tvdbId": 930}}),
        )
        .await;
        assert_eq!(body["data"]["addTvShow"]["userErrors"], json!([]), "{body}");
        assert_eq!(body["data"]["addTvShow"]["mediaItem"]["monitored"], false);
        let default_show = body["data"]["addTvShow"]["mediaItem"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let jobs = app.jobs().await;
        assert!(jobs.iter().any(|job| {
            job.worker == "Mydia.Jobs.EpisodeFetch"
                && job.args
                    == json!({
                        "media_item_id": default_show,
                        "season_monitoring": "first",
                    })
        }));
        assert!(
            jobs.iter()
                .all(|job| job.worker != "Mydia.Jobs.TVShowSearch")
        );

        // Explicit values win.
        let body = run_gql(
            &app.state,
            env_principal(),
            add_show,
            json!({"input": {"tvdbId": 931, "monitored": true, "seasonMonitoring": "ALL", "searchNow": true}}),
        )
        .await;
        assert_eq!(body["data"]["addTvShow"]["userErrors"], json!([]), "{body}");
        assert_eq!(body["data"]["addTvShow"]["mediaItem"]["monitored"], true);
        let explicit_show = body["data"]["addTvShow"]["mediaItem"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let jobs = app.jobs().await;
        assert!(jobs.iter().any(|job| {
            job.worker == "Mydia.Jobs.EpisodeFetch"
                && job.args
                    == json!({
                        "media_item_id": explicit_show,
                        "season_monitoring": "all",
                        "search_on_add": true,
                    })
        }));
        let _ = default_movie;
    }
}

#[tokio::test]
async fn rest_add_movie_cookie_editor_uses_defaults_and_explicit_values_win() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/900" => (200, tmdb_movie_body(900, "Harbor Lights")),
        "/tmdb/movies/901" => (200, tmdb_movie_body(901, "Explicit Lights")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(
            backend,
            &[
                ("METADATA_RELAY_URL", relay.as_str()),
                ("MONITOR_BY_DEFAULT", "false"),
                ("AUTO_SEARCH_ON_ADD", "false"),
            ],
        )
        .await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        // Omitted fields use the instance defaults: unmonitored, no search,
        // and AddDefaults' default library.
        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 900}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["created"], true);
        assert_eq!(body["user_errors"], json!([]));
        assert_eq!(body["media_item"]["title"], "Harbor Lights");
        assert_eq!(body["media_item"]["type"], "movie");
        assert_eq!(body["media_item"]["monitored"], false);
        let item_id = Uuid::parse_str(body["media_item"]["id"].as_str().unwrap()).unwrap();
        assert_eq!(
            item_library_path(&app, &item_id.to_string())
                .await
                .as_deref(),
            Some(PATH_ID),
            "{backend:?}"
        );
        assert!(
            app.jobs()
                .await
                .iter()
                .all(|job| job.worker != "Mydia.Jobs.MovieSearch")
        );

        // Explicit values win over the instance defaults.
        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 901, "monitored": true, "search_now": true}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["media_item"]["monitored"], true);
        let explicit_id = body["media_item"]["id"].as_str().unwrap().to_owned();
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.MovieSearch"
                && job.args["media_item_id"] == json!(explicit_id)
        }));
    }
}

#[tokio::test]
async fn rest_add_tv_show_cookie_editor_uses_defaults_and_explicit_values_win() {
    let relay = mock_relay(|path, _| match path {
        "/tvdb/series/930/extended" => (200, tvdb_series_body(930, "Quiet Harbor")),
        "/tvdb/series/931/extended" => (200, tvdb_series_body(931, "Loud Harbor")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(
            backend,
            &[
                ("METADATA_RELAY_URL", relay.as_str()),
                ("MONITOR_BY_DEFAULT", "false"),
                ("DEFAULT_SEASON_MONITORING", "first"),
                ("AUTO_SEARCH_ON_ADD", "false"),
            ],
        )
        .await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/tv-show",
                json!({"tvdb_id": 930}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["created"], true);
        assert_eq!(body["user_errors"], json!([]));
        assert_eq!(body["media_item"]["type"], "tv_show");
        assert_eq!(body["media_item"]["monitored"], false);
        let item_id = body["media_item"]["id"].as_str().unwrap().to_owned();
        let jobs = app.jobs().await;
        assert!(jobs.iter().any(|job| {
            job.worker == "Mydia.Jobs.EpisodeFetch"
                && job.args
                    == json!({
                        "media_item_id": item_id,
                        "season_monitoring": "first",
                    })
        }));
        assert!(
            jobs.iter()
                .all(|job| job.worker != "Mydia.Jobs.TVShowSearch")
        );

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/tv-show",
                json!({"tvdb_id": 931, "monitored": true, "season_monitoring": "ALL", "search_now": true}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["media_item"]["monitored"], true);
        let explicit_id = body["media_item"]["id"].as_str().unwrap().to_owned();
        assert!(app.jobs().await.iter().any(|job| {
            job.worker == "Mydia.Jobs.EpisodeFetch"
                && job.args
                    == json!({
                        "media_item_id": explicit_id,
                        "season_monitoring": "all",
                        "search_on_add": true,
                    })
        }));
    }
}

/// A release download follows the search page's add, so the episodes are there
/// when it answers. A fetch that fails is left to the job.
#[tokio::test]
async fn rest_add_tv_show_fetches_the_episodes_before_answering_when_asked() {
    let relay = mock_relay(|path, _| match path {
        "/tvdb/series/932/extended" => {
            let mut body = tvdb_series_body(932, "Quiet Harbor");
            body["data"]["seasons"] = json!([{
                "id": 9321, "number": 1, "type": {"id": 1, "type": "official"},
            }]);
            (200, body)
        }
        "/tvdb/seasons/9321/extended" => (
            200,
            json!({"status": "success", "data": {
                "id": 9321, "number": 1, "episodes": [
                    {"id": 1, "number": 1, "seasonNumber": 1, "name": "Low Tide", "aired": "2011-04-17"},
                    {"id": 2, "number": 2, "seasonNumber": 1, "name": "High Tide", "aired": "2011-04-24"},
                ],
            }}),
        ),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;
        let (status, body, _) = app
            .json(
                "/api/v1/library/add/tv-show",
                json!({"tvdb_id": 932, "search_now": false, "episodes_inline": true}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let row = app
            .state
            .db
            .conn()
            .query_one_raw(sea_orm::Statement::from_string(
                app.state.db.conn().get_database_backend(),
                "SELECT COUNT(*) AS n FROM episodes",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<i64>("", "n").unwrap(), 2);
        assert!(app.jobs().await.is_empty());
    }
}

/// `media_items.library_path_id` of `item_id` as text.
async fn item_library_path(app: &App, item_id: &str) -> Option<String> {
    let backend = match app.state.db.backend() {
        mydia_db::Backend::Sqlite => sea_orm::DatabaseBackend::Sqlite,
        mydia_db::Backend::Postgres => sea_orm::DatabaseBackend::Postgres,
    };
    let sql = match app.state.db.backend() {
        mydia_db::Backend::Sqlite => {
            format!("SELECT library_path_id FROM media_items WHERE id = '{item_id}'")
        }
        mydia_db::Backend::Postgres => {
            format!("SELECT CAST(library_path_id AS TEXT) FROM media_items WHERE id = '{item_id}'")
        }
    };
    app.state
        .db
        .conn()
        .query_one_raw(sea_orm::Statement::from_string(backend, sql))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index::<Option<String>>(0)
        .unwrap()
}

#[tokio::test]
async fn rest_add_drops_an_explicit_library_path_that_is_invalid_for_the_type() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/910" => (200, tmdb_movie_body(910, "Wrong Shelf")),
        "/tmdb/movies/911" => (200, tmdb_movie_body(911, "Ghost Shelf")),
        "/tmdb/movies/912" => (200, tmdb_movie_body(912, "Right Shelf")),
        "/tvdb/series/940/extended" => (200, tvdb_series_body(940, "Wrong Shelf Show")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;
        let add = async |route: &str, body: Value| {
            let (status, body, _) = app.json(route, body, Some(&cookie)).await;
            assert_eq!(status, StatusCode::CREATED, "{backend:?}: {body}");
            body["media_item"]["id"].as_str().unwrap().to_owned()
        };

        // A series library under a movie: dropped, the default layer decides.
        let id = add(
            "/api/v1/library/add/movie",
            json!({"tmdb_id": 910, "library_path_id": SERIES_PATH_ID}),
        )
        .await;
        assert_eq!(
            item_library_path(&app, &id).await.as_deref(),
            Some(PATH_ID),
            "{backend:?}"
        );

        // A library that does not exist: dropped too.
        let id = add(
            "/api/v1/library/add/movie",
            json!({"tmdb_id": 911, "library_path_id": Uuid::new_v4().to_string()}),
        )
        .await;
        assert_eq!(
            item_library_path(&app, &id).await.as_deref(),
            Some(PATH_ID),
            "{backend:?}"
        );

        // A movies library under a TV show: dropped.
        let id = add(
            "/api/v1/library/add/tv-show",
            json!({"tvdb_id": 940, "library_path_id": MOVIES_PATH_ID}),
        )
        .await;
        assert_eq!(
            item_library_path(&app, &id).await.as_deref(),
            Some(PATH_ID),
            "{backend:?}"
        );

        // A usable explicit library still wins over the default.
        let id = add(
            "/api/v1/library/add/movie",
            json!({"tmdb_id": 912, "library_path_id": MOVIES_PATH_ID}),
        )
        .await;
        assert_eq!(
            item_library_path(&app, &id).await.as_deref(),
            Some(MOVIES_PATH_ID),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn rest_add_reports_duplicates_as_conflict_with_the_existing_item() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/900" => (200, tmdb_movie_body(900, "Harbor Lights")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let (status, first, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 900}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        let id = first["media_item"]["id"].as_str().unwrap().to_owned();

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 900}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(body["created"], false);
        assert_eq!(body["media_item"]["id"], id);
        assert_eq!(
            body["user_errors"],
            json!([{
                "field": null,
                "code": "ALREADY_IN_LIBRARY",
                "message": "Harbor Lights is already in the library"
            }])
        );
    }
}

#[tokio::test]
async fn rest_add_auth_gates_guests_readonly_and_anonymous() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/900" => (200, tmdb_movie_body(900, "Harbor Lights")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        app.create_user("guest", Role::Guest).await;
        app.create_user("readonly", Role::Readonly).await;
        let guest = app.login("guest").await;
        let readonly = app.login("readonly").await;

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 900}),
                Some(&guest),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "Forbidden");

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/tv-show",
                json!({"tvdb_id": 1}),
                Some(&readonly),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["error"], "Forbidden");

        let (status, body, _) = app
            .json("/api/v1/library/add/movie", json!({"tmdb_id": 900}), None)
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    }
}

#[tokio::test]
async fn rest_add_reports_metadata_errors_and_invalid_input_elixir_shapes() {
    let relay = mock_relay(|_, _| (503, json!({"error": "down"}))).await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 42}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(body["media_item"], Value::Null);
        assert_eq!(body["created"], false);
        assert_eq!(
            body["user_errors"],
            json!([{
                "field": null,
                "code": "METADATA_UNAVAILABLE",
                "message": "The metadata relay could not provide this title"
            }])
        );

        let (status, body, _) = app
            .json("/api/v1/library/add/tv-show", json!({}), Some(&cookie))
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(body["media_item"], Value::Null);
        assert_eq!(body["created"], false);
        assert_eq!(
            body["user_errors"],
            json!([{
                "field": ["input"],
                "code": "INVALID_INPUT",
                "message": "Give tvdbId or tmdbId"
            }])
        );

        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 42, "quality_profile_id": "nope"}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert_eq!(
            body["user_errors"],
            json!([{
                "field": ["input", "quality_profile_id"],
                "code": "INVALID_INPUT",
                "message": "Not a valid id"
            }])
        );
    }
}

#[tokio::test]
async fn graphql_add_tv_show_without_a_tvdb_cross_reference_resolves_tvdb_by_title_search() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/tv/shows/920" => (200, tmdb_tv_body(920, "No Xref Show")),
        "/tvdb/search" => (
            200,
            json!({
                "status": "success",
                "data": [{"id": 9005, "name": "TVDB Search Show", "first_air_time": "2020-01-01"}]
            }),
        ),
        "/tvdb/series/9005/extended" => (200, tvdb_series_body(9005, "TVDB Search Show")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        let add_show = "mutation($input: AddTvShowInput!) { addTvShow(input: $input) { mediaItem { id title tmdbId tvdbId } userErrors { field code message } } }";
        let body = run_gql(
            &app.state,
            env_principal(),
            add_show,
            json!({"input": {"tmdbId": 920}}),
        )
        .await;
        assert_eq!(body["data"]["addTvShow"]["userErrors"], json!([]), "{body}");
        let item = &body["data"]["addTvShow"]["mediaItem"];
        assert_eq!(item["title"], "TVDB Search Show", "{backend:?}");
        assert_eq!(item["tmdbId"], 920, "{backend:?}");
        assert_eq!(item["tvdbId"], 9005, "{backend:?}");
    }
}

#[tokio::test]
async fn rest_add_movie_without_library_picks_franchise_library() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/930" => {
            let mut movie = tmdb_movie_body(930, "Franchise Film");
            movie["belongs_to_collection"] = json!({"id": 700, "name": "Franchise"});
            (200, movie)
        }
        "/tmdb/collections/700" => (200, json!({"id": 700, "name": "Franchise", "parts": []})),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        let sibling = Uuid::new_v4();
        execute_all(
            &app.state.db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, year, tmdb_id, metadata, monitored, \
                 library_path_id, category_override, metadata_source_pinned, inserted_at, updated_at) \
                 VALUES ('{sibling}', 'movie', 'Franchise Sibling', 2020, 70001, \
                 '{{\"collection_id\":700}}', TRUE, '{MOVIES_PATH_ID}', FALSE, FALSE, \
                 '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            )],
        )
        .await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;
        let (status, body, _) = app
            .json(
                "/api/v1/library/add/movie",
                json!({"tmdb_id": 930}),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {body}");
        let item_id = body["media_item"]["id"].as_str().unwrap();
        assert_eq!(
            item_library_path(&app, item_id).await.as_deref(),
            Some(MOVIES_PATH_ID),
            "{backend:?}"
        );
    }
}

/// `Media.ItemWrites.authorize_write/2`: a restricted editor may not add a
/// title its own library would hide from it, nor learn that it is there.
#[tokio::test]
async fn rest_add_refuses_a_title_outside_the_callers_restrictions() {
    let relay = mock_relay(|path, _| match path {
        "/tmdb/movies/900" => (200, tmdb_movie_body(900, "Harbor Lights")),
        "/tmdb/tv/shows/950" => (200, tmdb_tv_body(950, "Harbor Tales")),
        _ => (404, json!({})),
    })
    .await;
    for backend in backends() {
        let app = App::with_env(backend, &[("METADATA_RELAY_URL", relay.as_str())]).await;
        let kid = app.create_user("kid", Role::User).await;
        app.create_user("editor", Role::User).await;
        // By category, then by age: an unrated title is out of bounds.
        for (categories, max_age) in [(vec!["cartoon_movie".to_owned()], None), (vec![], Some(12))]
        {
            app.accounts()
                .set_restrictions(kid, categories, max_age)
                .await
                .unwrap();
            let cookie = app.login("kid").await;
            let (status, body, _) = app
                .json(
                    "/api/v1/library/add/movie",
                    json!({"tmdb_id": 900}),
                    Some(&cookie),
                )
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}: {body}");
            assert_eq!(
                body["error"]["message"],
                "This title is outside what your account is allowed to access."
            );
        }

        // Nothing was added, so another editor creates it; the kid's answer
        // does not change.
        let editor = app.login("editor").await;
        let add = json!({"tmdb_id": 900});
        let (status, body, _) = app
            .json("/api/v1/library/add/movie", add.clone(), Some(&editor))
            .await;
        assert_eq!(status, StatusCode::CREATED, "{backend:?}: {body}");
        let kid = app.login("kid").await;
        let (status, body, _) = app.json("/api/v1/library/add/movie", add, Some(&kid)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{backend:?}: {body}");
        assert!(!body.to_string().contains("Harbor Lights"));
    }
}
