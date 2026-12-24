//! Running one step on the database a release left behind.
#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::{Backend, Db};
use mydia_elixir_upgrade::{Dirs, UpgradeError, check};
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

/// `text` as an SQL literal.
pub fn literal(text: Option<&str>) -> String {
    text.map_or_else(|| "NULL".to_owned(), quoted)
}

/// Runs the step and returns its warnings.
pub async fn warnings(db: &Before) -> Vec<String> {
    let log = db.run_logged().await;
    let warnings = log.lines().filter(|line| line.contains("WARN"));
    warnings.map(str::to_owned).collect()
}

/// That exactly the rows `left` were warned about.
pub fn assert_warned(warnings: &[String], left: &[usize], backend: Backend) {
    for n in left {
        let named = warnings.iter().any(|warning| warning.contains(&id(*n)));
        assert!(named, "{backend:?}: no warning for {n}: {warnings:?}");
    }
    for warning in warnings {
        let named = left.iter().any(|n| warning.contains(&id(*n)));
        assert!(named, "{backend:?}: {warning}");
    }
}

pub async fn add_item(db: &Before, n: usize, kind: &str) {
    db.execute(&format!(
        "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
         VALUES ('{}', '{kind}', 'Harbor Bells {n}', {TIME}, {TIME})",
        id(n)
    ))
    .await;
}

pub async fn add_episode(db: &Before, n: usize, item: usize) {
    db.execute(&format!(
        "INSERT INTO episodes (id, media_item_id, season_number, episode_number, inserted_at, \
         updated_at) VALUES ('{}', '{}', 1, {n}, {TIME}, {TIME})",
        id(n),
        id(item)
    ))
    .await;
}

pub async fn add_library(db: &Before, n: usize, path: &str, kind: &str) {
    db.execute(&format!(
        "INSERT INTO library_paths (id, path, type, monitored, inserted_at, updated_at) \
         VALUES ('{}', {}, '{kind}', true, {TIME}, {TIME})",
        id(n),
        quoted(path)
    ))
    .await;
}

/// The oldest shape of the tables, with inline constraints, and the newest one
/// that lacks `version`, whose newest release is `last`.
pub fn shapes(last: &'static str) -> Vec<(&'static str, Backend)> {
    let mut shapes = vec![("0.1.0", Backend::Sqlite)];
    shapes.extend(backends().into_iter().map(|backend| (last, backend)));
    shapes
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

    /// Runs the step, which writes files to `dirs` and may fail.
    pub async fn try_run(&self, dirs: &Dirs) -> Result<(), UpgradeError> {
        let upgrade = check(self.db()).await.unwrap().unwrap();
        let ran = upgrade
            .run_before(self.db(), dirs, self.version + 1)
            .await?;
        assert_eq!(ran, [self.version]);
        Ok(())
    }

    /// The folder of the SQLite file.
    pub fn database_folder(&self) -> Option<PathBuf> {
        let file = self.db.url().strip_prefix("sqlite://")?;
        Path::new(file).parent().map(Path::to_owned)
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
            volume: None,
            fallback: PathBuf::from("unused"),
        };
        let upgrade = check(self.db()).await.unwrap().unwrap();
        upgrade.run_before(self.db(), &dirs, version).await.unwrap()
    }
}
