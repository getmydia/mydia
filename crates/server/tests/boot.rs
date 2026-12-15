//! Boot sequence on every backend, against throwaway databases.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;

use mydia_config::LoadOptions;
use mydia_db::harness::{TestDb, backends};
use mydia_db::migrate::{BASELINE_MIGRATION_NAME, baseline_sql};
use mydia_server::{BootError, BoundServer, run};
use sea_orm::{ConnectionTrait, Statement};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn options(db: &TestDb) -> LoadOptions {
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([
            ("DATABASE_URL".to_owned(), db.url().to_owned()),
            ("PORT".to_owned(), "0".to_owned()),
            ("HOST".to_owned(), "127.0.0.1".to_owned()),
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

async fn status_of(addr: SocketAddr, path: &str) -> u16 {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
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
