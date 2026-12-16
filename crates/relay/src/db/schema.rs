//! Baseline schema: install on an empty file, adopt an Elixir-migrated one,
//! refuse anything else. Every check runs in one write transaction before any
//! DDL; a refusal rolls back.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::{Db, DbError};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement, TryGetable};

const BASELINE: &str = include_str!("../../baseline/sqlite.sql");

/// What [`ensure_schema`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaOutcome {
    /// The file was empty; the baseline was installed.
    Installed,
    /// The Elixir relay had migrated it to exactly the baseline.
    Adopted,
}

#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    /// `schema_migrations` lacks baseline versions: run the newer Elixir relay first.
    #[error(
        "the database is older than this relay: missing Elixir migration(s) {}",
        join(.0)
    )]
    Missing(Vec<i64>),
    /// `schema_migrations` has versions this relay does not know.
    #[error(
        "the database was migrated by a newer relay: unknown migration(s) {}",
        join(.0)
    )]
    Unknown(Vec<i64>),
    #[error("refusing to use this database: {0}")]
    UnknownState(String),
    #[error(transparent)]
    Db(DbError),
}

impl Classify for SchemaError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Missing(_) | Self::Unknown(_) | Self::UnknownState(_) => ErrorKind::Invalid,
            Self::Db(err) => err.kind(),
        }
    }
}

fn join(versions: &[i64]) -> String {
    let mut out = String::new();
    for v in versions {
        if !out.is_empty() {
            out.push_str(", ");
        }
        let _ = write!(out, "{v}");
    }
    out
}

/// The Elixir migration versions the baseline records, parsed from its
/// `INSERT INTO schema_migrations` rows.
pub fn baseline_versions() -> BTreeSet<i64> {
    BASELINE
        .lines()
        .filter(|line| line.starts_with("INSERT INTO schema_migrations"))
        .filter_map(|line| {
            let rest = &line[line.find("VALUES (")? + "VALUES (".len()..];
            rest[..rest.find(',')?].trim().parse().ok()
        })
        .collect()
}

/// Installs the baseline on an empty database, adopts an Elixir relay's, and
/// refuses an older or newer one without altering it.
pub async fn ensure_schema(db: &Db) -> Result<SchemaOutcome, SchemaError> {
    db.write_txn(|txn| Box::pin(async move { check_and_install(txn).await }))
        .await
        .map_err(|err| match err {
            // The refusals below are carried as these variants so the
            // transaction rolls back; they are mapped back here.
            DbError::ElixirSchemaTooNew { unknown } => SchemaError::Unknown(unknown),
            DbError::ElixirSchemaTooOld { missing, .. } => SchemaError::Missing(missing),
            DbError::UnknownState(reason) => SchemaError::UnknownState(reason),
            other => SchemaError::Db(other),
        })
}

async fn check_and_install(txn: &DatabaseTransaction) -> Result<SchemaOutcome, DbError> {
    let tables = names(
        txn,
        "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') \
         AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .await?;
    if tables.is_empty() {
        txn.execute_unprepared(BASELINE).await?;
        return Ok(SchemaOutcome::Installed);
    }
    if !tables.iter().any(|t| t == "schema_migrations") {
        return Err(DbError::UnknownState(format!(
            "the database has tables ({}) but no schema_migrations",
            tables.join(", ")
        )));
    }
    let present: BTreeSet<i64> = column::<i64>(txn, "SELECT version FROM schema_migrations")
        .await?
        .into_iter()
        .collect();
    let baseline = baseline_versions();
    let unknown: Vec<i64> = present.difference(&baseline).copied().collect();
    if !unknown.is_empty() {
        return Err(DbError::ElixirSchemaTooNew { unknown });
    }
    let missing: Vec<i64> = baseline.difference(&present).copied().collect();
    if !missing.is_empty() {
        return Err(DbError::ElixirSchemaTooOld {
            found: present.last().copied().unwrap_or(0),
            required: baseline.last().copied().unwrap_or(0),
            missing,
        });
    }
    Ok(SchemaOutcome::Adopted)
}

async fn names(txn: &DatabaseTransaction, sql: &str) -> Result<Vec<String>, DbError> {
    column(txn, sql).await
}

async fn column<T: TryGetable>(txn: &DatabaseTransaction, sql: &str) -> Result<Vec<T>, DbError> {
    let rows = txn
        .query_all_raw(Statement::from_string(DbBackend::Sqlite, sql))
        .await?;
    Ok(rows
        .iter()
        .map(|row| row.try_get_by_index::<T>(0))
        .collect::<Result<_, _>>()?)
}
