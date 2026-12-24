//! Brings a database an older Elixir mydia left behind up to the baseline
//! `mydia_db::migrate` adopts, by replaying the Elixir migrations it lacks.
//!
//! Call [`check`] first: it refuses, without changing anything, a database
//! that cannot be upgraded. Then back up, then [`Upgrade::run`], then
//! `mydia_db::migrate`.
//!
//! Each step runs in its own write transaction, which also records its
//! version in `schema_migrations`, so a failure keeps the steps before it and
//! the next start resumes there.

mod rebuild;
mod script;
mod steps;

use std::path::PathBuf;
use std::time::Instant;

use chrono::Utc;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::migrate::lock;
use mydia_db::table_archive::TableArchiveError;
use mydia_db::types::NaiveSeconds;
use mydia_db::{Backend, Db, DbError, ElixirState, elixir_state};
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr};

#[doc(hidden)]
pub use rebuild::rebuild;
use script::Body;
use steps::{RustStep, StepCtx, rust_step};

/// Why an upgrade was refused or stopped.
#[derive(Debug, thiserror::Error)]
pub enum UpgradeError {
    /// Reading the recorded versions failed, or they are refused.
    #[error(transparent)]
    Database(#[from] DbError),
    /// A step failed and was rolled back. The steps before it stay.
    #[error("Upgrading the database failed at migration {version} ({name}): {source}")]
    Step {
        version: i64,
        name: String,
        source: StepError,
    },
}

/// Why a single step failed.
#[derive(Debug, thiserror::Error)]
pub enum StepError {
    #[error(transparent)]
    Database(#[from] DbError),
    /// A table rebuild left rows of these tables without their parent.
    #[error("foreign key violations remain after rebuild, in: {}", tables.join(", "))]
    ForeignKeyViolations { tables: Vec<String> },
    /// The tables that reference the one to rebuild reference each other in a
    /// circle, so there is no order to empty them in.
    #[error("foreign key cycle detected while rebuilding a table: {}", path.join(" -> "))]
    ForeignKeyCycle { path: Vec<String> },
    /// The tables to drop could not be written to files first.
    #[error(
        "could not archive the music, book and adult tables: {source}. They were left in place \
         and nothing was deleted. Set MYDIA_DATA_DIR to a folder this server can write to, then \
         start it again. (Tried: {}.)",
        tried.iter().map(|dir| dir.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    Archive {
        tried: Vec<PathBuf>,
        source: TableArchiveError,
    },
}

impl From<DbErr> for StepError {
    fn from(err: DbErr) -> Self {
        Self::Database(err.into())
    }
}

impl Classify for UpgradeError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Database(err) => err.kind(),
            Self::Step { .. } => ErrorKind::Internal,
        }
    }
}

/// Where a step that writes files puts them.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// `MYDIA_DATA_DIR`, when it is set.
    pub configured: Option<PathBuf>,
    /// The data root to use when it is not.
    pub fallback: PathBuf,
}

/// The Elixir migrations a database lacks.
#[derive(Debug)]
pub struct Upgrade {
    missing: Vec<i64>,
}

/// Which Elixir migrations `db` lacks. `None`: nothing to upgrade.
///
/// Changes nothing, and refuses what [`elixir_state`] refuses.
pub async fn check(db: &Db) -> Result<Option<Upgrade>, UpgradeError> {
    Ok(match elixir_state(db).await? {
        ElixirState::Behind { missing } => Some(Upgrade { missing }),
        ElixirState::NotPending | ElixirState::Current => None,
    })
}

impl Upgrade {
    /// The missing versions, ascending.
    pub fn missing(&self) -> &[i64] {
        &self.missing
    }

    /// Replays the missing migrations in version order and returns those this
    /// call ran. Another instance upgrading the same database may run some of
    /// them instead.
    pub async fn run(self, db: &Db, dirs: &Dirs) -> Result<Vec<i64>, UpgradeError> {
        replay(db, dirs, &self.missing).await
    }

    /// [`Upgrade::run`] for the missing steps below `version` only, for tests
    /// that need the schema a step finds.
    #[doc(hidden)]
    pub async fn run_before(
        self,
        db: &Db,
        dirs: &Dirs,
        version: i64,
    ) -> Result<Vec<i64>, UpgradeError> {
        let end = self.missing.partition_point(|&v| v < version);
        replay(db, dirs, &self.missing[..end]).await
    }
}

/// A step ready to run.
#[derive(Clone, Copy)]
struct Step {
    version: i64,
    name: &'static str,
    action: Action,
}

#[derive(Clone, Copy)]
enum Action {
    /// One script; empty when the migration does nothing on this backend.
    Sql(&'static str),
    Rust(RustStep),
}

/// The steps for `versions` (ascending). Unit tests check that every baseline
/// version has one.
fn plan(backend: Backend, versions: &[i64]) -> Vec<Step> {
    script::entries(backend)
        .filter(|entry| versions.binary_search(&entry.version).is_ok())
        .filter_map(|entry| {
            let action = match entry.body {
                Body::Sql(sql) => Action::Sql(sql),
                Body::Rust => Action::Rust(rust_step(entry.version)?),
            };
            Some(Step {
                version: entry.version,
                name: entry.name,
                action,
            })
        })
        .collect()
}

async fn replay(db: &Db, dirs: &Dirs, versions: &[i64]) -> Result<Vec<i64>, UpgradeError> {
    let steps = plan(db.backend(), versions);
    if steps.is_empty() {
        return Ok(Vec::new());
    }
    tracing::info!(
        count = steps.len(),
        "Upgrading the database: replaying Elixir migrations"
    );
    let mut ran = Vec::new();
    for step in steps {
        let Step { version, name, .. } = step;
        let started = Instant::now();
        if apply(db, dirs.clone(), step)
            .await
            .map_err(|source| UpgradeError::Step {
                version,
                name: name.to_owned(),
                source,
            })?
        {
            tracing::info!(version, name, elapsed = ?started.elapsed(), "Replayed Elixir migration");
            ran.push(version);
        }
    }
    Ok(ran)
}

/// Runs `step` and records it, unless another instance already did.
/// `Ok(true)` if it ran.
async fn apply(db: &Db, dirs: Dirs, step: Step) -> Result<bool, StepError> {
    let backend = db.backend();
    db.write_txn_with(move |txn| {
        Box::pin(async move {
            lock(txn, backend).await?;
            if is_recorded(txn, step.version).await? {
                return Ok(false);
            }
            let ctx = StepCtx {
                txn,
                backend,
                now: Utc::now(),
                dirs: &dirs,
            };
            match step.action {
                Action::Sql(sql) => {
                    txn.execute_unprepared(sql).await?;
                }
                Action::Rust(run) => run(&ctx).await?,
            }
            record(txn, step.version, NaiveSeconds::new(ctx.now.naive_utc())).await?;
            Ok(true)
        })
    })
    .await
}

async fn is_recorded(txn: &DatabaseTransaction, version: i64) -> Result<bool, DbErr> {
    let query = Query::select()
        .column(Alias::new("version"))
        .from(Alias::new("schema_migrations"))
        .and_where(Expr::col(Alias::new("version")).eq(version))
        .to_owned();
    Ok(txn.query_one(&query).await?.is_some())
}

/// Ecto's ledger row: `inserted_at` is a `naive_datetime`.
async fn record(txn: &DatabaseTransaction, version: i64, at: NaiveSeconds) -> Result<(), DbErr> {
    let insert = Query::insert()
        .into_table(Alias::new("schema_migrations"))
        .columns([Alias::new("version"), Alias::new("inserted_at")])
        .values([version.into(), at.into()])
        .map_err(|err| DbErr::Custom(err.to_string()))?
        .to_owned();
    txn.execute(&insert).await?;
    Ok(())
}
