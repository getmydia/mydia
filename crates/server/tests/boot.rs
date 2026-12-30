//! Boot sequence on every backend, against throwaway databases.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    deprecated,
    reason = "test helpers: a setup failure must fail the test; ring is the test TLS provider"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Read as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use axum::Router;
use axum::routing::get;
use flate2::read::GzDecoder;
use mydia_config::{LoadOptions, SettingDef, SettingKind};
use mydia_db::harness::{TestDb, backends};
use mydia_db::migrate::{BASELINE_MIGRATION_NAME, baseline_sql};
use mydia_db::{Backend, Db};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use mydia_server::{BootError, BoundServer, run, run_with};
use sea_orm::{ConnectionTrait, Statement};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const GUARDIAN_SECRET: &str = "e2e-secret-key-that-is-at-least-32-chars";

/// A throwaway data directory shared by the tests that boot the whole server
/// (the self-signed certificate lives there; one generation covers them all).
fn data_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        std::mem::forget(dir);
        path
    })
    .clone()
}

fn options(db: &TestDb) -> LoadOptions {
    options_with(db, &[])
}

fn options_with(db: &TestDb, extra: &[(&str, &str)]) -> LoadOptions {
    let mut env = HashMap::from([
        // No p2p node in tests (Elixir's `start_remote_access: false`).
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        (
            "METADATA_RELAY_URL".to_owned(),
            "http://127.0.0.1:9".to_owned(),
        ),
        ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
        ("DATABASE_URL".to_owned(), db.url().to_owned()),
        ("PORT".to_owned(), "0".to_owned()),
        ("LISTEN_ADDRESS".to_owned(), "127.0.0.1".to_owned()),
        ("HTTPS_PORT".to_owned(), "0".to_owned()),
        (
            "MYDIA_DATA_DIR".to_owned(),
            data_dir().display().to_string(),
        ),
        ("JWT_SECRET_KEY".to_owned(), GUARDIAN_SECRET.to_owned()),
        ("SECRET_KEY".to_owned(), "k".repeat(64)),
    ]);
    for (key, value) in extra {
        env.insert((*key).to_owned(), (*value).to_owned());
    }
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env,
    }
}

/// Starts the server; the returned sender stops it.
async fn start(db: &TestDb) -> (BoundServer, tokio::sync::oneshot::Sender<()>) {
    start_with(db, &[]).await
}

pub(crate) async fn start_with(
    db: &TestDb,
    extra: &[(&str, &str)],
) -> (BoundServer, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(options_with(db, extra), async move {
        let _ = rx.await;
    })
    .await
    .unwrap_or_else(|err| panic!("{:?}: boot failed: {err}", db.db().backend()));
    (server, tx)
}

/// The raw HTTP/1.1 response to a browser-like request, headers and body.
async fn request(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let mut request = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\n");
    for (name, value) in headers {
        let _ = write!(request, "{name}: {value}\r\n");
    }
    request.push_str("Connection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

async fn fetch(addr: SocketAddr, path: &str) -> String {
    request(addr, "GET", path, &[("Accept", "text/html")]).await
}

fn header_value(response: &str, name: &str) -> Option<String> {
    let needle = format!("{}:", name.to_ascii_lowercase());
    response.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (format!("{key}:").to_ascii_lowercase() == needle).then(|| value.trim().to_owned())
    })
}

fn status(response: &str) -> u16 {
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

async fn status_of(addr: SocketAddr, path: &str) -> u16 {
    status(&fetch(addr, path).await)
}

/// The baseline and every feature migration, in the order they apply.
fn every_migration() -> Vec<String> {
    let mut names: Vec<String> = mydia_server::features()
        .iter()
        .flat_map(|feature| feature.migrations())
        .map(|migration| migration.name)
        .collect();
    names.push(BASELINE_MIGRATION_NAME.to_owned());
    names.sort();
    names
}

async fn ledger(db: &TestDb) -> Vec<String> {
    let conn = db.db().conn();
    conn.query_all_raw(Statement::from_string(
        conn.get_database_backend(),
        "SELECT name FROM mydia_migrations ORDER BY name",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get_by_index(0).unwrap())
    .collect()
}

/// Environment for a fresh install whose data root does not exist yet.
fn fresh_install_options(data_root: &Path, database_path: Option<&Path>) -> LoadOptions {
    let mut env = HashMap::from([
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        (
            "METADATA_RELAY_URL".to_owned(),
            "http://127.0.0.1:9".to_owned(),
        ),
        ("MYDIA_TOOLS_AUTO_PROVISION".to_owned(), "false".to_owned()),
        ("PORT".to_owned(), "0".to_owned()),
        ("LISTEN_ADDRESS".to_owned(), "127.0.0.1".to_owned()),
        ("HTTPS_PORT".to_owned(), "0".to_owned()),
        ("MYDIA_DATA_DIR".to_owned(), data_root.display().to_string()),
        ("JWT_SECRET_KEY".to_owned(), GUARDIAN_SECRET.to_owned()),
        ("SECRET_KEY".to_owned(), "k".repeat(64)),
    ]);
    if let Some(path) = database_path {
        env.insert("DATABASE_PATH".to_owned(), path.display().to_string());
    }
    LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env,
    }
}

#[tokio::test]
async fn boot_creates_a_missing_data_root_before_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("missing/nested/data-root");
    let db_path = root.join("mydia_dev.db");
    let opts = fresh_install_options(&root, Some(&db_path));
    assert!(!root.exists());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(opts, async move {
        let _ = rx.await;
    })
    .await
    .expect("boot creates the missing data root and opens SQLite");
    assert!(root.is_dir(), "the data root is created before connect");
    assert!(db_path.exists(), "the SQLite file opens under it");
    assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();
}

/// On macOS and Windows the default SQLite file lives under the data root, so
/// a fresh install opens it only when boot creates the root first.
#[cfg(any(target_os = "macos", windows))]
#[tokio::test]
async fn boot_creates_the_default_data_root_before_sqlite_connect() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("missing/Library/Application Support/mydia");
    let opts = fresh_install_options(&root, None);
    assert!(!root.exists());
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(opts, async move {
        let _ = rx.await;
    })
    .await
    .expect("boot creates the default data root and opens SQLite");
    assert!(root.is_dir(), "the default data root is created");
    assert!(root.join("mydia_dev.db").exists());
    assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn boots_on_empty_database_and_installs_baseline() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
        assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn boot_seeds_the_default_quality_profile_setting() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);

        let directory = server
            .services
            .get::<dyn mydia_quality::QualityDirectory>()
            .expect("quality directory");
        let profiles = directory.list_profiles().await.unwrap();
        let any = profiles
            .iter()
            .find(|profile| profile.name == "Any")
            .unwrap_or_else(|| panic!("{backend:?}: the Any profile is seeded"));
        assert!(any.is_default, "{backend:?}");

        let conn = db.db().conn();
        let row = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                "SELECT value, category, description FROM config_settings \
                 WHERE key = 'media.default_quality_profile_id'",
            ))
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("{backend:?}: the default profile row exists"));
        let value: Option<String> = row.try_get_by_index(0).unwrap();
        assert_eq!(
            value.as_deref(),
            Some(any.id.to_string().as_str()),
            "{backend:?}"
        );
        let category: String = row.try_get_by_index(1).unwrap();
        assert_eq!(category, "media", "{backend:?}");
        let description: Option<String> = row.try_get_by_index(2).unwrap();
        assert_eq!(
            description.as_deref(),
            Some("Default quality profile for adding media"),
            "{backend:?}"
        );

        assert_eq!(directory.default_profile_id(), Some(any.id), "{backend:?}");
        let default_profile = directory.get_default_profile().await.unwrap().unwrap();
        assert_eq!(default_profile.id, any.id, "{backend:?}");
        assert_eq!(default_profile.name, "Any");

        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// Inserts a `media.default_quality_profile_id` row directly, as an install
/// that already stored it would have.
async fn insert_default_quality_profile_setting(db: &TestDb, value: &str) {
    let row_id = uuid::Uuid::new_v4();
    db.db()
        .conn()
        .execute_unprepared(&format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{row_id}', 'media.default_quality_profile_id', '{value}', 'media', \
             CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn boot_keeps_an_existing_default_quality_profile_setting() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let chosen = uuid::Uuid::new_v4();
        db.db()
            .conn()
            .execute_unprepared(&format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{chosen}', 'Chosen', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)"
            ))
            .await
            .unwrap();
        insert_default_quality_profile_setting(&db, &chosen.to_string()).await;
        let (server, stop) = start(&db).await;
        let directory = server
            .services
            .get::<dyn mydia_quality::QualityDirectory>()
            .expect("quality directory");
        let default_profile = directory.get_default_profile().await.unwrap().unwrap();
        assert_eq!(default_profile.id, chosen, "{backend:?}");
        assert_eq!(default_profile.name, "Chosen");
        let profiles = directory.list_profiles().await.unwrap();
        assert!(
            profiles
                .iter()
                .filter(|profile| profile.is_default)
                .all(|profile| profile.id == chosen),
            "{backend:?}"
        );
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn boot_does_not_reseed_a_cleared_default_quality_profile_setting() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        insert_default_quality_profile_setting(&db, "").await;
        let (server, stop) = start(&db).await;
        let directory = server
            .services
            .get::<dyn mydia_quality::QualityDirectory>()
            .expect("quality directory");
        assert_eq!(directory.default_profile_id(), None, "{backend:?}");
        assert!(
            directory.get_default_profile().await.unwrap().is_none(),
            "{backend:?}"
        );
        assert!(
            directory
                .list_profiles()
                .await
                .unwrap()
                .iter()
                .all(|profile| !profile.is_default),
            "{backend:?}"
        );
        let conn = db.db().conn();
        let row = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                "SELECT value FROM config_settings \
                 WHERE key = 'media.default_quality_profile_id'",
            ))
            .await
            .unwrap()
            .unwrap();
        let value: Option<String> = row.try_get_by_index(0).unwrap();
        assert_eq!(value.as_deref(), Some(""), "{backend:?}");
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
        assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// Elixir 0.21 dropped a column when it upgraded some databases from 2025.
#[tokio::test]
async fn boots_on_an_elixir_database_without_the_age_column() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        execute(&db, baseline_sql(backend)).await;
        execute(&db, "DROP INDEX media_items_content_rating_age_index").await;
        execute(
            &db,
            "ALTER TABLE media_items DROP COLUMN content_rating_age",
        )
        .await;
        execute(
            &db,
            "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) VALUES \
             ('5eed0000-0000-4000-8000-000000000001', 'movie', 'Harbor Bells', \
             '{\"content_rating\":\"PG-13\"}', '2025-06-01T12:00:00Z', '2025-06-01T12:00:00Z')",
        )
        .await;
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
        assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
        let conn = db.db().conn();
        let row = conn
            .query_one_raw(Statement::from_string(
                conn.get_database_backend(),
                "SELECT content_rating_age FROM media_items",
            ))
            .await
            .unwrap()
            .unwrap();
        let age: Option<i32> = row.try_get_by_index(0).unwrap();
        assert_eq!(age, Some(13), "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// The newest migration of Elixir mydia 0.14.0.
const RELEASE_0_14: i64 = 20_260_902_200_320;

/// The oldest release with a database to upgrade, and the newest that still has
/// the tables of music, books and adult videos.
pub(crate) fn old_releases(backend: Backend) -> [&'static str; 2] {
    match backend {
        Backend::Sqlite => ["0.1.0", "0.13.2"],
        Backend::Postgres => ["0.6.0", "0.13.2"],
    }
}

/// [`elixir_release`] 0.14.0.
pub(crate) async fn elixir_0_14(backend: Backend) -> TestDb {
    elixir_release("0.14.0", backend).await
}

/// The database a release of Elixir mydia left behind, with rows in it. Its
/// media servers, indexers and download clients are off, so that a server
/// booted on it calls none.
pub(crate) async fn elixir_release(release: &str, backend: Backend) -> TestDb {
    let name = match backend {
        Backend::Sqlite => format!("{release}-sqlite"),
        Backend::Postgres => format!("{release}-postgres"),
    };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../kernel/elixir_upgrade/tests/fixtures")
        .join(format!("{name}.start.sql.gz"));
    let mut dump = String::new();
    GzDecoder::new(std::fs::File::open(path).unwrap())
        .read_to_string(&mut dump)
        .unwrap();
    // One script, so one connection. Rows come before the ones they reference
    // on SQLite, and pg_dump clears the search path.
    let script = match backend {
        Backend::Sqlite => format!("PRAGMA foreign_keys=OFF; {dump} PRAGMA foreign_keys=ON;"),
        Backend::Postgres => format!("{dump} RESET ALL;"),
    };
    let db = TestDb::empty(backend).await;
    execute(&db, &script).await;
    for table in [
        "media_server_configs",
        "indexer_configs",
        "download_client_configs",
    ] {
        // The oldest releases lack some.
        if has_table(&db, table).await {
            execute(&db, &format!("UPDATE {table} SET enabled = false")).await;
        }
    }
    db
}

async fn has_table(db: &TestDb, table: &str) -> bool {
    let find = match db.db().backend() {
        Backend::Sqlite => format!("SELECT 1 FROM sqlite_master WHERE name = '{table}'"),
        Backend::Postgres => format!(
            "SELECT 1 FROM pg_tables WHERE schemaname = current_schema() AND tablename = '{table}'"
        ),
    };
    let conn = db.db().conn();
    let find = Statement::from_string(conn.get_database_backend(), find);
    conn.query_one_raw(find).await.unwrap().is_some()
}

/// The files of the one archive of removed tables in a data directory.
pub(crate) fn archived_tables(data_dir: &Path) -> Vec<String> {
    let entries = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    };
    let archives = entries(&data_dir.join("archives"));
    let [archive] = archives.as_slice() else {
        panic!("{archives:?}");
    };
    let name = |path: PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
    entries(archive).into_iter().map(name).collect()
}

pub(crate) async fn execute(db: &TestDb, sql: &str) {
    db.db().conn().execute_unprepared(sql).await.unwrap();
}

/// The Elixir migrations recorded in a database, ascending.
pub(crate) async fn elixir_versions(db: &Db) -> Vec<i64> {
    let conn = db.conn();
    conn.query_all_raw(Statement::from_string(
        conn.get_database_backend(),
        "SELECT version FROM schema_migrations ORDER BY version",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get_by_index(0).unwrap())
    .collect()
}

/// The backups beside a SQLite database.
pub(crate) fn backups(db: &TestDb) -> Vec<PathBuf> {
    let file = Path::new(db.url().strip_prefix("sqlite://").unwrap());
    let files = std::fs::read_dir(file.parent().unwrap()).unwrap();
    files
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.to_string_lossy().contains("_backup_"))
        .collect()
}

/// Boots on `db`, which must be refused before anything happens to it.
async fn refused(db: &TestDb) -> BootError {
    refused_with(db, options(db)).await
}

async fn refused_with(db: &TestDb, opts: LoadOptions) -> BootError {
    let before = elixir_versions(db.db()).await;
    let err = run(opts, std::future::ready(())).await.err().unwrap();
    let backend = db.db().backend();
    assert_eq!(elixir_versions(db.db()).await, before, "{backend:?}");
    let adopted = db.db().conn();
    let adopted = adopted.execute_unprepared("SELECT 1 FROM mydia_migrations");
    assert!(adopted.await.is_err(), "{backend:?}: it was adopted");
    if backend == Backend::Sqlite {
        assert_eq!(backups(db), Vec::<PathBuf>::new());
    }
    err
}

#[tokio::test]
async fn boots_on_an_older_elixir_database() {
    for backend in backends() {
        let db = elixir_0_14(backend).await;
        assert_eq!(elixir_versions(db.db()).await.last(), Some(&RELEASE_0_14));
        let (server, stop) = start(&db).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
        assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();

        // Nothing is left to upgrade.
        let (server, stop) = start(&db).await;
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn backs_up_before_an_elixir_upgrade() {
    let db = elixir_0_14(Backend::Sqlite).await;
    let before = elixir_versions(db.db()).await;
    let (server, stop) = start(&db).await;
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();

    let backups = backups(&db);
    let [backup] = backups.as_slice() else {
        panic!("{backups:?}");
    };
    assert_eq!(elixir_versions(&open_backup(backup).await).await, before);
}

#[tokio::test]
async fn refuses_a_newer_elixir_database_without_a_backup() {
    for backend in backends() {
        let db = elixir_0_14(backend).await;
        execute(
            &db,
            "INSERT INTO schema_migrations (version, inserted_at) \
             VALUES (20990101000000, '2099-01-01T00:00:00')",
        )
        .await;
        let err = refused(&db).await;
        assert!(matches!(err, BootError::ElixirUpgrade(_)), "{err:?}");
        let message = err.to_string();
        assert!(message.contains("20990101000000"), "{backend:?}: {message}");
    }
}

#[tokio::test]
async fn boots_on_the_databases_of_old_releases() {
    for backend in backends() {
        for release in old_releases(backend) {
            let db = elixir_release(release, backend).await;
            let data = tempfile::tempdir().unwrap();
            let env = [("MYDIA_DATA_DIR", data.path().to_str().unwrap())];
            let (server, stop) = start_with(&db, &env).await;
            assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);
            assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
            let _ = stop.send(());
            server.handle.await.unwrap().unwrap();

            if release == "0.13.2" {
                let tables = archived_tables(data.path());
                assert!(tables.contains(&"albums.ndjson".to_owned()), "{tables:?}");
            }
            if backend == Backend::Sqlite {
                assert_eq!(backups(&db).len(), 1);
            }
        }
    }
}

/// The steps before the failed one stay, and the next start goes on from there.
#[tokio::test]
async fn a_failed_elixir_upgrade_stops_the_boot() {
    for backend in backends() {
        let db = elixir_0_14(backend).await;
        execute(&db, "ALTER TABLE release_blacklist RENAME TO elsewhere").await;
        let err = run(options(&db), std::future::ready(()))
            .await
            .expect_err("a failed upgrade must stop the boot");
        let message = err.to_string();
        assert!(
            message.contains("20260922084004 (add_info_hash_to_release_blacklist)"),
            "{backend:?}: {message}"
        );
        let versions = elixir_versions(db.db()).await;
        assert!(versions.contains(&20_260_920_043_401), "{backend:?}");
        assert!(!versions.contains(&20_260_922_084_004), "{backend:?}");

        execute(&db, "ALTER TABLE elsewhere RENAME TO release_blacklist").await;
        let (server, stop) = start(&db).await;
        assert_eq!(ledger(&db).await, every_migration(), "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// Dates the backups the last start took a second after those of start `n - 1`:
/// the test's starts follow each other faster than that.
fn date_new_backups(db: &TestDb, n: usize) {
    for path in backups(db) {
        let name = path.file_name().unwrap().to_str().unwrap();
        let (base, rest) = name.split_once("_backup_").unwrap();
        let (time, rest) = rest.split_at("YYYYMMDD_HHMMSS".len());
        if !time.starts_with("2025") {
            let dated = format!("{base}_backup_20250601_1200{n:02}{rest}");
            std::fs::rename(&path, path.with_file_name(dated)).unwrap();
        }
    }
}

/// The steps before the failing one change the database for good, so only the
/// first start's backup holds the original.
#[tokio::test]
async fn starts_that_keep_failing_keep_the_original_backup() {
    let db = elixir_0_14(Backend::Sqlite).await;
    let original = elixir_versions(db.db()).await;
    execute(&db, "ALTER TABLE release_blacklist RENAME TO elsewhere").await;
    for n in 0..13 {
        run(options(&db), std::future::ready(()))
            .await
            .expect_err("the step fails every time");
        date_new_backups(&db, n);
    }
    let failing = elixir_versions(db.db()).await;
    assert_ne!(failing, original);
    assert_eq!(backed_up_versions(&db).await, [original.clone(), failing]);

    execute(&db, "ALTER TABLE elsewhere RENAME TO release_blacklist").await;
    let (server, stop) = start(&db).await;
    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
    assert_eq!(backed_up_versions(&db).await[0], original);
}

/// The first start adopts the database, and so its backup is the only one of the
/// original too.
#[tokio::test]
async fn a_failing_feature_migration_keeps_the_original_backup() {
    let db = TestDb::empty(Backend::Sqlite).await;
    execute(&db, baseline_sql(Backend::Sqlite)).await;
    // The index the migration that adds the column creates is there already.
    execute(
        &db,
        "DROP INDEX media_items_content_rating_age_index; \
         ALTER TABLE media_items DROP COLUMN content_rating_age; \
         CREATE INDEX media_items_content_rating_age_index ON media_items (title)",
    )
    .await;
    let originals = || {
        let mut paths = backups(&db);
        paths.retain(|path| path.to_string_lossy().contains("_elixir"));
        paths
    };
    for n in 0..13 {
        run(options(&db), std::future::ready(()))
            .await
            .expect_err("the migration fails every time");
        date_new_backups(&db, n);
    }
    assert!(!ledger(&db).await.is_empty(), "it was not adopted");
    let original = originals();
    assert_eq!(original.len(), 1);
    assert_eq!(backups(&db).len(), 11);

    // The start that applies the migration keeps it. The next has nothing to
    // apply, and the oldest of eleven goes.
    execute(&db, "DROP INDEX media_items_content_rating_age_index").await;
    for (kept, count) in [(original, 11), (Vec::new(), 10)] {
        let (server, stop) = start(&db).await;
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
        assert_eq!(originals(), kept);
        assert_eq!(backups(&db).len(), count);
    }
}

/// The Elixir migrations recorded in each backup, the oldest backup first.
async fn backed_up_versions(db: &TestDb) -> Vec<Vec<i64>> {
    let mut paths = backups(db);
    paths.sort();
    let mut versions = Vec::new();
    for path in paths {
        versions.push(elixir_versions(&open_backup(&path).await).await);
    }
    versions
}

async fn open_backup(path: &Path) -> Db {
    mydia_db::connect(&mydia_db::DbConfig {
        url: format!("sqlite://{}", path.display()),
        pool_size: 1,
    })
    .await
    .unwrap()
}

#[test]
fn version_flag_prints_the_build_version() {
    let output = assert_cmd::Command::cargo_bin("mydia")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        format!("mydia {}\n", mydia_http::server_version())
    );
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
        Router::new()
            .route("/x-test", get(|| async { "browser" }))
            // Like an event stream: answers, then never ends.
            .route(
                "/x-endless",
                get(|| async {
                    axum::body::Body::from_stream(tokio_stream::pending::<
                        Result<Vec<u8>, std::io::Error>,
                    >())
                }),
            )
    }

    fn legacy_routes(&self) -> Router<AppState> {
        Router::new().route("/api/v1/x-legacy", get(|| async { "legacy" }))
    }
}

#[tokio::test]
async fn shutdown_does_not_wait_for_endless_responses() {
    let db = TestDb::empty(backends()[0]).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let features: Vec<Arc<dyn Feature>> = vec![Arc::new(Probe {
        log: Arc::clone(&log),
    })];
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run_with(options(&db), features, async move {
        let _ = rx.await;
    })
    .await
    .unwrap();
    let mut stream = TcpStream::connect(server.addr).await.unwrap();
    stream
        .write_all(b"GET /x-endless HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0_u8; 12];
    stream.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");

    let _ = tx.send(());
    let limit = mydia_server::HTTP_SHUTDOWN_GRACE + std::time::Duration::from_secs(5);
    tokio::time::timeout(limit, server.handle)
        .await
        .expect("the server stops while a response is still open")
        .unwrap()
        .unwrap();
    assert_eq!(log.lock().unwrap().last().map(String::as_str), Some("stop"));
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
async fn boot_refuses_short_secrets() {
    let db = TestDb::empty(Backend::Sqlite).await;
    for (variable, deprecated, key) in [
        (
            "JWT_SECRET_KEY",
            "GUARDIAN_SECRET_KEY",
            "server.guardian_secret_key",
        ),
        ("SECRET_KEY", "SECRET_KEY_BASE", "server.secret_key_base"),
    ] {
        let short = "x".repeat(31);
        for (set, secret, named) in [
            (variable, short.clone(), variable),
            (variable, format!("  {short}  "), variable),
            // The message names the variable that holds the short value.
            (deprecated, short.clone(), deprecated),
        ] {
            let mut opts = options(&db);
            opts.env.remove(variable);
            opts.env.insert(set.to_owned(), secret.clone());
            let err = run(opts, std::future::ready(()))
                .await
                .expect_err("a short secret must be refused");
            assert!(matches!(err, BootError::Config(_)), "{err:?}");
            let message = err.to_string();
            assert!(message.contains(key), "{message}");
            assert!(
                message.contains(&format!("environment variable {named})")),
                "{message}"
            );
            assert!(!message.contains(&short), "echoes the secret: {message}");
        }
    }
}

/// An install configured for the Elixir server boots unchanged.
#[tokio::test]
async fn boots_with_only_the_deprecated_variables() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let mut opts = options(&db);
    for (name, deprecated) in [
        ("LISTEN_ADDRESS", "PHX_IP"),
        ("SECRET_KEY", "SECRET_KEY_BASE"),
        ("JWT_SECRET_KEY", "GUARDIAN_SECRET_KEY"),
    ] {
        let value = opts.env.remove(name).unwrap();
        opts.env.insert(deprecated.to_owned(), value);
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(opts, async {
        let _ = rx.await;
    })
    .await
    .unwrap();
    assert!(server.addr.ip().is_loopback(), "{}", server.addr);
    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();
}

/// Each would otherwise be dropped with a warning: the proxy's traffic would
/// go direct, and the plugin catalogs or relays would be missing.
#[tokio::test]
async fn boot_refuses_unusable_declarations() {
    let db = TestDb::empty(Backend::Sqlite).await;
    for (env, expected) in [
        (
            vec![("MYDIA_PROXY_URL", "socks5://u:hunter2@proxy.example:1080")],
            "MYDIA_PROXY_URL",
        ),
        (
            vec![("MYDIA_PROXY_URL", "http://proxy.example:99999")],
            "proxy.url",
        ),
        (
            vec![("PLUGINS_SOURCE_1_URL", "https://plugins.example/index.json")],
            "public_key",
        ),
        (
            vec![("IROH_RELAY_URL", "http://u:hunter2@relay.example")],
            "https URLs",
        ),
    ] {
        let err = run(options_with(&db, &env), std::future::ready(()))
            .await
            .expect_err("an unusable declaration must be refused");
        assert!(matches!(err, BootError::Config(_)), "{err:?}");
        let message = err.to_string();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

/// An unusable standard proxy variable is not Mydia's setting.
#[tokio::test]
async fn boot_ignores_an_unusable_system_proxy() {
    let db = TestDb::empty(Backend::Sqlite).await;
    // Nor does a proxy URL matter that the VPN route leaves unused.
    let unused = [
        ("MYDIA_PROXY_TARGET", "vpn"),
        ("MYDIA_PROXY_URL", "socks5://proxy.example:1080"),
    ];
    for env in [
        &[("HTTPS_PROXY", "socks5://proxy.example:1080")][..],
        &unused[..],
    ] {
        let (server, tx) = start_with(&db, env).await;
        let _ = tx.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// The documented backup copies `mydia.db` alone after a stop, so nothing may
/// be left in the write-ahead log.
#[tokio::test]
async fn a_clean_stop_leaves_the_database_in_one_file() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("mydia.db");
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(
        fresh_install_options(dir.path(), Some(&db_path)),
        async move {
            let _ = rx.await;
        },
    )
    .await
    .unwrap();
    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();

    let wal = dir.path().join("mydia.db-wal");
    assert!(
        std::fs::metadata(&wal).map_or(0, |meta| meta.len()) == 0,
        "the write-ahead log still holds data"
    );
    let copy = dir.path().join("copy.db");
    std::fs::copy(&db_path, &copy).unwrap();
    let copied = open_backup(&copy).await;
    copied
        .conn()
        .execute_unprepared("SELECT count(*) FROM users")
        .await
        .expect("the copied file holds the schema");
}

#[tokio::test]
async fn boot_refuses_invalid_declared_indexer() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let err = run(
        options_with(
            &db,
            &[
                ("INDEXER_1_NAME", "BadIndexer"),
                ("INDEXER_1_TYPE", "prowlarr"),
            ],
        ),
        std::future::ready(()),
    )
    .await
    .expect_err("an invalid declared indexer must be refused");
    assert!(matches!(err, BootError::Config(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.contains("INDEXER_1_BASE_URL"), "{message}");
    assert!(message.contains("can't be blank"), "{message}");
}

#[tokio::test]
async fn boot_refuses_invalid_declared_storage_backend() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let err = run(
        options_with(
            &db,
            &[
                ("STORAGE_BACKEND_1_NAME", "bad name"),
                ("STORAGE_BACKEND_1_BUCKET", "media"),
                ("STORAGE_BACKEND_1_ACCESS_KEY_ID", "AK"),
                ("STORAGE_BACKEND_1_SECRET_ACCESS_KEY", "SK"),
            ],
        ),
        std::future::ready(()),
    )
    .await
    .expect_err("an invalid declared storage backend must be refused");
    assert!(matches!(err, BootError::Config(_)), "{err:?}");
    let message = err.to_string();
    assert!(message.contains("STORAGE_BACKEND_1_NAME"), "{message}");
    assert!(
        message.contains("use letters, digits, dot, dash or underscore"),
        "{message}"
    );
}

/// Every slice feeds the scrape, and the layer times requests by route.
#[tokio::test]
async fn metrics_carry_every_slices_series() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (server, stop) = start_with(&db, &[("MYDIA_METRICS_ENABLED", "true")]).await;
        let id = "00000000-0000-0000-0000-000000000001";
        for path in [
            &format!("/api/v1/stream/file/{id}"),
            "/api/v1/nope",
            "/movies",
        ] {
            fetch(server.addr, path).await;
        }
        // A made-up method is client text, so it must not become a label.
        request(server.addr, "XYZZY", "/api/v1/health", &[]).await;
        let body = fetch(server.addr, "/metrics").await;
        assert_eq!(status(&body), 200, "{body}");
        for sample in [
            "mydia_library_items{type=\"movie\"} 0",
            "mydia_library_episodes{monitored=\"true\",state=\"missing\"} 0",
            "mydia_library_media_files 0",
            "mydia_library_size_bytes 0",
            "mydia_downloads{state=\"active\"} 0",
            "mydia_hls_sessions{mode=\"copy\"} 0",
            "mydia_direct_play_sessions{kind=\"direct\"} 0",
            "mydia_http_request_duration_milliseconds_count\
             {method=\"GET\",route=\"/api/v1/stream/file/:id\",status_class=\"4xx\"} 1",
        ] {
            assert!(body.contains(sample), "{backend:?}: {sample} in {body}");
        }
        for absent in [id, "nope", "/movies", "XYZZY", "__private"] {
            assert!(!body.contains(absent), "{backend:?}: {absent} in {body}");
        }
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn cors_allows_any_origin_and_answers_preflight_before_auth() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start(&db).await;

    let preflight = request(
        server.addr,
        "OPTIONS",
        "/api/v1/health",
        &[
            ("Origin", "https://player.example"),
            ("Access-Control-Request-Method", "GET"),
            (
                "Access-Control-Request-Headers",
                "authorization, content-type",
            ),
        ],
    )
    .await;
    assert_eq!(status(&preflight), 200, "{preflight}");
    assert_eq!(
        header_value(&preflight, "access-control-allow-origin").as_deref(),
        Some("*"),
        "{preflight}"
    );
    let methods = header_value(&preflight, "access-control-allow-methods").unwrap_or_default();
    for method in ["GET", "HEAD", "POST", "PUT", "DELETE", "OPTIONS"] {
        assert!(methods.contains(method), "{methods}: {preflight}");
    }
    let allow_headers =
        header_value(&preflight, "access-control-allow-headers").unwrap_or_default();
    for header in ["content-type", "authorization", "x-request-id"] {
        assert!(
            allow_headers.contains(header),
            "{allow_headers}: {preflight}"
        );
    }
    assert!(
        header_value(&preflight, "access-control-allow-credentials").is_none(),
        "Corsica with origins * does not allow credentials: {preflight}"
    );

    let response = request(
        server.addr,
        "GET",
        "/api/v1/health",
        &[("Origin", "https://player.example")],
    )
    .await;
    assert_eq!(status(&response), 200, "{response}");
    assert_eq!(
        header_value(&response, "access-control-allow-origin").as_deref(),
        Some("*"),
        "{response}"
    );

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn https_listener_serves_the_self_signed_certificate() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start(&db).await;
    let https_addr = server
        .https_addr
        .expect("the HTTPS listener runs while the player is on");
    let dir = data_dir();
    assert!(dir.join("mydia-self-signed.pem").exists());
    assert!(dir.join("mydia-self-signed-key.pem").exists());

    let response = https_get(https_addr, "/api/v1/health", "localhost").await;
    assert_eq!(status(&response), 200, "{response}");
    assert!(response.contains("\"status\":\"ok\""), "{response}");

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

/// A client that connects and never starts its handshake holds up nobody.
#[tokio::test]
async fn a_silent_https_client_does_not_block_the_others() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start(&db).await;
    let https_addr = server.https_addr.unwrap();

    let silent = TcpStream::connect(https_addr).await.unwrap();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        https_get(https_addr, "/api/v1/health", "localhost"),
    )
    .await
    .expect("a second client is served while the first says nothing");
    assert_eq!(status(&response), 200, "{response}");
    drop(silent);

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

/// Silent clients can only hold so many connections: past the limit a new one
/// is closed at once, and HTTPS works again when they leave.
#[tokio::test]
async fn silent_https_clients_are_limited() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start(&db).await;
    let https_addr = server.https_addr.unwrap();

    let mut silent = Vec::new();
    for _ in 0..256 {
        silent.push(TcpStream::connect(https_addr).await.unwrap());
    }
    let mut extra = TcpStream::connect(https_addr).await.unwrap();
    let read = tokio::time::timeout(std::time::Duration::from_secs(5), extra.read(&mut [0; 1]))
        .await
        .expect("the server closes a connection over the limit");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");

    drop(silent);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let response = https_get(https_addr, "/api/v1/health", "localhost").await;
    assert_eq!(status(&response), 200, "{response}");

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

/// Links follow the scheme the client used: the HTTPS listener's are `https`,
/// the HTTP one's stay `http`.
#[tokio::test]
async fn requests_over_https_have_an_https_origin() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let features: Vec<Arc<dyn Feature>> = vec![Arc::new(OriginFeature)];
    let server = run_with(options(&db), features, async {
        let _ = stopped.await;
    })
    .await
    .unwrap();

    let https_addr = server.https_addr.unwrap();
    let response = https_get(https_addr, "/probe/origin", "mydia.lan:4443").await;
    assert!(response.ends_with("https://mydia.lan:4443"), "{response}");
    let response = https_get(https_addr, "/probe/origin", "mydia.lan").await;
    assert!(response.ends_with("https://mydia.lan"), "{response}");
    let response = fetch(server.addr, "/probe/origin").await;
    assert!(response.ends_with("http://localhost"), "{response}");

    let _ = stop.send(());
    server.handle.await.unwrap().unwrap();
}

/// Answers with the origin links would use.
struct OriginFeature;

impl Feature for OriginFeature {
    fn name(&self) -> &'static str {
        "origin-probe"
    }

    fn browser_routes(&self) -> Router<AppState> {
        Router::new().route(
            "/probe/origin",
            get(
                |uri: axum::http::Uri, headers: axum::http::HeaderMap| async move {
                    mydia_http::request_origin(&uri, &headers).unwrap_or_default()
                },
            ),
        )
    }
}

/// `GET path` over TLS, accepting the self-signed certificate.
async fn https_get(addr: SocketAddr, path: &str, host: &str) -> String {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerifier))
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
    let stream = TcpStream::connect(addr).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let mut tls = connector.connect(name, stream).await.unwrap();
    let head = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    tls.write_all(head.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

#[derive(Debug)]
pub(crate) struct NoVerifier;

impl rustls::client::danger::ServerCertVerifier for NoVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A feature whose routes fail with an internal error, for the error tracker.
struct FailingFeature;

/// A typed slice error, as `ApiError::from` names it for the tracker.
#[derive(Debug)]
struct ProbeError;

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("database exploded")
    }
}

impl mydia_core::error::Classify for ProbeError {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        mydia_core::error::ErrorKind::Internal
    }
}

async fn boom() -> mydia_http::ApiError {
    mydia_http::ApiError::from(ProbeError)
}

/// An internal error with no type behind it.
async fn untyped_boom() -> mydia_http::ApiError {
    mydia_http::ApiError::new(
        mydia_core::error::ErrorKind::Internal,
        "internal",
        "database exploded",
    )
}

impl Feature for FailingFeature {
    fn name(&self) -> &'static str {
        "errprobe"
    }

    fn routes(&self) -> Router<AppState> {
        Router::new().route("/boom", get(boom))
    }

    fn legacy_routes(&self) -> Router<AppState> {
        Router::new().route("/calendar/feed/{token}", get(untyped_boom))
    }
}

#[tokio::test]
async fn internal_errors_feed_the_error_tracker_with_redacted_context() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run_with(
        options(&db),
        vec![Arc::new(FailingFeature) as Arc<dyn Feature>],
        async move {
            let _ = rx.await;
        },
    )
    .await
    .unwrap();

    let response = request(
        server.addr,
        "GET",
        "/api/v1/errprobe/boom?token=abc123&page=2",
        &[
            ("Authorization", "Bearer super-secret"),
            ("Cookie", "mydia_session=secret"),
            ("X-Api-Key", "api-key-secret"),
        ],
    )
    .await;
    assert_eq!(status(&response), 500, "{response}");
    assert!(response.contains("\"internal error\""), "{response}");
    assert!(!response.contains("database exploded"), "{response}");

    let feed = request(server.addr, "GET", "/calendar/feed/feed-token", &[]).await;
    assert_eq!(status(&feed), 500, "{feed}");

    // Expected client errors are not tracked.
    assert_eq!(status(&fetch(server.addr, "/api/v1/nope").await), 404);

    let _ = tx.send(());
    server.handle.await.unwrap().unwrap();

    let conn = db.db().conn();
    let count: i64 = conn
        .query_one_raw(Statement::from_string(
            conn.get_database_backend(),
            "SELECT COUNT(*) FROM error_tracker_errors",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index(0)
        .unwrap();
    assert_eq!(count, 2, "two internal responses, no 404");

    let rows = conn
        .query_all_raw(Statement::from_string(
            conn.get_database_backend(),
            "SELECT e.kind, e.reason, e.source_line, e.source_function, o.context \
             FROM error_tracker_errors e JOIN error_tracker_occurrences o ON o.error_id = e.id \
             ORDER BY e.id",
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    let first = &rows[0];
    let kind: String = first.try_get_by_index(0).unwrap();
    let reason: String = first.try_get_by_index(1).unwrap();
    let source_line: String = first.try_get_by_index(2).unwrap();
    let source_function: String = first.try_get_by_index(3).unwrap();
    let context_raw: String = first.try_get_by_index(4).unwrap();
    // The type's crate (this test binary, `integration`) and name.
    assert_eq!(
        kind, "integration.ProbeError",
        "kind is the error type's name"
    );
    assert_eq!(reason, "database exploded");
    assert_eq!(source_line, "HTTP 500");
    assert_eq!(source_function, "GET /api/v1/errprobe/boom");
    let context: serde_json::Value = serde_json::from_str(&context_raw).unwrap();
    assert_eq!(context["request.method"], "GET");
    assert_eq!(context["request.path"], "/api/v1/errprobe/boom");
    assert_eq!(context["request.query"], "token=%5BREDACTED%5D&page=2");
    assert_eq!(context["request.headers"]["authorization"], "[REDACTED]");
    assert_eq!(context["request.headers"]["cookie"], "[REDACTED]");
    assert_eq!(context["request.headers"]["x-api-key"], "[REDACTED]");

    let second_kind: String = rows[1].try_get_by_index(0).unwrap();
    assert_eq!(second_kind, "HTTPInternalError", "no type behind the error");
    let second_context_raw: String = rows[1].try_get_by_index(4).unwrap();
    let second_context: serde_json::Value = serde_json::from_str(&second_context_raw).unwrap();
    assert_eq!(second_context["request.path"], "/calendar/feed/[REDACTED]");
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

/// The jobs page lists the scheduled jobs in Elixir's crontab order, so every
/// job this server schedules has its place in it.
#[tokio::test]
async fn every_scheduled_job_has_its_place_on_the_jobs_page() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let (server, stop) = start_with(&db, &[]).await;
    let crontab = server
        .services
        .get::<mydia_jobs::Crontab>()
        .expect("crontab service");
    let scheduled: std::collections::BTreeSet<_> = crontab
        .entries()
        .iter()
        .map(|entry| entry.worker.name)
        .collect();
    assert_eq!(
        scheduled,
        mydia_system::jobs_admin::SCHEDULE_ORDER
            .into_iter()
            .collect()
    );
    let _ = stop.send(());
}

#[tokio::test]
async fn boot_with_player_disabled_prunes_the_segment_scheduler_and_queue() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let (server, stop) = start_with(&db, &[("ENABLE_PLAYER", "false")]).await;
        assert_eq!(status_of(server.addr, "/api/v1/health").await, 200);

        let crontab = server
            .services
            .get::<mydia_jobs::Crontab>()
            .expect("crontab service");
        assert!(
            crontab
                .entries()
                .iter()
                .all(|entry| entry.worker.name != "Mydia.Jobs.SegmentDetectionScheduler"),
            "{backend:?}: the player's scheduler cron must be pruned"
        );
        assert!(
            crontab
                .entries()
                .iter()
                .any(|entry| entry.worker.name == "Mydia.Jobs.FileAnalysis"),
            "{backend:?}: other cron entries stay registered"
        );

        let jobs = server.services.get::<mydia_jobs::Jobs>().expect("jobs");
        let pending = jobs
            .insert(
                mydia_library::segments::SEGMENT_DETECTION.new_job(serde_json::json!({
                    "media_item_id": uuid::Uuid::new_v4().to_string(),
                    "season_number": 1,
                })),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let row = jobs.get(pending.job.id).await.unwrap().unwrap();
        assert_eq!(row.state, mydia_jobs::JobState::Available, "{backend:?}");
        assert_eq!(row.attempt, 0);
        assert!(row.attempted_at.is_none());

        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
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

/// A value of the wrong shape must not pass as a missing one.
#[tokio::test]
async fn boot_refuses_declarations_of_the_wrong_type() {
    let db = TestDb::empty(Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    for (yaml, expected) in [
        (
            "proxy:\n  url: [\"http://u:hunter2@proxy.example:1\"]\n",
            "proxy.url",
        ),
        (
            "remote_access:\n  relay_urls:\n    - url: https://relay.example\n",
            "relay_urls",
        ),
    ] {
        std::fs::write(&file, yaml).unwrap();
        let mut opts = options_with(&db, &[]);
        opts.config_file.clone_from(&file);
        let err = run(opts, std::future::ready(()))
            .await
            .expect_err("a declaration of the wrong type must be refused");
        let message = err.to_string();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("hunter2"), "{message}");
    }
}

/// Options without either secret key, on their own data root.
fn keyless_options(db: &TestDb, data_root: &Path) -> LoadOptions {
    let root = data_root.display().to_string();
    let mut opts = options_with(db, &[("MYDIA_DATA_DIR", &root)]);
    opts.env.remove("SECRET_KEY");
    opts.env.remove("JWT_SECRET_KEY");
    opts
}

pub(crate) async fn start_options(
    opts: LoadOptions,
) -> (BoundServer, tokio::sync::oneshot::Sender<()>) {
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = run(opts, async move {
        let _ = rx.await;
    })
    .await
    .unwrap();
    (server, tx)
}

/// Sends a JSON body with the signed-in user's cookie, if any.
async fn send_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: &str,
    body: &serde_json::Value,
) -> String {
    let body = body.to_string();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nX-Mydia-Csrf: 1\r\nCookie: {cookie}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

pub(crate) async fn sign_in_status(addr: SocketAddr, username: &str) -> u16 {
    let body = serde_json::json!({ "username": username, "password": "password-1" });
    status(&send_json(addr, "POST", "/api/v1/accounts/session", "", &body).await)
}

#[tokio::test]
async fn a_new_install_starts_without_keys_and_keeps_them() {
    for backend in backends() {
        let db = TestDb::empty(backend).await;
        let root = tempfile::tempdir().unwrap();
        let (server, stop) = start_options(keyless_options(&db, root.path())).await;
        let body = serde_json::json!({
            "username": "ann", "password_mode": "custom", "password": "password-1",
        });
        let created = send_json(server.addr, "POST", "/api/v1/accounts/setup", "", &body).await;
        assert_eq!(status(&created), 201, "{backend:?}: {created}");
        let cookie = header_value(&created, "set-cookie").unwrap();
        let cookie = cookie.split(';').next().unwrap().to_owned();

        // Saving a setting reloads the config, which must not lose the keys.
        let body = serde_json::json!({ "value": "false" });
        let saved = send_json(
            server.addr,
            "PUT",
            "/api/v1/config/flaresolverr.enabled",
            &cookie,
            &body,
        )
        .await;
        assert_eq!(status(&saved), 200, "{backend:?}: {saved}");
        assert_eq!(sign_in_status(server.addr, "ann").await, 200, "{backend:?}");
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();

        let (server, stop) = start_options(keyless_options(&db, root.path())).await;
        let me = request(
            server.addr,
            "GET",
            "/api/v1/accounts/me",
            &[("Cookie", &cookie)],
        )
        .await;
        assert_eq!(
            status(&me),
            200,
            "{backend:?}: signed out by a restart: {me}"
        );
        let _ = stop.send(());
        server.handle.await.unwrap().unwrap();
    }
}

/// A new key would sign everyone out or break their authenticator codes, so a
/// database restored without its keys must not get one.
#[tokio::test]
async fn a_database_with_users_needs_its_keys() {
    for backend in backends() {
        for unset in ["SECRET_KEY", "JWT_SECRET_KEY"] {
            let db = elixir_0_14(backend).await;
            let root = tempfile::tempdir().unwrap();
            let mut opts = options(&db);
            opts.env.remove(unset);
            let root_path = root.path().display().to_string();
            opts.env.insert("MYDIA_DATA_DIR".to_owned(), root_path);
            let err = refused_with(&db, opts).await;
            assert!(matches!(err, BootError::SecretKeys(_)), "{err:?}");
            assert!(
                err.to_string().contains(&format!("{unset} is not set")),
                "{err}"
            );
            assert!(!root.path().join("secrets.json").exists(), "{backend:?}");
        }
    }
}
