//! The databases old releases left behind, and what Elixir 0.21 made of them
//! (`scripts/elixir-upgrade/fixtures.py`).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use mydia_db::harness::{TestDb, execute_all};
use mydia_db::{Backend, Db};
use serde_json::Value;

use crate::compare::{backend_name, differences, exceptions_for, problems};
use crate::support::column;
use crate::support::dump::{KnownIds, dump};

pub struct Fixture {
    pub release: &'static str,
    pub backend: Backend,
    start: String,
    expected: Value,
}

impl Fixture {
    pub fn read(release: &'static str, backend: Backend) -> Self {
        let name = format!("{release}-{}", backend_name(backend));
        Self {
            release,
            backend,
            start: unzipped(&folder().join(format!("{name}.start.sql.gz"))),
            expected: serde_json::from_str(&unzipped(
                &folder().join(format!("{name}.expected.json.gz")),
            ))
            .unwrap(),
        }
    }

    /// A new database as the release left it.
    pub async fn load(&self) -> TestDb {
        let db = TestDb::empty(self.backend).await;
        // One script, so one connection. Rows come before the ones they
        // reference on SQLite, and pg_dump clears the search path.
        let script = match self.backend {
            Backend::Sqlite => {
                format!(
                    "PRAGMA foreign_keys=OFF; {} PRAGMA foreign_keys=ON;",
                    self.start
                )
            }
            Backend::Postgres => format!("{} RESET ALL;", self.start),
        };
        execute_all(db.db(), &[&script]).await;
        db
    }

    pub async fn dump(&self, db: &Db) -> Value {
        dump(db, &KnownIds::in_sql(&self.start), false).await
    }

    /// Fails unless `db`, an upgraded copy of the start, is what Elixir made
    /// of it, exceptions aside.
    pub async fn assert_upgraded(&self, db: &Db) {
        let found = differences(&self.expected, &self.dump(db).await);
        let problems = problems(found, &exceptions_for(self.release, self.backend));
        assert!(
            problems.is_empty(),
            "{} on {:?}: {} differences from Elixir's upgrade, of which:\n{}",
            self.release,
            self.backend,
            problems.len(),
            problems[..problems.len().min(40)].join("\n")
        );
    }
}

/// Every column as `table.column`, except those of the Rust server's own ledger.
pub async fn columns(db: &Db) -> BTreeSet<String> {
    let sql = match db.backend() {
        Backend::Sqlite => {
            "SELECT t.name || '.' || c.name FROM sqlite_master t, pragma_table_info(t.name) c \
             WHERE t.type = 'table' AND t.name <> 'mydia_migrations'"
        }
        Backend::Postgres => {
            "SELECT table_name || '.' || column_name FROM information_schema.columns \
             WHERE table_schema = current_schema() AND table_name <> 'mydia_migrations'"
        }
    };
    column(db, sql).await.into_iter().collect()
}

pub fn folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn unzipped(path: &Path) -> String {
    let file = std::fs::File::open(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    let mut text = String::new();
    GzDecoder::new(file).read_to_string(&mut text).unwrap();
    text
}
