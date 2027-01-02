//! Shared setup for the downloads integration tests.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::TestDb;
use mydia_db::types::UtcSeconds;
use mydia_db::{Backend, migrate};
use mydia_downloads::{Downloads, DownloadsFeature};
use mydia_events::EventBus;
use mydia_http::Feature as _;
use mydia_jobs::{Job, JobState, Jobs};
use sea_orm::sea_query::{Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait as _, DatabaseBackend, Statement};
use serde_json::Value;

pub const NOW_SECS: i64 = 1_800_000_000;

pub struct Ctx {
    pub service: Downloads,
    pub jobs: Jobs,
    pub db: TestDb,
    pub clock: Arc<FixedClock>,
    pub config: ConfigHandle,
    pub events: EventBus,
    pub _dir: Option<tempfile::TempDir>,
}

pub async fn ctx_with_env(backend: Backend, env: &[(&str, &str)]) -> Ctx {
    ctx_with_yaml_env(backend, None, env).await
}

pub async fn ctx_with_yaml_env(backend: Backend, yaml: Option<&str>, env: &[(&str, &str)]) -> Ctx {
    let test_db = TestDb::migrated(backend).await;
    let env_map: HashMap<String, String> = env
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let config_file = dir.path().join("config.yml");
    if let Some(yaml) = yaml {
        std::fs::write(&config_file, yaml).unwrap();
    }
    let opts = LoadOptions {
        config_file: if yaml.is_some() {
            config_file
        } else {
            PathBuf::from("/nonexistent/mydia-config.yml")
        },
        env: env_map,
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(NOW_SECS, 0).unwrap(),
    ));
    let events = EventBus::new(64);
    let jobs = Jobs::new(test_db.db().clone(), clock.clone());
    let service = Downloads::new(
        test_db.db().clone(),
        config.clone(),
        clock.clone(),
        events.clone(),
    )
    .with_jobs(jobs.clone());
    Ctx {
        service,
        jobs,
        db: test_db,
        clock,
        config,
        events,
        _dir: yaml.map(|_| dir),
    }
}

pub async fn ctx(backend: Backend) -> Ctx {
    ctx_with_env(backend, &[]).await
}

/// As if this database had come to 1.0 at `at`.
pub async fn upgraded_at(ctx: &Ctx, at: DateTime<Utc>) {
    let db = ctx.db.db();
    let (_, applied) = migrate(db, DownloadsFeature.migrations()).await.unwrap();
    let update = Query::update()
        .table("mydia_migrations")
        .value("applied_at", UtcSeconds::new(at))
        .and_where(Expr::col("name").is_in(applied))
        .to_owned();
    assert_eq!(db.conn().execute(&update).await.unwrap().rows_affected(), 1);
}

/// `(worker, queue, state, args)` rows from `oban_jobs` ordered by id.
pub async fn job_rows(db: &TestDb) -> Vec<(String, String, String, Value)> {
    let backend = match db.db().backend() {
        Backend::Sqlite => DatabaseBackend::Sqlite,
        Backend::Postgres => DatabaseBackend::Postgres,
    };
    let rows = db
        .db()
        .conn()
        .query_all_raw(Statement::from_string(
            backend,
            "SELECT worker, queue, CAST(state AS TEXT), CAST(args AS TEXT) FROM oban_jobs ORDER BY id"
                .to_owned(),
        ))
        .await
        .unwrap();
    rows.into_iter()
        .map(|row| {
            let worker: String = row.try_get_by_index(0).unwrap();
            let queue: String = row.try_get_by_index(1).unwrap();
            let state: String = row.try_get_by_index(2).unwrap_or_default();
            let args_text: String = row.try_get_by_index(3).unwrap_or_else(|_| "{}".to_owned());
            let args = serde_json::from_str(&args_text).unwrap_or(Value::Null);
            (worker, queue, state, args)
        })
        .collect()
}

/// A synthetic Oban job row for calling `Worker::perform` directly in tests.
pub fn make_job(worker: &str, args: Value, attempt: i32, max_attempts: i32) -> Job {
    let now = DateTime::<Utc>::from_timestamp(NOW_SECS, 0).unwrap();
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: Value::Object(serde_json::Map::default()),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt,
        max_attempts,
        priority: 0,
        inserted_at: now,
        scheduled_at: now,
        attempted_at: Some(now),
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

/// Serve an axum router on an ephemeral loopback port; returns its base URL.
pub async fn spawn_router(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://127.0.0.1:{}", addr.port())
}

/// Everything logged while `f` runs, on this thread.
pub async fn capture_logs<F: Future>(f: F) -> (F::Output, String) {
    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Buffer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let output = f.await;
    drop(guard);
    let text = String::from_utf8_lossy(&buffer.0.lock().unwrap()).into_owned();
    (output, text)
}

/// Answers a `d.multicall2` request as rTorrent does: one row per torrent of
/// the view, one column per command. A command's argument (`d.hash=<id>`)
/// filters nothing. `torrents` maps command names (`d.hash`) to values.
pub fn rtorrent_multicall(request: &str, torrents: &[&[(&str, &str)]]) -> String {
    let strings: Vec<&str> = request
        .split("<string>")
        .skip(1)
        .filter_map(|rest| rest.split("</string>").next())
        .collect();
    // The first two parameters are the empty target and the view.
    let commands = strings.get(2..).unwrap_or_default();
    let column = |torrent: &[(&str, &str)], command: &str| {
        let name = command.split('=').next().unwrap_or_default();
        let value = torrent.iter().find(|(key, _)| *key == name);
        let value = value.map_or("0", |(_, value)| *value);
        if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
            format!("<value><i8>{value}</i8></value>")
        } else {
            format!("<value><string>{value}</string></value>")
        }
    };
    let rows: String = torrents
        .iter()
        .map(|torrent| {
            let columns: String = commands.iter().map(|c| column(torrent, c)).collect();
            ["<value><array><data>", &columns, "</data></array></value>"].concat()
        })
        .collect();
    format!("<array><data>{rows}</data></array>")
}
