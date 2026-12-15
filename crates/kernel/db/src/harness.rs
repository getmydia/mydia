//! Test harness: throwaway databases on every configured backend.
//!
//! SQLite always runs. Postgres runs when `MYDIA_TEST_POSTGRES_URL` holds an
//! admin URL (a role allowed to `CREATE DATABASE`); each [`TestDb`] gets its
//! own `mydia_test_<uuid>` database, dropped when the `TestDb` is dropped.
//! With `MYDIA_REQUIRE_POSTGRES=1` (set in CI) a missing URL is a failure.
//!
//! Harness functions panic on setup failure: they only run inside tests.
#![allow(
    clippy::panic,
    clippy::expect_used,
    reason = "test-only code: setup failure or a misconfigured CI run must fail the test"
)]

use std::thread;

use sea_orm::ConnectionTrait as _;
use sea_orm::sqlx::postgres::PgConnection;
use sea_orm::sqlx::{AssertSqlSafe, Connection as _};
use tempfile::TempDir;

use crate::{Backend, Db, DbConfig, connect, migrate};

/// Admin URL for the Postgres server tests create databases on.
pub const POSTGRES_URL_ENV: &str = "MYDIA_TEST_POSTGRES_URL";
/// When `1`, [`backends`] panics if [`POSTGRES_URL_ENV`] is unset.
pub const REQUIRE_POSTGRES_ENV: &str = "MYDIA_REQUIRE_POSTGRES";

/// Pool size for test databases: enough for the concurrency tests.
const TEST_POOL_SIZE: u32 = 8;

/// The backends a database test must run on.
pub fn backends() -> Vec<Backend> {
    let mut out = vec![Backend::Sqlite];
    if postgres_admin_url().is_some() {
        out.push(Backend::Postgres);
    } else if std::env::var(REQUIRE_POSTGRES_ENV).is_ok_and(|v| v == "1") {
        panic!("{REQUIRE_POSTGRES_ENV}=1 but {POSTGRES_URL_ENV} is not set");
    }
    out
}

fn postgres_admin_url() -> Option<String> {
    std::env::var(POSTGRES_URL_ENV)
        .ok()
        .filter(|url| !url.is_empty())
}

/// An empty database, removed when dropped.
#[derive(Debug)]
pub struct TestDb {
    // Declared first so the pool is dropped before the backing storage.
    db: Db,
    url: String,
    cleanup: Cleanup,
}

#[derive(Debug)]
enum Cleanup {
    Sqlite(#[expect(dead_code, reason = "held only to delete the directory on drop")] TempDir),
    Postgres { admin_url: String, name: String },
}

impl TestDb {
    /// Creates an empty database on `backend` and connects to it.
    pub async fn empty(backend: Backend) -> TestDb {
        match backend {
            Backend::Sqlite => {
                let dir = tempfile::tempdir().expect("create temp dir for sqlite test db");
                let url = format!("sqlite://{}", dir.path().join("test.db").display());
                let db = connect(&DbConfig {
                    url: url.clone(),
                    pool_size: TEST_POOL_SIZE,
                })
                .await
                .expect("connect to sqlite test db");
                TestDb {
                    db,
                    url,
                    cleanup: Cleanup::Sqlite(dir),
                }
            }
            Backend::Postgres => {
                let admin_url = postgres_admin_url().unwrap_or_else(|| {
                    panic!("TestDb::empty(Postgres) requires {POSTGRES_URL_ENV}")
                });
                let name = format!("mydia_test_{}", uuid::Uuid::new_v4().simple());
                let mut admin = PgConnection::connect(&admin_url)
                    .await
                    .expect("connect to postgres admin url");
                sea_orm::sqlx::query(AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
                    .execute(&mut admin)
                    .await
                    .expect("create postgres test database");
                let _ = admin.close().await;

                let mut parsed = url::Url::parse(&admin_url).expect("parse postgres admin url");
                parsed.set_path(&format!("/{name}"));
                let url = String::from(parsed);
                // Owns the database from here, so a failed connect still drops it.
                let cleanup = Cleanup::Postgres { admin_url, name };
                let db = match connect(&DbConfig {
                    url: url.clone(),
                    pool_size: TEST_POOL_SIZE,
                })
                .await
                {
                    Ok(db) => db,
                    Err(err) => {
                        drop_cleanup(&cleanup);
                        panic!("connect to postgres test db: {err}");
                    }
                };
                TestDb { db, url, cleanup }
            }
        }
    }

    /// A database on `backend` with the baseline installed and no feature
    /// migrations.
    pub async fn migrated(backend: Backend) -> TestDb {
        let db = TestDb::empty(backend).await;
        migrate(db.db(), vec![])
            .await
            .unwrap_or_else(|err| panic!("install baseline on {backend:?}: {err}"));
        db
    }

    /// The connected pool.
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The URL the pool was opened with.
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Runs each statement in order; panics naming the statement that failed.
pub async fn execute_all(db: &Db, statements: &[&str]) {
    for sql in statements {
        db.conn()
            .execute_unprepared(sql)
            .await
            .unwrap_or_else(|err| panic!("{:?}: {sql}: {err}", db.backend()));
    }
}

/// Inserts `$model` through entity module `$entity` (reset to all-set), then
/// reads it back by primary key `$pk`; both results must equal `$model`.
/// `$db` is a [`Db`]. The caller needs `sea_orm` as a dependency.
#[macro_export]
macro_rules! assert_entity_round_trip {
    ($db:expr, $entity:ident, $pk:expr, $model:expr $(,)?) => {{
        let db: &$crate::Db = $db;
        let model = $model;
        let inserted = ::sea_orm::ActiveModelTrait::insert(
            ::sea_orm::ActiveModelTrait::reset_all($entity::ActiveModel::from(model.clone())),
            db.conn(),
        )
        .await
        .unwrap_or_else(|e| panic!("{:?}: insert {}: {e}", db.backend(), stringify!($entity)));
        assert_eq!(
            inserted,
            model,
            "{:?}: {} as returned by insert",
            db.backend(),
            stringify!($entity)
        );
        let read = <$entity::Entity as ::sea_orm::EntityTrait>::find_by_id($pk)
            .one(db.conn())
            .await
            .unwrap_or_else(|e| panic!("{:?}: read {}: {e}", db.backend(), stringify!($entity)));
        assert_eq!(
            read,
            Some(model),
            "{:?}: {} as read back",
            db.backend(),
            stringify!($entity)
        );
    }};
}

impl Drop for TestDb {
    fn drop(&mut self) {
        drop_cleanup(&self.cleanup);
    }
}

/// Drops a Postgres test database, best effort. Never panics.
///
/// Runs on a fresh thread with its own runtime so it works whether or not the
/// caller is inside a Tokio runtime (blocking inside one would panic), and
/// joins it so the database is gone before the test process exits.
/// `WITH (FORCE)` terminates the pool's still-open sessions.
fn drop_cleanup(cleanup: &Cleanup) {
    let Cleanup::Postgres { admin_url, name } = cleanup else {
        return;
    };
    let admin_url = admin_url.clone();
    let sql = format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)");
    let worker = thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async move {
            let Ok(mut admin) = PgConnection::connect(&admin_url).await else {
                return;
            };
            let _ = sea_orm::sqlx::query(AssertSqlSafe(sql))
                .execute(&mut admin)
                .await;
            let _ = admin.close().await;
        });
    });
    let _ = worker.join();
}
