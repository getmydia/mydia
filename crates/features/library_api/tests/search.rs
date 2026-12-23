//! The cookie-authenticated REST automatic-search routes on
//! `/api/v1/library/*`: media detail item/season/episode searches, the
//! listing batch search, and the calendar missing list's single and
//! search-all actions. Each one queues the same `MovieSearch`/`TVShowSearch`
//! jobs the Elixir `LiveView` events queue and honours `EditorUser` (guest/readonly 403,
//! anonymous 401, cookie writes need CSRF).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::Role;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, ProvideCtx, api_router};
use mydia_jobs::{HistoryFilter, Job, Jobs};
use mydia_library::LibraryFeature;
use mydia_library::hooks::{ActiveDownloads, DownloadActivity};
use mydia_library_api::LibraryApiFeature;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
/// 2027-01-15T08:00:00Z.
const NOW: i64 = 1_800_000_000;
const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Clone, Default)]
struct FakeDownloads {
    items: Arc<Mutex<HashSet<Uuid>>>,
    episodes: Arc<Mutex<HashSet<Uuid>>>,
}

impl FakeDownloads {
    fn occupy_item(&self, id: Uuid) {
        self.items.lock().unwrap().insert(id);
    }

    fn occupy_episode(&self, id: Uuid) {
        self.episodes.lock().unwrap().insert(id);
    }
}

#[async_trait]
impl DownloadActivity for FakeDownloads {
    async fn active(&self, _ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads::default())
    }

    async fn in_flight_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        let occupied = self.episodes.lock().unwrap();
        Ok(ids
            .iter()
            .filter(|id| occupied.contains(id))
            .copied()
            .collect())
    }

    async fn in_flight_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        let occupied = self.items.lock().unwrap();
        Ok(ids
            .iter()
            .filter(|id| occupied.contains(id))
            .copied()
            .collect())
    }

    async fn occupying_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        let occupied = self.episodes.lock().unwrap();
        Ok(ids
            .iter()
            .filter(|id| occupied.contains(id))
            .copied()
            .collect())
    }

    async fn occupying_items(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        let occupied = self.items.lock().unwrap();
        Ok(ids
            .iter()
            .filter(|id| occupied.contains(id))
            .copied()
            .collect())
    }
}

struct App {
    router: Router,
    state: AppState,
    downloads: FakeDownloads,
    _db: TestDb,
}

impl App {
    async fn new(backend: mydia_db::Backend) -> App {
        Self::with_env(backend, &[]).await
    }

    async fn with_env(backend: mydia_db::Backend, extra: &[(&str, &str)]) -> App {
        let test_db = TestDb::migrated(backend).await;
        let mut env = HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
            ("TZ".to_owned(), "Etc/UTC".to_owned()),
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
            DateTime::<Utc>::from_timestamp(NOW, 0).unwrap(),
        ));
        let features: Vec<Arc<dyn mydia_http::Feature>> = vec![
            Arc::new(AccountsFeature),
            Arc::new(LibraryFeature),
            Arc::new(LibraryApiFeature),
        ];
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config,
        };
        let mut services = ServicesBuilder::default();
        for feature in &features {
            feature.provide(&ctx, &mut services).unwrap();
        }
        let downloads = FakeDownloads::default();
        services
            .insert::<dyn DownloadActivity>(Arc::new(downloads.clone()))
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
            downloads,
            _db: test_db,
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        cookie: Option<&str>,
        csrf: bool,
    ) -> (StatusCode, Value) {
        let mut req = HttpRequest::builder().method(method).uri(path);
        if csrf {
            req = req.header("x-mydia-csrf", "1");
        }
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        let body = if let Some(body) = body {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(body.to_string())
        } else {
            Body::empty()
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
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json)
    }

    async fn post(
        &self,
        path: &str,
        body: Option<Value>,
        cookie: Option<&str>,
    ) -> (StatusCode, Value) {
        self.send("POST", path, body, cookie, true).await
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
        let res = self
            .router
            .clone()
            .oneshot(
                HttpRequest::builder()
                    .method("POST")
                    .uri("/api/v1/accounts/session")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"username": username, "password": "password1"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        res.headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("mydia_session="))
            .and_then(|value| value.split(';').next())
            .map(str::to_owned)
            .expect("session cookie")
    }

    async fn jobs(&self) -> Vec<Job> {
        Jobs::new(self.state.db.clone(), self.state.clock.clone())
            .history(&HistoryFilter {
                limit: 500,
                ..HistoryFilter::default()
            })
            .await
            .unwrap()
    }
}

async fn insert_item(
    app: &App,
    kind: &str,
    title: &str,
    monitored: bool,
    category: &str,
    metadata: Option<&str>,
) -> Uuid {
    let id = Uuid::new_v4();
    let monitored = if monitored { "TRUE" } else { "FALSE" };
    let metadata = metadata.map_or_else(|| "NULL".to_owned(), |m| format!("'{m}'"));
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, monitored, category, content_rating_age, \
             metadata, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {monitored}, '{category}', 12, {metadata}, \
             '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn insert_episode(
    app: &App,
    show: Uuid,
    season: i32,
    number: i32,
    air_date: Option<&str>,
    monitored: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    let air_date = air_date.map_or_else(|| "NULL".to_owned(), |d| format!("'{d}'"));
    let monitored = if monitored { "TRUE" } else { "FALSE" };
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
             air_date, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {number}, 'Episode {number}', {air_date}, \
             {monitored}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn insert_movie_file(app: &App, movie: Uuid, trashed: bool) {
    let file = Uuid::new_v4();
    let trashed_at = if trashed {
        format!("'{TS}'")
    } else {
        "NULL".to_owned()
    };
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, relative_path, trashed_at, inserted_at, \
             updated_at) VALUES ('{file}', '{movie}', 'movies/{file}.mkv', {trashed_at}, '{TS}', \
             '{TS}')"
        )],
    )
    .await;
}

async fn insert_episode_file(app: &App, episode: Uuid, trashed: bool) {
    let file = Uuid::new_v4();
    let trashed_at = if trashed {
        format!("'{TS}'")
    } else {
        "NULL".to_owned()
    };
    execute_all(
        &app.state.db,
        &[&format!(
            "INSERT INTO media_files (id, episode_id, relative_path, trashed_at, inserted_at, \
             updated_at) VALUES ('{file}', '{episode}', 'tv/{file}.mkv', {trashed_at}, '{TS}', \
             '{TS}')"
        )],
    )
    .await;
}

fn search_jobs<'a>(jobs: &'a [Job], worker: &str) -> Vec<&'a Job> {
    jobs.iter().filter(|job| job.worker == worker).collect()
}

#[tokio::test]
async fn rest_item_search_queues_movie_and_show_jobs_and_dedupes() {
    for backend in backends() {
        let app = App::new(backend).await;
        let movie = insert_item(&app, "movie", "Film", true, "movie", None).await;
        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let path = format!("/api/v1/library/items/{movie}/search");
        let (status, body) = app.post(&path, None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], false);
        let job_id = body["job_id"].as_i64().expect("job_id");
        let jobs = app.jobs().await;
        let movie_jobs = search_jobs(&jobs, "Mydia.Jobs.MovieSearch");
        assert_eq!(movie_jobs.len(), 1, "{backend:?}");
        assert_eq!(movie_jobs[0].id, job_id);
        assert_eq!(
            movie_jobs[0].args,
            json!({
                "mode": "specific",
                "media_item_id": movie.to_string(),
                "bypass_delay": true,
                "ignore_availability": true,
            }),
            "{backend:?}"
        );

        // A repeat within the 60 s uniqueness window returns the existing job.
        let (status, body) = app.post(&path, None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], true);
        assert_eq!(body["job_id"], job_id);
        assert_eq!(
            search_jobs(&app.jobs().await, "Mydia.Jobs.MovieSearch").len(),
            1,
            "{backend:?}"
        );

        let (status, body) = app
            .post(
                &format!("/api/v1/library/items/{show}/search"),
                None,
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], false);
        let jobs = app.jobs().await;
        let show_jobs = search_jobs(&jobs, "Mydia.Jobs.TVShowSearch");
        assert_eq!(show_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            show_jobs[0].args,
            json!({
                "mode": "show",
                "media_item_id": show.to_string(),
                "bypass_delay": true,
            }),
            "{backend:?}"
        );

        // Missing or malformed ids are 404, as elsewhere under /api/v1/library.
        for path in [
            format!("/api/v1/library/items/{}/search", Uuid::new_v4()),
            "/api/v1/library/items/not-a-uuid/search".to_owned(),
        ] {
            let (status, body) = app.post(&path, None, Some(&cookie)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{backend:?} {body}");
        }
    }
}

#[tokio::test]
async fn rest_season_and_episode_search_validate_and_queue() {
    for backend in backends() {
        let app = App::new(backend).await;
        let movie = insert_item(&app, "movie", "Film", true, "movie", None).await;
        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        let ep = insert_episode(&app, show, 1, 1, Some("2027-01-10"), true).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let season_path =
            |season: &str| format!("/api/v1/library/items/{show}/seasons/{season}/search");
        let (status, body) = app.post(&season_path("2"), None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], false);
        let jobs = app.jobs().await;
        let season_jobs = search_jobs(&jobs, "Mydia.Jobs.TVShowSearch");
        assert_eq!(season_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            season_jobs[0].args,
            json!({
                "mode": "season",
                "media_item_id": show.to_string(),
                "season_number": 2,
                "bypass_delay": true,
            }),
            "{backend:?}"
        );

        // Specials (season 0) are allowed and repeat calls dedupe.
        let (status, body) = app.post(&season_path("0"), None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], false);
        let (status, body) = app.post(&season_path("0"), None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], true);
        assert_eq!(
            search_jobs(&app.jobs().await, "Mydia.Jobs.TVShowSearch")
                .iter()
                .filter(|job| job.args["mode"] == "season" && job.args["season_number"] == 0)
                .count(),
            1,
            "{backend:?}"
        );

        let (status, body) = app.post(&season_path("-1"), None, Some(&cookie)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{backend:?} {body}"
        );
        assert_eq!(body["error"]["message"], "Must be 0 or greater");

        let movie_season = format!("/api/v1/library/items/{movie}/seasons/1/search");
        let (status, body) = app.post(&movie_season, None, Some(&cookie)).await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{backend:?} {body}"
        );
        assert_eq!(
            body["error"]["message"],
            "Only TV shows have seasons and episodes"
        );

        let missing_show = format!("/api/v1/library/items/{}/seasons/1/search", Uuid::new_v4());
        let (status, _) = app.post(&missing_show, None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{backend:?}");

        let episode_path = format!("/api/v1/library/episodes/{ep}/search");
        let (status, body) = app.post(&episode_path, None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], false);
        let jobs = app.jobs().await;
        assert!(jobs.iter().any(|job| {
            job.worker == "Mydia.Jobs.TVShowSearch"
                && job.args
                    == json!({
                        "mode": "specific",
                        "episode_id": ep.to_string(),
                        "bypass_delay": true,
                    })
        }));
        let (status, body) = app.post(&episode_path, None, Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], true);
        assert_eq!(
            app.jobs()
                .await
                .iter()
                .filter(|job| job.worker == "Mydia.Jobs.TVShowSearch"
                    && job.args.get("episode_id") == Some(&json!(ep.to_string())))
                .count(),
            1,
            "{backend:?}"
        );

        for path in [
            format!("/api/v1/library/episodes/{}/search", Uuid::new_v4()),
            "/api/v1/library/episodes/bogus/search".to_owned(),
        ] {
            let (status, body) = app.post(&path, None, Some(&cookie)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{backend:?} {body}");
            assert_eq!(body["error"]["message"], "Episode not found");
        }
    }
}

#[tokio::test]
async fn rest_search_routes_auth_gating() {
    for backend in backends() {
        let app = App::new(backend).await;
        let movie = insert_item(&app, "movie", "Film", true, "movie", None).await;
        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        let ep = insert_episode(&app, show, 1, 1, Some("2027-01-14"), true).await;
        let missing_body = json!({"type": "episode", "id": ep.to_string()});
        let routes: Vec<(String, Option<Value>)> = vec![
            (format!("/api/v1/library/items/{movie}/search"), None),
            (
                format!("/api/v1/library/items/{show}/seasons/1/search"),
                None,
            ),
            (format!("/api/v1/library/episodes/{ep}/search"), None),
            (
                "/api/v1/library/items/batch/search".to_owned(),
                Some(json!({"ids": [movie]})),
            ),
            (
                "/api/v1/library/calendar/missing/search".to_owned(),
                Some(missing_body),
            ),
            (
                "/api/v1/library/calendar/missing/search-all".to_owned(),
                None,
            ),
        ];
        app.create_user("editor", Role::User).await;
        app.create_user("admin", Role::Admin).await;
        app.create_user("guest", Role::Guest).await;
        app.create_user("readonly", Role::Readonly).await;
        let editor = app.login("editor").await;
        let admin = app.login("admin").await;
        let guest = app.login("guest").await;
        let readonly = app.login("readonly").await;

        for (path, body) in &routes {
            let (status, response) = app.post(path, body.clone(), None).await;
            assert_eq!(
                status,
                StatusCode::UNAUTHORIZED,
                "anonymous {path}: {response}"
            );

            let (status, response) = app.post(path, body.clone(), Some(&guest)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "guest {path}: {response}");
            assert_eq!(response["error"], "Forbidden");

            let (status, response) = app.post(path, body.clone(), Some(&readonly)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "readonly {path}: {response}");
            assert_eq!(response["error"], "Forbidden");

            let (status, response) = app
                .send("POST", path, body.clone(), Some(&editor), false)
                .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "no csrf {path}: {response}");
            assert_eq!(response["message"], "Missing CSRF header");

            let (status, response) = app.post(path, body.clone(), Some(&editor)).await;
            assert_eq!(status, StatusCode::OK, "editor {path}: {response}");
            let (status, response) = app.post(path, body.clone(), Some(&admin)).await;
            assert_eq!(status, StatusCode::OK, "admin {path}: {response}");
        }
    }
}

#[tokio::test]
async fn rest_batch_search_partitions_and_ignores_availability() {
    for backend in backends() {
        let app = App::new(backend).await;
        // A movie with no release date metadata and no files still qualifies;
        // availability is not part of the partition, and the job bypasses it.
        let avail_movie = insert_item(&app, "movie", "Future Film", true, "movie", None).await;
        let file_movie = insert_item(&app, "movie", "Has File", true, "movie", None).await;
        insert_movie_file(&app, file_movie, false).await;
        let trashed_movie = insert_item(&app, "movie", "Trashed", true, "movie", None).await;
        insert_movie_file(&app, trashed_movie, true).await;
        let unmonitored_movie =
            insert_item(&app, "movie", "Unmonitored Film", false, "movie", None).await;
        let occupied_movie = insert_item(&app, "movie", "Occupied Film", true, "movie", None).await;
        app.downloads.occupy_item(occupied_movie);

        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        insert_episode(&app, show, 1, 1, Some("2027-01-10"), true).await;
        let future_show = insert_item(&app, "tv_show", "Future Show", true, "tv_show", None).await;
        insert_episode(&app, future_show, 1, 1, Some("2027-01-20"), true).await;
        let unmonitored_show =
            insert_item(&app, "tv_show", "Unmonitored Show", false, "tv_show", None).await;
        insert_episode(&app, unmonitored_show, 1, 1, Some("2027-01-10"), true).await;
        let special_show =
            insert_item(&app, "tv_show", "Special Show", true, "tv_show", None).await;
        insert_episode(&app, special_show, 0, 1, Some("2027-01-10"), true).await;
        let file_show = insert_item(&app, "tv_show", "Has File Show", true, "tv_show", None).await;
        let filed_ep = insert_episode(&app, file_show, 1, 1, Some("2027-01-10"), true).await;
        insert_episode_file(&app, filed_ep, false).await;
        let occupied_show =
            insert_item(&app, "tv_show", "Occupied Show", true, "tv_show", None).await;
        let occupied_ep = insert_episode(&app, occupied_show, 1, 1, Some("2027-01-10"), true).await;
        app.downloads.occupy_episode(occupied_ep);
        let hidden_show =
            insert_item(&app, "tv_show", "Hidden Show", true, "anime_series", None).await;
        insert_episode(&app, hidden_show, 1, 1, Some("2027-01-10"), true).await;

        let ids = vec![
            avail_movie,
            file_movie,
            trashed_movie,
            unmonitored_movie,
            occupied_movie,
            show,
            future_show,
            unmonitored_show,
            special_show,
            file_show,
            occupied_show,
            hidden_show,
            Uuid::new_v4(),
        ];
        let body = json!({"ids": ids});

        // A restricted editor does not see the anime category, so hidden_show
        // is in neither the candidates nor the skipped count.
        let restricted_id = app.create_user("restricted", Role::User).await;
        app.accounts()
            .set_restrictions(
                restricted_id,
                vec!["movie".to_owned(), "tv_show".to_owned()],
                None,
            )
            .await
            .unwrap();
        let restricted = app.login("restricted").await;
        let (status, response) = app
            .post(
                "/api/v1/library/items/batch/search",
                Some(body.clone()),
                Some(&restricted),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {response}");
        assert_eq!(response["queued"], 4, "{backend:?} {response}");
        assert_eq!(response["skipped"], 7, "{backend:?} {response}");
        assert_eq!(response["already_queued"], 0, "{backend:?} {response}");
        let items = response["items"].as_array().unwrap();
        assert_eq!(items.len(), 4, "{backend:?} {response}");
        for (item, (id, kind)) in items.iter().zip([
            (avail_movie, "movie"),
            (trashed_movie, "movie"),
            (unmonitored_movie, "movie"),
            (show, "tv_show"),
        ]) {
            assert_eq!(item["id"], id.to_string(), "{backend:?} {item}");
            assert_eq!(item["type"], kind, "{backend:?} {item}");
            assert_eq!(item["conflict"], false, "{backend:?} {item}");
            assert!(item["job_id"].is_i64(), "{backend:?} {item}");
        }

        // An admin sees the hidden show too, which is the one new job.
        app.create_user("admin", Role::Admin).await;
        let admin = app.login("admin").await;
        let (status, response) = app
            .post(
                "/api/v1/library/items/batch/search",
                Some(body.clone()),
                Some(&admin),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {response}");
        assert_eq!(response["queued"], 1);
        assert_eq!(response["skipped"], 7);
        assert_eq!(response["already_queued"], 4);
        let items = response["items"].as_array().unwrap();
        assert_eq!(items.len(), 5, "{backend:?}");
        assert!(
            items
                .iter()
                .any(|item| item["id"] == hidden_show.to_string()
                    && item["type"] == "tv_show"
                    && item["conflict"] == false)
        );

        // A repeat queues nothing new and reports every candidate as already
        // queued; the Elixir flash distinguishes `queued` from `skipped`.
        let (status, response) = app
            .post(
                "/api/v1/library/items/batch/search",
                Some(body),
                Some(&admin),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {response}");
        assert_eq!(response["queued"], 0);
        assert_eq!(response["skipped"], 7);
        assert_eq!(response["already_queued"], 5);
        assert!(
            response["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["conflict"] == true)
        );

        let jobs = app.jobs().await;
        let movie_jobs = search_jobs(&jobs, "Mydia.Jobs.MovieSearch");
        assert_eq!(movie_jobs.len(), 3, "{backend:?}");
        for movie in [avail_movie, trashed_movie, unmonitored_movie] {
            assert!(movie_jobs.iter().any(|job| {
                job.args
                    == json!({
                        "mode": "specific",
                        "media_item_id": movie.to_string(),
                        "bypass_delay": true,
                        "ignore_availability": true,
                    })
            }));
        }
        let show_jobs = search_jobs(&jobs, "Mydia.Jobs.TVShowSearch");
        assert_eq!(show_jobs.len(), 2, "{backend:?}");
        for shown in [show, hidden_show] {
            assert!(show_jobs.iter().any(|job| {
                job.args
                    == json!({
                        "mode": "show",
                        "media_item_id": shown.to_string(),
                        "bypass_delay": true,
                    })
            }));
        }

        // An empty selection is a successful no-op.
        let (status, response) = app
            .post(
                "/api/v1/library/items/batch/search",
                Some(json!({"ids": []})),
                Some(&admin),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            response,
            json!({"queued": 0, "skipped": 0, "already_queued": 0, "items": []})
        );
    }
}

#[tokio::test]
async fn rest_calendar_missing_single_search_and_validation() {
    for backend in backends() {
        let app = App::new(backend).await;
        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        let ep = insert_episode(&app, show, 1, 1, Some("2027-01-14"), true).await;
        let movie = insert_item(
            &app,
            "movie",
            "Released Film",
            true,
            "movie",
            Some(r#"{"release_date":"2027-01-10","digital_release_date":"2027-01-10"}"#),
        )
        .await;
        // Not in the missing window (today is 2027-01-15 UTC).
        let today_ep = insert_episode(&app, show, 1, 2, Some("2027-01-15"), true).await;
        // Not available under `released`: theatrical + 90 days is in April.
        let unreleased = insert_item(
            &app,
            "movie",
            "Theatrical Film",
            true,
            "movie",
            Some(r#"{"release_date":"2027-01-10"}"#),
        )
        .await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let missing_path = "/api/v1/library/calendar/missing/search";
        let (status, body) = app
            .post(
                missing_path,
                Some(json!({"type": "episode", "id": ep.to_string()})),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["queued"], true);
        assert_eq!(body["conflict"], false);
        let jobs = app.jobs().await;
        let episode_jobs: Vec<&Job> = jobs
            .iter()
            .filter(|job| {
                job.worker == "Mydia.Jobs.TVShowSearch"
                    && job.args.get("episode_id") == Some(&json!(ep.to_string()))
            })
            .collect();
        assert_eq!(episode_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            episode_jobs[0].args,
            json!({
                "mode": "specific",
                "episode_id": ep.to_string(),
                "bypass_delay": true,
            })
        );

        // Repeating the single search dedupes.
        let (status, body) = app
            .post(
                missing_path,
                Some(json!({"type": "episode", "id": ep.to_string()})),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], true);

        let (status, body) = app
            .post(
                missing_path,
                Some(json!({"type": "movie", "id": movie.to_string()})),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], false);
        let jobs = app.jobs().await;
        let movie_jobs = search_jobs(&jobs, "Mydia.Jobs.MovieSearch");
        assert_eq!(movie_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            movie_jobs[0].args,
            json!({
                "mode": "specific",
                "media_item_id": movie.to_string(),
                "bypass_delay": true,
                "ignore_availability": true,
            })
        );

        // The unreleased movie is not in the missing list either.
        for body in [
            json!({"type": "episode", "id": Uuid::new_v4().to_string()}),
            json!({"type": "movie", "id": Uuid::new_v4().to_string()}),
            json!({"type": "episode", "id": today_ep.to_string()}),
            json!({"type": "movie", "id": ep.to_string()}),
            json!({"type": "movie", "id": unreleased.to_string()}),
        ] {
            let (status, response) = app.post(missing_path, Some(body), Some(&cookie)).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{backend:?} {response}");
            assert_eq!(
                response["error"]["message"],
                "That item is no longer missing"
            );
        }

        for (body, message) in [
            (
                json!({"type": "season", "id": ep.to_string()}),
                "type must be episode or movie",
            ),
            (
                json!({"type": "episode", "id": "nope"}),
                "id must be a valid UUID",
            ),
        ] {
            let (status, response) = app.post(missing_path, Some(body), Some(&cookie)).await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{backend:?} {response}"
            );
            assert_eq!(response["error"]["message"], message);
        }
    }
}

#[tokio::test]
async fn rest_calendar_missing_all_search_dedupes_and_respects_time_zone() {
    for backend in backends() {
        let app = App::new(backend).await;
        let show = insert_item(&app, "tv_show", "Series", true, "tv_show", None).await;
        let ep = insert_episode(&app, show, 1, 1, Some("2027-01-14"), true).await;
        let movie = insert_item(
            &app,
            "movie",
            "Released Film",
            true,
            "movie",
            Some(r#"{"release_date":"2027-01-10","digital_release_date":"2027-01-10"}"#),
        )
        .await;

        // A viewer in Honolulu sees 2027-01-14 as today (08:00 UTC is 22:00
        // the previous day), so the episode is not missing yet and the missing
        // list holds only the movie.
        let honolulu_id = app.create_user("honolulu", Role::User).await;
        let mut prefs = serde_json::Map::new();
        prefs.insert(
            "time_zone".to_owned(),
            Value::String("Pacific/Honolulu".to_owned()),
        );
        app.accounts()
            .update_preferences(honolulu_id, prefs)
            .await
            .unwrap();
        let honolulu = app.login("honolulu").await;
        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search-all",
                None,
                Some(&honolulu),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(
            body,
            json!({"queued": 1, "already_queued": 0, "total": 1}),
            "{backend:?}"
        );
        let jobs = app.jobs().await;
        assert_eq!(search_jobs(&jobs, "Mydia.Jobs.MovieSearch").len(), 1);
        assert_eq!(search_jobs(&jobs, "Mydia.Jobs.TVShowSearch").len(), 0);

        // The episode is no longer missing for that viewer.
        let (status, response) = app
            .post(
                "/api/v1/library/calendar/missing/search",
                Some(json!({"type": "episode", "id": ep.to_string()})),
                Some(&honolulu),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{backend:?} {response}");
        assert_eq!(
            response["error"]["message"],
            "That item is no longer missing"
        );

        // A UTC viewer sees both entries; the movie is already queued.
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;
        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search-all",
                None,
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(
            body,
            json!({"queued": 1, "already_queued": 1, "total": 2}),
            "{backend:?}"
        );
        let jobs = app.jobs().await;
        assert_eq!(search_jobs(&jobs, "Mydia.Jobs.MovieSearch").len(), 1);
        let episode_jobs = search_jobs(&jobs, "Mydia.Jobs.TVShowSearch");
        assert_eq!(episode_jobs.len(), 1);
        assert_eq!(
            episode_jobs[0].args,
            json!({
                "mode": "specific",
                "episode_id": ep.to_string(),
                "bypass_delay": true,
            })
        );

        // A repeat changes nothing.
        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search-all",
                None,
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(
            body,
            json!({"queued": 0, "already_queued": 2, "total": 2}),
            "{backend:?}"
        );
        assert_eq!(app.jobs().await.len(), 2, "{backend:?}");
        let _ = movie;
    }
}

#[tokio::test]
async fn rest_calendar_missing_all_with_nothing_missing() {
    for backend in backends() {
        let app = App::new(backend).await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;
        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search-all",
                None,
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body, json!({"queued": 0, "already_queued": 0, "total": 0}));
        assert!(app.jobs().await.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn rest_calendar_missing_search_reads_minimum_availability() {
    for backend in backends() {
        let app = App::with_env(backend, &[("MINIMUM_AVAILABILITY", "announced")]).await;
        // Under the default `released` level this theatrical release has no
        // digital/physical date and its theatrical + 90 days is in April, so
        // it is not missing; `announced` never waits, so the same movie is in
        // the missing list and the routes queue it.
        let movie = insert_item(
            &app,
            "movie",
            "Announced Film",
            true,
            "movie",
            Some(r#"{"release_date":"2027-01-10"}"#),
        )
        .await;
        app.create_user("editor", Role::User).await;
        let cookie = app.login("editor").await;

        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search-all",
                None,
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(
            body,
            json!({"queued": 1, "already_queued": 0, "total": 1}),
            "{backend:?}"
        );
        let jobs = app.jobs().await;
        let movie_jobs = search_jobs(&jobs, "Mydia.Jobs.MovieSearch");
        assert_eq!(movie_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            movie_jobs[0].args,
            json!({
                "mode": "specific",
                "media_item_id": movie.to_string(),
                "bypass_delay": true,
                "ignore_availability": true,
            })
        );

        let (status, body) = app
            .post(
                "/api/v1/library/calendar/missing/search",
                Some(json!({"type": "movie", "id": movie.to_string()})),
                Some(&cookie),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?} {body}");
        assert_eq!(body["conflict"], true);
    }
}
