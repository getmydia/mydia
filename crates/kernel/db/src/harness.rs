//! Test harness: throwaway databases on every configured backend.
//!
//! SQLite always runs. Postgres runs when `MYDIA_TEST_POSTGRES_URL` holds an
//! admin URL (a role allowed to `CREATE DATABASE`) and a server answers there;
//! each [`TestDb`] gets its own `mydia_test_<uuid>` database, dropped when the
//! `TestDb` is dropped. The dev shell always sets the URL, but its Postgres runs
//! only under `devenv up`, so a URL nothing answers at skips Postgres. With
//! `MYDIA_REQUIRE_POSTGRES=1` (set in CI) a missing URL or server is a failure.
//!
//! Harness functions panic on setup failure: they only run inside tests.
#![allow(
    clippy::panic,
    clippy::expect_used,
    clippy::print_stderr,
    reason = "test-only code: setup failure or a misconfigured CI run must fail the test, and a skipped backend is reported on stderr"
)]

use std::collections::BTreeSet;
use std::net::{TcpStream, ToSocketAddrs as _};
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use sea_orm::sqlx::postgres::PgConnection;
use sea_orm::sqlx::{AssertSqlSafe, Connection as _};
use sea_orm::{
    ColumnTrait, ConnectionTrait as _, EntityTrait, Iden as _, Iterable as _, Schema, Statement,
};
use tempfile::TempDir;

use crate::{Backend, Db, DbConfig, connect, migrate};

/// Admin URL for the Postgres server tests create databases on.
pub const POSTGRES_URL_ENV: &str = "MYDIA_TEST_POSTGRES_URL";
/// When `1`, [`backends`] panics if [`POSTGRES_URL_ENV`] is unset or nothing
/// answers there.
pub const REQUIRE_POSTGRES_ENV: &str = "MYDIA_REQUIRE_POSTGRES";

/// Pool size for SQLite test databases: enough for the concurrency tests.
const SQLITE_TEST_POOL_SIZE: u32 = 8;
/// Pool size for Postgres test databases. Kept small: every concurrently
/// running test holds its own pool against one server, whose
/// `max_connections` defaults to 100 (see also the `postgres` test group in
/// `.config/nextest.toml`).
const POSTGRES_TEST_POOL_SIZE: u32 = 2;

/// The backends a database test must run on.
pub fn backends() -> Vec<Backend> {
    static WARNED: OnceLock<()> = OnceLock::new();
    let mut out = vec![Backend::Sqlite];
    let required = std::env::var(REQUIRE_POSTGRES_ENV).is_ok_and(|v| v == "1");
    match postgres_admin_url() {
        Some(url) => match postgres_unreachable(&url) {
            None => out.push(Backend::Postgres),
            Some(why) => {
                assert!(
                    !required,
                    "{REQUIRE_POSTGRES_ENV}=1 but the Postgres of {POSTGRES_URL_ENV} {why}"
                );
                WARNED.get_or_init(|| {
                    eprintln!(
                        "mydia-db: skipping Postgres: the server of {POSTGRES_URL_ENV} {why} \
                         (start it with `devenv up`)"
                    );
                });
            }
        },
        None => assert!(
            !required,
            "{REQUIRE_POSTGRES_ENV}=1 but {POSTGRES_URL_ENV} is not set"
        ),
    }
    out
}

/// Why nothing serves `url`, or `None` when a TCP connection to its host and
/// port succeeds. Checked once per process. A URL without a TCP host (a Unix
/// socket) is taken as reachable.
fn postgres_unreachable(url: &str) -> Option<String> {
    static ANSWER: OnceLock<Option<String>> = OnceLock::new();
    ANSWER
        .get_or_init(|| {
            let parsed = url::Url::parse(url).ok()?;
            let host = parsed.host_str().filter(|h| !h.is_empty())?;
            let port = parsed.port().unwrap_or(5432);
            let target = format!("{host}:{port}");
            let addrs = match (host.trim_start_matches('[').trim_end_matches(']'), port)
                .to_socket_addrs()
            {
                Ok(addrs) => addrs,
                Err(e) => return Some(format!("({target}) does not resolve: {e}")),
            };
            for addr in addrs {
                if TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok() {
                    return None;
                }
            }
            Some(format!("({target}) is not answering"))
        })
        .clone()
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
                    pool_size: SQLITE_TEST_POOL_SIZE,
                })
                .await
                .unwrap_or_else(|err| panic!("connect to sqlite test db: {err:?}"));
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
                    .unwrap_or_else(|err| panic!("connect to postgres admin url: {err:?}"));
                sea_orm::sqlx::query(AssertSqlSafe(format!("CREATE DATABASE \"{name}\"")))
                    .execute(&mut admin)
                    .await
                    .unwrap_or_else(|err| panic!("create postgres test database: {err:?}"));
                let _ = admin.close().await;

                let mut parsed = url::Url::parse(&admin_url).expect("parse postgres admin url");
                parsed.set_path(&format!("/{name}"));
                let url = String::from(parsed);
                // Owns the database from here, so a failed connect still drops it.
                let cleanup = Cleanup::Postgres { admin_url, name };
                let db = match connect(&DbConfig {
                    url: url.clone(),
                    pool_size: POSTGRES_TEST_POOL_SIZE,
                })
                .await
                {
                    Ok(db) => db,
                    Err(err) => {
                        drop_cleanup(&cleanup);
                        panic!("connect to postgres test db: {err:?}");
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
            .unwrap_or_else(|err| panic!("install baseline on {backend:?}: {err:?}"));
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

/// Column sets of `table`'s plain unique indexes: not partial (`WHERE`), not
/// on expressions (Postgres; SQLite reports expression columns as NULL
/// names, which never match a key), not the primary key.
pub async fn full_unique_indexes(db: &Db, table: &str) -> BTreeSet<BTreeSet<String>> {
    let (sql, backend) = match db.backend() {
        Backend::Sqlite => (
            "SELECT il.name, ii.name FROM pragma_index_list($1) AS il \
             JOIN pragma_index_info(il.name) AS ii \
             WHERE il.\"unique\" = 1 AND il.partial = 0 AND il.origin <> 'pk'",
            sea_orm::DbBackend::Sqlite,
        ),
        Backend::Postgres => (
            "SELECT i.relname::text, a.attname::text FROM pg_index ix \
             JOIN pg_class i ON i.oid = ix.indexrelid \
             JOIN pg_class t ON t.oid = ix.indrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace AND n.nspname = current_schema() \
             JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ANY (ix.indkey) \
             WHERE t.relname = $1 AND ix.indisunique AND NOT ix.indisprimary \
             AND ix.indpred IS NULL AND ix.indexprs IS NULL",
            sea_orm::DbBackend::Postgres,
        ),
    };
    let rows = db
        .conn()
        .query_all_raw(Statement::from_sql_and_values(backend, sql, [table.into()]))
        .await
        .unwrap_or_else(|err| panic!("{:?}: unique indexes of {table}: {err:?}", db.backend()));
    let mut by_index = std::collections::BTreeMap::<String, BTreeSet<String>>::new();
    for row in rows {
        let index: String = row.try_get_by_index(0).expect("index name");
        let column: String = row.try_get_by_index(1).expect("column name");
        by_index.entry(index).or_default().insert(column);
    }
    by_index.into_values().collect()
}

/// Fails unless every unique key `entity` declares (`unique` columns and
/// `unique_key` groups) is exactly the column set of one of
/// [`full_unique_indexes`]. A key over part of an index, or over a partial
/// index, would make the generated `find_by_*`/`delete_by_*` helpers match
/// more rows than the database guarantees.
pub async fn assert_unique_keys_are_indexes<E: EntityTrait>(db: &Db, entity: E) {
    let table = entity.table_name();
    let mut keys: Vec<BTreeSet<String>> = E::Column::iter()
        .filter(|col| col.def().is_unique())
        .map(|col| BTreeSet::from([col.to_string()]))
        .collect();
    keys.extend(
        Schema::new(sea_orm::DbBackend::Sqlite)
            .create_index_from_entity(entity)
            .iter()
            .filter(|stmt| stmt.is_unique_key())
            .map(|stmt| {
                stmt.get_index_spec()
                    .get_column_names()
                    .into_iter()
                    .collect()
            }),
    );
    let indexes = full_unique_indexes(db, table).await;
    for key in keys {
        assert!(
            indexes.contains(&key),
            "{:?}: {table}: unique key {key:?} is not a full unique index; indexes: {indexes:?}",
            db.backend()
        );
    }
}

/// Runs each statement in order; panics naming the statement that failed.
pub async fn execute_all(db: &Db, statements: &[&str]) {
    for sql in statements {
        db.conn()
            .execute_unprepared(sql)
            .await
            .unwrap_or_else(|err| panic!("{:?}: {sql}: {err:?}", db.backend()));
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
