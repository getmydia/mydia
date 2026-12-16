//! Boot sequence on every backend, against throwaway databases.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::routing::get;
use mydia_config::{LoadOptions, SettingDef, SettingKind};
use mydia_db::harness::{TestDb, backends};
use mydia_db::migrate::{BASELINE_MIGRATION_NAME, baseline_sql};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_server::{BootError, BoundServer, run, run_with};
use sea_orm::{ConnectionTrait, Statement};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const GUARDIAN_SECRET: &str = "e2e-secret-key-that-is-at-least-32-chars";

fn options(db: &TestDb) -> LoadOptions {
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([
            // No p2p node in tests (Elixir's `start_remote_access: false`).
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            ("DATABASE_URL".to_owned(), db.url().to_owned()),
            ("PORT".to_owned(), "0".to_owned()),
            ("HOST".to_owned(), "127.0.0.1".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), GUARDIAN_SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), "k".repeat(64)),
        ]),
    }
}

/// Starts the server; the returned sender stops it.
async fn start(db: &TestDb) -> (BoundServer, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(options(db), async move {
        let _ = rx.await;
    })
    .await
    .unwrap_or_else(|err| panic!("{:?}: boot failed: {err}", db.db().backend()));
    (server, tx)
}

/// The raw HTTP/1.1 response to a browser-like `GET path`, headers and body.
async fn fetch(addr: SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn status(response: &str) -> u16 {
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

async fn status_of(addr: SocketAddr, path: &str) -> u16 {
    status(&fetch(addr, path).await)
}

async fn ledger(db: &TestDb) -> Vec<String> {
    let conn = db.db().conn();
    conn.query_all_raw(Statement::from_string(
        conn.get_database_backend(),
        "SELECT name FROM mydia_migrations",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get_by_index(0).unwrap())
    .collect()
}

#[tokio::test]
async fn boots_on_empty_database_and_installs_baseline() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
        assert_eq!(ledger(&db).await, [BASELINE_MIGRATION_NAME], "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn boots_on_elixir_database_and_adopts_it() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        db.db()
            .conn()
            .execute_unprepared(baseline_sql(backend))
            .await
            .unwrap();
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
        assert_eq!(ledger(&db).await, [BASELINE_MIGRATION_NAME], "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn refuses_to_boot_on_older_elixir_database() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let conn = db.db().conn();
        conn.execute_unprepared(baseline_sql(backend))
            .await
            .unwrap();
        conn.execute_unprepared("DELETE FROM schema_migrations WHERE version = 20261213123300")
            .await
            .unwrap();

        let err = run(options(&db), std::future::ready(()))
            .await
            .expect_err("an older Elixir database must be refused");
        assert!(matches!(err, BootError::Database(_)), "{err:?}");
        let message = err.to_string();
        assert!(message.contains("20261213123300"), "{backend:?}: {message}");
        // The version it was found at: the highest one still present.
        let found: i64 = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                "SELECT max(version) FROM schema_migrations",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index(0)
            .unwrap();
        assert!(
            message.contains(&found.to_string()),
            "{backend:?}: {message}"
        );
    }
}

#[test]
fn openapi_subcommand_prints_valid_json() {
    let output = assert_cmd::Command::cargo_bin("mydia")
        .unwrap()
        .arg("openapi")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let doc: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert!(doc["paths"]["/api/v1/health"].is_object(), "{doc}");
}

/// The service the probe feature provides and then looks up in `start`.
struct ProbeService;

/// A feature recording the order of its boot hooks.
struct Probe {
    log: Arc<Mutex<Vec<String>>>,
}

impl Feature for Probe {
    fn name(&self) -> &'static str {
        "probe"
    }

    fn settings(&self) -> Vec<SettingDef> {
        vec![SettingDef::new(
            "probe.flag",
            "probe",
            "Probe flag",
            SettingKind::Bool,
        )]
    }

    fn provide(&self, _ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        self.log.lock().unwrap().push("provide".to_owned());
        services.insert(Arc::new(ProbeService))
    }

    fn start(&self, state: &AppState) {
        let service = state.services.get::<ProbeService>().is_some();
        let setting = state.settings.get("probe.flag").is_some();
        self.log
            .lock()
            .unwrap()
            .push(format!("start service={service} setting={setting}"));
    }

    fn stop(&self, _state: &AppState) -> mydia_http::BoxedFuture {
        let log = Arc::clone(&self.log);
        Box::pin(async move { log.lock().unwrap().push("stop".to_owned()) })
    }

    fn browser_routes(&self) -> Router<AppState> {
        Router::new().route("/x-test", get(|| async { "browser" }))
    }

    fn legacy_routes(&self) -> Router<AppState> {
        Router::new().route("/api/v1/x-legacy", get(|| async { "legacy" }))
    }
}

#[tokio::test]
async fn boot_runs_provide_then_start_and_mounts_browser_and_legacy_routes() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let log = Arc::new(Mutex::new(Vec::new()));
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(Probe {
            log: Arc::clone(&log),
        })];
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = run_with(options(&db), features, async move {
            let _ = rx.await;
        })
        .await
        .unwrap_or_else(|err| panic!("{backend:?}: boot failed: {err}"));
        assert_eq!(
            *log.lock().unwrap(),
            ["provide", "start service=true setting=true"],
            "{backend:?}"
        );

        let browser = fetch(server.addr, "/x-test").await;
        assert_eq!(status(&browser), 200, "{browser}");
        assert!(browser.ends_with("browser"), "{browser}");
        let legacy = fetch(server.addr, "/api/v1/x-legacy").await;
        assert_eq!(status(&legacy), 200, "{legacy}");
        assert!(legacy.ends_with("legacy"), "{legacy}");

        let spa = fetch(server.addr, "/nope").await;
        assert_eq!(status(&spa), 200, "{spa}");
        assert!(spa.contains("<div id=\"root\">"), "{spa}");
        let api = fetch(server.addr, "/api/v1/nope")
            .await
            .to_ascii_lowercase();
        assert_eq!(status(&api), 404, "{api}");
        assert!(api.contains("content-type: application/json"), "{api}");

        let _ = tx.send(());
        server.handle.await.unwrap().unwrap();
        assert_eq!(
            log.lock().unwrap().last().map(String::as_str),
            Some("stop"),
            "{backend:?}: stop runs once serving ends"
        );
    }
}

#[tokio::test]
async fn boot_refuses_short_guardian_secret() {
    let db = TestDb::empty(mydia_db::Backend::Sqlite).await;
    for secret in [
        None,
        Some("x".repeat(31)),
        Some(format!("  {}  ", "x".repeat(31))),
    ] {
        let mut opts = options(&db);
        match &secret {
            Some(secret) => opts
                .env
                .insert("GUARDIAN_SECRET_KEY".to_owned(), secret.clone()),
            None => opts.env.remove("GUARDIAN_SECRET_KEY"),
        };
        let err = run(opts, std::future::ready(()))
            .await
            .expect_err("a short guardian secret must be refused");
        assert!(matches!(err, BootError::Config(_)), "{err:?}");
        let message = err.to_string();
        assert!(message.contains("server.guardian_secret_key"), "{message}");
        if let Some(secret) = secret {
            assert!(
                !message.contains(secret.trim()),
                "echoes the secret: {message}"
            );
        }
    }
}

const JOB_WORKER: mydia_jobs::WorkerDef = mydia_jobs::WorkerDef::new("Mydia.Jobs.BootProbe");

/// Registers a worker that reports each job it runs, and enqueues one job
/// through the `Jobs` service in `after_start`.
struct JobsProbe(tokio::sync::mpsc::UnboundedSender<i64>);

struct ProbeWorker(tokio::sync::mpsc::UnboundedSender<i64>);

#[mydia_jobs::async_trait]
impl mydia_jobs::Worker for ProbeWorker {
    fn def(&self) -> &mydia_jobs::WorkerDef {
        &JOB_WORKER
    }

    async fn perform(&self, job: &mydia_jobs::Job) -> mydia_jobs::Outcome {
        let _ = self.0.send(job.id);
        mydia_jobs::Outcome::Ok
    }
}

impl Feature for JobsProbe {
    fn name(&self) -> &'static str {
        "jobs_probe"
    }

    fn workers(&self, _state: &AppState) -> Vec<Arc<dyn mydia_jobs::Worker>> {
        vec![Arc::new(ProbeWorker(self.0.clone()))]
    }

    fn cron(&self) -> Vec<mydia_jobs::CronEntry> {
        vec![mydia_jobs::CronEntry::new("* * * * *", JOB_WORKER)]
    }

    fn after_start(&self, state: &AppState) -> mydia_http::BoxedFuture {
        let jobs = state.services.get::<mydia_jobs::Jobs>().unwrap();
        Box::pin(async move {
            jobs.insert(JOB_WORKER.new_job(serde_json::json!({"probe": 1})))
                .await
                .unwrap();
        })
    }
}

#[tokio::test]
async fn boot_starts_the_job_engine_with_feature_workers() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (tx, mut ran) = tokio::sync::mpsc::unbounded_channel();
        let (stop, rx) = tokio::sync::oneshot::channel::<()>();
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(JobsProbe(tx))];
        let server = run_with(options(&db), features, async move {
            let _ = rx.await;
        })
        .await
        .unwrap();
        let id = tokio::time::timeout(std::time::Duration::from_secs(10), ran.recv())
            .await
            .unwrap_or_else(|_| panic!("{backend:?}: the job never ran"))
            .unwrap();
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
        let conn = db.db().conn();
        let row = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                format!("SELECT CAST(state AS TEXT) FROM oban_jobs WHERE id = {id}"),
            ))
            .await
            .unwrap()
            .unwrap();
        let state: String = row.try_get_by_index(0).unwrap();
        assert_eq!(state, "completed", "{backend:?}");
    }
}
