//! Shared helpers for the `media_servers` crate tests: a migrated database on
//! every configured backend, a fixed clock, the `MediaServers` service and an
//! in-process HTTP server.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::similar_names,
    dead_code,
    reason = "test helpers: setup failures must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::{Clock, FixedClock};
use mydia_db::Db;
use mydia_db::harness::{TestDb, execute_all};
use mydia_events::EventBus;
use mydia_jobs::{Job, JobState, Jobs};
use mydia_library::Library;
use mydia_media_servers::{MediaServers, ServerConfig};
use mydia_streaming::playback::Playback;
use serde_json::{Value, json};
use uuid::Uuid;

pub const TS: &str = "2026-08-18T21:01:36Z";

pub fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(TS)
        .unwrap()
        .with_timezone(&Utc)
}

pub struct Env {
    test_db: TestDb,
    pub db: Db,
    pub config: ConfigHandle,
    pub clock: Arc<FixedClock>,
    pub events: EventBus,
    pub jobs: Arc<Jobs>,
    pub servers: MediaServers,
}

impl Env {
    pub async fn new(backend: mydia_db::Backend, extra_env: &[(&str, &str)]) -> Env {
        let test_db = TestDb::migrated(backend).await;
        let mut env: HashMap<String, String> = HashMap::from([
            ("DATABASE_URL".to_owned(), test_db.url().to_owned()),
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        ]);
        for (k, v) in extra_env {
            env.insert((*k).to_owned(), (*v).to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(32);
        let jobs = Arc::new(Jobs::new(test_db.db().clone(), clock.clone()));
        let servers = MediaServers::new(
            test_db.db().clone(),
            config.clone(),
            events.clone(),
            clock.clone(),
            jobs.clone(),
        );
        Env {
            db: test_db.db().clone(),
            test_db,
            config,
            clock,
            events,
            jobs,
            servers,
        }
    }

    pub fn backend(&self) -> mydia_db::Backend {
        self.test_db.db().backend()
    }

    pub fn library(&self) -> Library {
        Library::new(self.db.clone(), self.clock.clone(), self.events.clone())
    }

    pub fn playback(&self) -> Playback {
        Playback::new(self.db.clone(), self.events.clone(), self.clock.clone())
    }

    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    pub async fn insert_user(&self, username: &str) -> Uuid {
        let id = Uuid::new_v4();
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO users (id, username, email, role, inserted_at, updated_at) \
                 VALUES ('{id}', '{username}', '{username}@example.com', 'user', '{TS}', '{TS}')"
            )],
        )
        .await;
        id
    }

    pub async fn insert_media_item(
        &self,
        kind: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        imdb_id: Option<&str>,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let num = |v: Option<i32>| v.map_or_else(|| "NULL".to_owned(), |n| n.to_string());
        let text = |v: Option<&str>| v.map_or_else(|| "NULL".to_owned(), |s| format!("'{s}'"));
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, tvdb_id, imdb_id, monitored, \
                 category_override, inserted_at, updated_at) \
                 VALUES ('{id}', '{kind}', 'Title', {}, {}, {}, TRUE, FALSE, '{TS}', '{TS}')",
                num(tmdb_id),
                num(tvdb_id),
                text(imdb_id),
            )],
        )
        .await;
        id
    }

    pub async fn insert_episode(&self, show_id: Uuid, season: i32, episode: i32) -> Uuid {
        let id = Uuid::new_v4();
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                 inserted_at, updated_at) \
                 VALUES ('{id}', '{show_id}', {season}, {episode}, '{TS}', '{TS}')"
            )],
        )
        .await;
        id
    }

    pub async fn insert_media_file(&self, movie_id: Uuid, duration: Option<&str>) -> Uuid {
        let id = Uuid::new_v4();
        let metadata =
            duration.map_or_else(|| "NULL".to_owned(), |d| format!("'{{\"duration\":{d}}}'"));
        execute_all(
            &self.db,
            &[&format!(
                "INSERT INTO media_files (id, media_item_id, relative_path, codec, audio_codec, \
                 metadata, inserted_at, updated_at) \
                 VALUES ('{id}', '{movie_id}', 'movie.mp4', 'H.264', 'AAC', {metadata}, '{TS}', '{TS}')"
            )],
        )
        .await;
        id
    }

    pub async fn config_count(&self, name: &str) -> i64 {
        let conn = self.db.conn();
        let row = sea_orm::ConnectionTrait::query_one_raw(
            conn,
            sea_orm::Statement::from_sql_and_values(
                conn.get_database_backend(),
                "SELECT count(*) FROM media_server_configs WHERE name = $1",
                [name.into()],
            ),
        )
        .await
        .unwrap()
        .unwrap();
        row.try_get_by_index::<i64>(0).unwrap()
    }

    pub async fn job_count(&self, worker: &str) -> i64 {
        let conn = self.db.conn();
        let row = sea_orm::ConnectionTrait::query_one_raw(
            conn,
            sea_orm::Statement::from_sql_and_values(
                conn.get_database_backend(),
                "SELECT count(*) FROM oban_jobs WHERE worker = $1",
                [worker.into()],
            ),
        )
        .await
        .unwrap()
        .unwrap();
        row.try_get_by_index::<i64>(0).unwrap()
    }
}

/// A config for tests that talk to `url`.
pub fn test_config(id: &str, url: &str) -> ServerConfig {
    ServerConfig {
        id: id.to_owned(),
        name: "Jellyfin".to_owned(),
        server_type: "jellyfin".to_owned(),
        enabled: true,
        url: Some(url.to_owned()),
        token: Some("api-key".to_owned()),
        connection_settings: json!({ "sync_watched": true }),
        machine_identifier: None,
        connections: Vec::new(),
        server_access_token: None,
        last_auth_error: None,
        last_auth_error_at: None,
        connections_refreshed_at: None,
        updated_by_id: None,
        inserted_at: None,
        updated_at: None,
        read_only: false,
    }
}

/// Serves `router` on a free loopback port and returns its base URL.
pub async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    format!("http://127.0.0.1:{port}")
}

/// A base URL nothing listens on.
pub async fn closed_url() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    format!("http://127.0.0.1:{port}")
}

/// A job value for calling a worker's `perform` directly.
pub fn job(worker: &str, args: Value) -> Job {
    Job {
        id: 1,
        state: JobState::Available,
        queue: "integrations".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        inserted_at: now(),
        scheduled_at: now(),
        attempted_at: None,
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

pub fn config_input(name: &str, url: Option<&str>, token: Option<&str>) -> Value {
    let mut input = json!({
        "name": name,
        "type": "jellyfin",
        "enabled": true,
    });
    if let Some(url) = url {
        input["url"] = json!(url);
    }
    if let Some(token) = token {
        input["token"] = json!(token);
    }
    input
}
