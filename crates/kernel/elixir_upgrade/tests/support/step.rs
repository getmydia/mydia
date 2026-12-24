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
use sea_orm::TryGetable;
use tempfile::TempDir;

use crate::fixtures::Fixture;
use crate::support::column;

/// A release's database with every step before `version` done, to add rows to.
pub struct Before {
    version: i64,
    db: TestDb,
    /// Where a step writes files.
    pub folder: TempDir,
}

impl Before {
    pub async fn step(version: i64, release: &'static str, backend: Backend) -> Self {
        let before = Self {
            version,
            db: Fixture::read(release, backend).load().await,
            folder: tempfile::tempdir().unwrap(),
        };
        before.run_below(version).await;
        before
    }

    pub fn db(&self) -> &Db {
        self.db.db()
    }

    pub async fn execute(&self, sql: &str) {
        execute_all(self.db(), &[sql]).await;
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
