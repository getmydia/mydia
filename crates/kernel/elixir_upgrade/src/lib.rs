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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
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
    /// This server lacks the step itself. Nothing was changed.
    #[error(
        "This server cannot replay the Elixir migration {version}, which the database lacks. \
         Nothing was changed. This is a bug in Mydia."
    )]
    NoStep { version: i64 },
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
            Self::NoStep { .. } | Self::Step { .. } => ErrorKind::Internal,
        }
    }
}

/// Where a step that writes files puts them.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// `MYDIA_DATA_DIR`, when it is set.
    pub configured: Option<PathBuf>,
    /// A volume that outlives the container, when there is one.
    pub volume: Option<PathBuf>,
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
/// Changes nothing, and refuses what [`elixir_state`] refuses and a version
/// this crate has no step for.
pub async fn check(db: &Db) -> Result<Option<Upgrade>, UpgradeError> {
    Ok(match elixir_state(db).await? {
        ElixirState::Behind { missing } => {
            plan(db.backend(), &missing, rust_step)?;
            Some(Upgrade { missing })
        }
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

/// The steps for `versions`. Unit tests check that every baseline version has
/// one.
fn plan(
    backend: Backend,
    versions: &[i64],
    rust_step: fn(i64) -> Option<RustStep>,
) -> Result<Vec<Step>, UpgradeError> {
    let entries: BTreeMap<i64, _> = script::entries(backend).map(|e| (e.version, e)).collect();
    let step = |&version: &i64| {
        let entry = entries.get(&version)?;
        let action = match entry.body {
            Body::Sql(sql) => Action::Sql(sql),
            Body::Rust => Action::Rust(rust_step(version)?),
        };
        Some(Step {
            version,
            name: entry.name,
            action,
        })
    };
    versions
        .iter()
        .map(|version| step(version).ok_or(UpgradeError::NoStep { version: *version }))
        .collect()
}

async fn replay(db: &Db, dirs: &Dirs, versions: &[i64]) -> Result<Vec<i64>, UpgradeError> {
    let steps = plan(db.backend(), versions, rust_step)?;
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
                written: &OnceLock::new(),
            };
            let done = perform(&ctx, step).await;
            // Only a transaction that is never committed gets here, so the
            // tables in these files are still there. Without this a server that
            // restarts on the error fills the disk. When the commit fails the
            // files stay: it may have happened.
            if let (Err(_), Some(folder)) = (&done, ctx.written.get()) {
                discard(folder);
            }
            done.map(|()| true)
        })
    })
    .await
}

/// Runs `step` and records it.
async fn perform(ctx: &StepCtx<'_>, step: Step) -> Result<(), StepError> {
    match step.action {
        Action::Sql(sql) => {
            ctx.txn.execute_unprepared(sql).await?;
        }
        Action::Rust(run) => run(ctx).await?,
    }
    let now = NaiveSeconds::new(ctx.now.naive_utc());
    Ok(record(ctx.txn, step.version, now).await?)
}

fn discard(folder: &Path) {
    let folder_name = folder.display();
    match std::fs::remove_dir_all(folder) {
        Ok(()) => tracing::warn!("Removed {folder_name}: the step failed and dropped nothing"),
        Err(error) => tracing::warn!(%error, "Could not remove {folder_name} of a failed step"),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_without_a_step_is_an_error() {
        let rust = 20_260_815_221_245;
        let sql = 20_261_213_123_300;
        for backend in [Backend::Sqlite, Backend::Postgres] {
            let steps = plan(backend, &[rust, sql], rust_step).unwrap();
            assert_eq!(steps.len(), 2);
            for (versions, find) in [
                (vec![sql, rust], (|_| None) as fn(i64) -> Option<RustStep>),
                (vec![sql, 1], rust_step),
            ] {
                let error = plan(backend, &versions, find).err().unwrap();
                let message = error.to_string();
                assert!(message.contains(&versions[1].to_string()), "{message}");
                assert!(matches!(error, UpgradeError::NoStep { .. }));
            }
        }
    }
}
