//! Test harness for the `import_lists` crate: a fake metadata relay on
//! loopback, a migrated test database, and an `AppState` with the feature
//! provided. No test reaches the network.
#![allow(
    dead_code,
    clippy::panic,
    reason = "test harness: each binary uses part and setup failures must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_import_lists::{
    ImportListAddHook, ImportListsFeature, ImportListsService, TmdbImportListAddHook,
};
use mydia_jobs::{Engine, HistoryFilter, Job, JobState, Jobs, Worker};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Default)]
struct Shared {
    routes: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    fail_counts: Arc<Mutex<HashMap<String, (u16, usize)>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

/// A fake metadata relay configured per path.
#[derive(Clone)]
pub struct FakeRelay {
    pub url: String,
    shared: Shared,
}

async fn serve(State(shared): State<Shared>, req: Request<Body>) -> Response {
    let path = req.uri().path().to_owned();
    shared.seen.lock().unwrap().push(path.clone());
    let fail_status = {
        let mut counts = shared.fail_counts.lock().unwrap();
        counts.get_mut(&path).and_then(|(status, remaining)| {
            if *remaining > 0 {
                *remaining -= 1;
                Some(*status)
            } else {
                None
            }
        })
    };
    if let Some(status) = fail_status {
        return (
            StatusCode::from_u16(status).unwrap(),
            axum::Json(json!({"error": "boom"})),
        )
            .into_response();
    }
    let route = shared.routes.lock().unwrap().get(&path).cloned();
    match route {
        Some((status, body)) => {
            let status = StatusCode::from_u16(status).unwrap();
            (status, axum::Json(body)).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            axum::Json(json!({"status_message": "not found"})),
        )
            .into_response(),
    }
}

impl FakeRelay {
    pub async fn start() -> Self {
        let shared = Shared::default();
        let router = Router::new().fallback(serve).with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            url: format!("http://127.0.0.1:{port}"),
            shared,
        }
    }

    pub fn stub(&self, path: &str, body: Value) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (200, body));
    }

    pub fn fail(&self, path: &str, status: u16) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, json!({"error": "boom"})));
    }

    pub fn fail_times(&self, path: &str, status: u16, times: usize) {
        self.shared
            .fail_counts
            .lock()
            .unwrap()
            .insert(path.to_owned(), (status, times));
    }

    pub fn hits(&self, path: &str) -> usize {
        self.shared
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.as_str() == path)
            .count()
    }

    pub fn all_hits(&self) -> Vec<String> {
        self.shared.seen.lock().unwrap().clone()
    }
}

pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 16, 12, 0, 0).unwrap()
}

pub struct Env {
    pub test_db: TestDb,
    pub relay: FakeRelay,
    pub state: AppState,
    pub jobs: Arc<Jobs>,
    pub clock: Arc<FixedClock>,
}

impl Env {
    pub async fn new(backend: Backend) -> Self {
        Self::with_env(backend, &[]).await
    }

    pub async fn with_env(backend: Backend, extra_env: &[(&str, &str)]) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let mut env = HashMap::from([("METADATA_RELAY_URL".to_owned(), relay.url.clone())]);
        for (k, v) in extra_env {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(128);
        let jobs = Arc::new(Jobs::new(test_db.db().clone(), clock.clone()));
        let mut services = ServicesBuilder::default();
        services.insert::<Jobs>(jobs.clone()).unwrap();
        ImportListsFeature
            .provide(
                &ProvideCtx {
                    db: test_db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: test_db.db().clone(),
            events,
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        Self {
            test_db,
            relay,
            state,
            jobs,
            clock,
        }
    }

    pub fn service(&self) -> ImportListsService {
        ImportListsService::from_state(&self.state)
    }

    pub fn hook(&self) -> TmdbImportListAddHook {
        TmdbImportListAddHook::new(
            self.state.db.clone(),
            self.state.clock.clone(),
            self.state.config.clone(),
            self.state.events.clone(),
        )
    }

    pub fn has_hook(&self) -> bool {
        self.state.services.get::<dyn ImportListAddHook>().is_some()
    }

    pub fn workers(&self) -> Vec<Arc<dyn Worker>> {
        ImportListsFeature.workers(&self.state)
    }

    pub fn worker(&self, name: &str) -> Arc<dyn Worker> {
        self.workers()
            .into_iter()
            .find(|w| w.def().name == name)
            .unwrap_or_else(|| panic!("worker {name} not registered"))
    }

    pub fn engine(&self) -> Engine {
        Engine::builder((*self.jobs).clone())
            .workers(self.workers())
            .cron(ImportListsFeature.cron())
            .node("test-node")
            .manual()
            .build()
            .unwrap()
    }

    pub async fn exec(&self, sql: &str) {
        execute_all(&self.state.db, &[sql]).await;
    }

    pub async fn jobs_for(&self, worker: &str) -> Vec<Job> {
        self.jobs
            .history(&HistoryFilter {
                worker: Some(worker.to_owned()),
                ..HistoryFilter::default()
            })
            .await
            .unwrap()
    }

    pub fn job(worker: &str, args: Value) -> Job {
        let t = now();
        Job {
            id: 1,
            state: JobState::Executing,
            queue: "import_lists".to_owned(),
            worker: worker.to_owned(),
            args,
            meta: json!({}),
            tags: vec![],
            errors: vec![],
            attempt: 1,
            max_attempts: 3,
            priority: 0,
            inserted_at: t,
            scheduled_at: t,
            attempted_at: Some(t),
            attempted_by: vec![],
            cancelled_at: None,
            completed_at: None,
            discarded_at: None,
        }
    }
}

/// Inserts a media item row needed by an import-list duplicate check and
/// returns its id.
pub async fn insert_movie(env: &Env, title: &str, year: Option<i32>, tmdb_id: Option<i32>) -> Uuid {
    let id = Uuid::new_v4();
    let year_sql = year.map_or_else(|| "NULL".to_owned(), |y| y.to_string());
    let tmdb_sql = tmdb_id.map_or_else(|| "NULL".to_owned(), |t| t.to_string());
    env.exec(&format!(
        "INSERT INTO media_items (id, type, title, year, tmdb_id, monitored, category_override, metadata_source_pinned, inserted_at, updated_at) \
         VALUES ('{id}', 'movie', '{title}', {year_sql}, {tmdb_sql}, TRUE, FALSE, FALSE, '2026-12-16T12:00:00Z', '2026-12-16T12:00:00Z')"
    ))
    .await;
    id
}

/// A minimal TMDB movie detail response.
pub fn movie_metadata(tmdb_id: i32, title: &str) -> Value {
    json!({
        "id": tmdb_id,
        "imdb_id": "tt0133093",
        "title": title,
        "original_title": title,
        "release_date": "2024-03-15",
        "overview": "An overview",
        "poster_path": "/movie.jpg",
        "backdrop_path": "/backdrop.jpg",
        "runtime": 120,
        "genres": [{"id": 28, "name": "Action"}],
        "origin_country": ["US"],
        "original_language": "en",
        "credits": {"cast": [], "crew": []},
        "external_ids": {"imdb_id": "tt0133093"},
        "release_dates": {
            "results": [
                {"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3, "release_date": "2024-03-15T00:00:00.000Z"}]}
            ]
        }
    })
}

/// A minimal TMDB TV show detail response with a season 0 and season 1.
pub fn show_metadata(tmdb_id: i32, title: &str) -> Value {
    json!({
        "id": tmdb_id,
        "name": title,
        "original_name": title,
        "first_air_date": "2020-01-01",
        "overview": "A show",
        "poster_path": "/show.jpg",
        "original_language": "en",
        "genres": [{"id": 18, "name": "Drama"}],
        "origin_country": ["US"],
        "content_ratings": {"results": [{"iso_3166_1": "US", "rating": "TV-14"}]},
        "external_ids": {"imdb_id": "tt0903747", "tvdb_id": 81189},
        "credits": {"cast": [], "crew": []},
        "seasons": [
            {"season_number": 0, "name": "Specials", "episode_count": 1},
            {"season_number": 1, "name": "Season 1", "episode_count": 2}
        ]
    })
}

pub fn season_metadata(season_number: i32) -> Value {
    if season_number == 0 {
        json!({
            "season_number": 0,
            "name": "Specials",
            "episodes": [
                {"season_number": 0, "episode_number": 1, "name": "Special", "air_date": "2020-01-01"}
            ]
        })
    } else {
        json!({
            "season_number": season_number,
            "name": "Season 1",
            "episodes": [
                {"season_number": 1, "episode_number": 1, "name": "Pilot", "air_date": "2020-01-01", "overview": "First", "still_path": "/e1.jpg"},
                {"season_number": 1, "episode_number": 2, "name": "Second", "air_date": "2020-01-08"}
            ]
        })
    }
}

pub fn trending_movies() -> Value {
    json!({
        "page": 1,
        "total_pages": 1,
        "total_results": 2,
        "results": [
            {"id": 603, "title": "The Matrix", "release_date": "1999-03-30", "poster_path": "/m.jpg"},
            {"id": 27205, "title": "Inception", "release_date": "2010-07-15"}
        ]
    })
}

pub fn trending_tv() -> Value {
    json!({
        "page": 1,
        "total_pages": 1,
        "total_results": 1,
        "results": [
            {"id": 1396, "name": "Breaking Bad", "first_air_date": "2008-01-20", "poster_path": "/b.jpg"}
        ]
    })
}
