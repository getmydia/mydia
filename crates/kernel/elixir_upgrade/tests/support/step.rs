//! Running one step on the database a release left behind.
#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::fs::File;
use std::path::PathBuf;
use std::sync::Mutex;

use mydia_db::harness::{TestDb, execute_all};
use mydia_db::{Backend, Db};
use mydia_elixir_upgrade::{Dirs, Upgrade};
use sea_orm::{ConnectionTrait as _, TryGetable};
use serde_json::Value;
use tempfile::TempDir;

use crate::fixtures::Fixture;
use crate::support::column;

/// When the rows a test inserts were written.
pub const TIME: &str = "'2025-06-01T12:00:00Z'";

/// The id of the `n`th row a test inserts.
pub fn id(n: usize) -> String {
    format!("7e570000-0000-4000-8000-{n:012}")
}

pub fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// What the `n`th inserted row holds in `column`, as text.
pub async fn text(db: &Before, table: &str, column: &str, n: usize) -> Option<String> {
    let id = id(n);
    let sql = format!("SELECT CAST({column} AS TEXT) FROM {table} WHERE id = '{id}'");
    let rows: Vec<Option<String>> = db.column(&sql).await;
    assert_eq!(rows.len(), 1, "{table} {id}");
    rows.into_iter().next().unwrap()
}

/// A release's database with every step before `version` done, to add rows to.
pub struct Before {
    version: i64,
    fixture: Fixture,
    db: TestDb,
    /// Where a step writes files.
    pub folder: TempDir,
}

impl Before {
    pub async fn step(version: i64, release: &'static str, backend: Backend) -> Self {
        let before = Self::load(version, release, backend).await;
        before.run_below(version).await;
        before
    }

    /// For a step that every release on `backend` has run: `release`'s own
    /// database, which has forgotten that.
    pub async fn step_again(version: i64, release: &'static str, backend: Backend) -> Self {
        let before = Self::load(version, release, backend).await;
        let forget = format!("DELETE FROM schema_migrations WHERE version = {version}");
        before.execute(&forget).await;
        before
    }

    async fn load(version: i64, release: &'static str, backend: Backend) -> Self {
        let fixture = Fixture::read(release, backend);
        Self {
            version,
            db: fixture.load().await,
            fixture,
            folder: tempfile::tempdir().unwrap(),
        }
    }

    pub fn db(&self) -> &Db {
        self.db.db()
    }

    pub async fn execute(&self, sql: &str) {
        execute_all(self.db(), &[sql]).await;
    }

    /// Whether the database accepts `sql`.
    pub async fn accepts(&self, sql: &str) -> bool {
        self.db().conn().execute_unprepared(sql).await.is_ok()
    }

    /// Every row of every table but `schema_migrations`.
    pub async fn rows(&self) -> Value {
        let mut rows = self.fixture.dump(self.db()).await["rows"].take();
        rows.as_object_mut().unwrap().remove("schema_migrations");
        rows
    }

    /// The first column of every row `sql` returns.
    pub async fn column<T: TryGetable>(&self, sql: &str) -> Vec<T> {
        column(self.db(), sql).await
    }

    /// Runs the step, and only it.
    pub async fn run(&self) {
        let ran = self.run_below(self.version + 1).await;
        assert_eq!(ran, [self.version]);
    }

    /// Runs the step and those after it, up to and with `version`.
    pub async fn run_through(&self, version: i64) {
        let ran = self.run_below(version + 1).await;
        assert_eq!(
            (ran.first(), ran.last()),
            (Some(&self.version), Some(&version))
        );
    }

    /// [`Before::run`], returning what it logs. The subscriber is thread-local:
    /// use a current-thread runtime.
    pub async fn run_logged(&self) -> String {
        let path = self.folder.path().join("log");
        let file = Mutex::new(File::create(&path).unwrap());
        let subscriber = tracing_subscriber::fmt()
            .with_writer(file)
            .with_ansi(false)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);
        self.run().await;
        drop(guard);
        std::fs::read_to_string(path).unwrap()
    }

    async fn run_below(&self, version: i64) -> Vec<i64> {
        let dirs = Dirs {
            configured: Some(self.folder.path().to_owned()),
            fallback: PathBuf::from("unused"),
        };
        let upgrade = Upgrade::unchecked(self.db()).await.unwrap().unwrap();
        upgrade.run_before(self.db(), &dirs, version).await.unwrap()
    }
}
