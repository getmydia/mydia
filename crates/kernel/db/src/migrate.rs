//! Schema setup at startup: install the Elixir baseline on an empty database,
//! adopt an Elixir database that is at exactly the baseline, refuse any other
//! state, then apply mydia-rs's own feature migrations. An older Elixir
//! database is brought to the baseline before, by `mydia-elixir-upgrade`.
//!
//! # Ledgers
//!
//! - `schema_migrations(version, inserted_at)`: Elixir's (Ecto's) ledger. The
//!   baseline creates it with every Elixir migration up to
//!   [`BASELINE_ELIXIR_VERSION`], and `mydia-elixir-upgrade` adds a row for
//!   each one it replays. Nothing writes to it once the database is adopted.
//! - `mydia_migrations(name, applied_at)`: mydia-rs's own. The baseline is
//!   recorded as [`BASELINE_MIGRATION_NAME`], then one row per feature
//!   migration. `applied_at` uses Elixir's `utc_datetime` encoding.
//!
//! # Never altering a database we refuse
//!
//! Every check runs inside a write transaction before any DDL, and every
//! refusal returns `Err` from the transaction closure, so
//! [`Db::write_txn`] rolls back. Both SQLite and Postgres run DDL
//! transactionally, so a failure half-way through the baseline or a feature
//! migration leaves nothing behind either. The schema version is re-checked
//! on every start, also after adoption, so a newer Elixir run against an
//! adopted database is still detected.
//!
//! On Postgres each transaction first takes a transaction-scoped advisory
//! lock, so two instances starting together serialize (SQLite's
//! `BEGIN IMMEDIATE` already does).

use std::collections::BTreeSet;
use std::fmt;

use chrono::{DateTime, Utc};
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Query};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr, Statement, TryGetable};
use sea_orm_migration::{MigrationTrait, SchemaManager};

use crate::types::UtcSeconds;
use crate::{Backend, Db, DbError};

/// The latest Elixir migration the baseline includes (`BASELINE.toml`'s
/// `elixir_version`; a unit test keeps them equal).
pub const BASELINE_ELIXIR_VERSION: i64 = 20_261_213_123_300;

/// How the baseline is recorded in `mydia_migrations`.
pub const BASELINE_MIGRATION_NAME: &str = "00000000000000_baseline";

/// Elixir migration versions that existed in mydia's history before the
/// baseline commit but whose files were deleted or renamed to another
/// version by then. A database migrated by an older mydia may still record
/// them in `schema_migrations`; they are not "newer" than the baseline.
///
/// Produced from the mydia repo (`870a9ecb0` = `BASELINE.toml`'s
/// `mydia_commit`) as every version ever touched minus the versions present:
///
/// ```sh
/// comm -23 \
///   <(git log 870a9ecb0 --no-renames --name-only --format= -- priv/repo/migrations \
///       | grep -oE 'migrations/[0-9]{14}' | cut -d/ -f2 | sort -u) \
///   <(git ls-tree --name-only 870a9ecb0 priv/repo/migrations/ \
///       | grep -oE '/[0-9]{14}' | tr -d / | sort -u)
/// ```
///
/// Regenerate whenever the baseline moves.
pub const RETIRED_ELIXIR_VERSIONS: [i64; 6] = [
    20_251_104_023_002, // create_quality_profiles (deleted)
    20_251_104_023_005, // create_users (deleted)
    20_251_114_212_621, // populate_media_file_relative_paths (renamed to 20251129041018)
    20_251_115_020_440, // add_relative_path_columns_to_media_files (renamed to 20251114212620)
    20_260_514_141_000, // backfill_webhook_secret (deleted)
    20_260_811_000_000, // remove_trakt_oban_jobs (renamed to 20260811130000)
];

const LEDGER: &str = "mydia_migrations";
const ELIXIR_LEDGER: &str = "schema_migrations";

const SQLITE_BASELINE: &str = include_str!("../baseline/sqlite.sql");
const POSTGRES_BASELINE: &str = include_str!("../baseline/postgres.sql");

/// Session settings the Postgres dump changes with plain `SET`; reset after
/// running it so the pooled connection goes back to defaults.
const POSTGRES_BASELINE_RESET: &str = "RESET check_function_bodies; \
     RESET default_tablespace; RESET default_table_access_method;";

/// `pg_advisory_xact_lock` key serializing migrations across instances.
const PG_MIGRATION_LOCK: i64 = 0x6d79_6469_615f_6d67; // "mydia_mg"

/// The schema Elixir mydia had at [`BASELINE_ELIXIR_VERSION`], as one
/// multi-statement script for `backend`, ending with its `schema_migrations`
/// rows.
pub fn baseline_sql(backend: Backend) -> &'static str {
    match backend {
        Backend::Sqlite => SQLITE_BASELINE,
        Backend::Postgres => POSTGRES_BASELINE,
    }
}

/// A mydia-rs schema change.
pub struct Migration {
    /// `<UTC timestamp, 14 digits>_<description>`, e.g. `20270105120000_add_x`.
    /// Migrations run in name order and are recorded under this name.
    pub name: String,
    /// The change. It always runs inside a transaction, together with its
    /// ledger row; `use_transaction` is ignored.
    pub migration: Box<dyn MigrationTrait>,
}

impl fmt::Debug for Migration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Migration")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

/// What [`migrate`] found the database to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrateOutcome {
    /// It was empty; the baseline was installed.
    Installed,
    /// Elixir mydia had migrated it to the baseline; it was adopted without
    /// any schema change.
    Adopted { elixir_version: i64 },
    /// mydia-rs had already set it up.
    AlreadyCurrent,
}

/// How far an Elixir database is behind the baseline, as [`elixir_state`]
/// finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElixirState {
    /// No tables, or already adopted by the Rust server. Nothing to upgrade.
    NotPending,
    /// Every baseline version is recorded.
    Current,
    /// The baseline versions not recorded, ascending.
    Behind { missing: Vec<i64> },
}

/// Reads how far the database is behind the baseline, changing nothing.
///
/// Refuses what [`migrate`] refuses, except that an old database [`migrate`]
/// would not adopt is reported as [`ElixirState::Behind`], and that
/// `mydia_migrations` names are not checked against the feature migrations.
/// An adopted database missing a baseline version is
/// [`DbError::ElixirSchemaTooOld`].
pub async fn elixir_state(db: &Db) -> Result<ElixirState, DbError> {
    let backend = db.backend();
    db.write_txn(move |txn| {
        Box::pin(async move {
            lock(txn, backend).await?;
            let Inspection { elixir, recorded } = inspect(txn, backend).await?;
            Ok(match (elixir, recorded) {
                (None, _) => ElixirState::NotPending,
                (Some(elixir), Some(_)) => {
                    elixir.require_complete()?;
                    ElixirState::NotPending
                }
                (Some(elixir), None) if elixir.missing.is_empty() => ElixirState::Current,
                (Some(elixir), None) => ElixirState::Behind {
                    missing: elixir.missing,
                },
            })
        })
    })
    .await
}

/// Brings the database to the baseline plus `feature_migrations`.
///
/// Returns what was found and the names of the feature migrations applied
/// by this call, in the order applied. Each feature migration commits
/// together with its ledger row; on error, those applied before it stay.
pub async fn migrate(
    db: &Db,
    feature_migrations: Vec<Migration>,
) -> Result<(MigrateOutcome, Vec<String>), DbError> {
    let mut migrations = feature_migrations;
    validate(&mut migrations)?;
    let backend = db.backend();
    let known: BTreeSet<String> = migrations.iter().map(|m| m.name.clone()).collect();

    let outcome = db
        .write_txn(move |txn| Box::pin(async move { prepare(txn, backend, &known).await }))
        .await?;

    let mut applied = Vec::new();
    for migration in migrations {
        let name = migration.name.clone();
        let ran = db
            .write_txn(move |txn| Box::pin(async move { apply(txn, backend, &migration).await }))
            .await?;
        if ran {
            applied.push(name);
        }
    }
    Ok((outcome, applied))
}

/// When this database got the feature migration `name`, `None` if it has not.
/// On a database another version wrote, that is its first start with a version
/// that has the migration.
pub async fn migration_applied_at(db: &Db, name: &str) -> Result<Option<DateTime<Utc>>, DbError> {
    let find = Query::select()
        .column(Alias::new("applied_at"))
        .from(Alias::new(LEDGER))
        .and_where(Expr::col(Alias::new("name")).eq(name))
        .to_owned();
    let row = db.conn().query_one(&find).await.map_err(DbError::Query)?;
    row.map(|row| row.try_get_by_index::<UtcSeconds>(0).map(UtcSeconds::get))
        .transpose()
        .map_err(DbError::Query)
}

/// Sorts by name; rejects malformed and duplicate names.
fn validate(migrations: &mut [Migration]) -> Result<(), DbError> {
    for m in migrations.iter() {
        if !is_valid_name(&m.name) {
            return Err(DbError::InvalidMigrationName {
                name: m.name.clone(),
            });
        }
        if m.name == BASELINE_MIGRATION_NAME {
            return Err(DbError::DuplicateMigration {
                name: m.name.clone(),
            });
        }
    }
    migrations.sort_by(|a, b| a.name.cmp(&b.name));
    if let Some(pair) = migrations.windows(2).find(|w| w[0].name == w[1].name) {
        return Err(DbError::DuplicateMigration {
            name: pair[0].name.clone(),
        });
    }
    Ok(())
}

fn is_valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() > 15 && bytes[..14].iter().all(u8::is_ascii_digit) && bytes[14] == b'_'
}

/// What the two ledgers record. [`inspect`] returns it only for a database
/// that is empty or that mydia wrote, so both `None` means empty.
struct Inspection {
    /// `schema_migrations`, when the table exists.
    elixir: Option<ElixirVersions>,
    /// The names in `mydia_migrations`, when the database was adopted.
    recorded: Option<Vec<String>>,
}

/// The checks [`migrate`] and [`elixir_state`] share. Reads only.
async fn inspect(txn: &DatabaseTransaction, backend: Backend) -> Result<Inspection, DbError> {
    let has_ledger = table_exists(txn, backend, LEDGER).await?;
    let elixir = if table_exists(txn, backend, ELIXIR_LEDGER).await? {
        Some(read_elixir_versions(txn).await?)
    } else {
        None
    };

    if has_ledger {
        if elixir.is_none() {
            return Err(DbError::UnknownState(format!(
                "{LEDGER} exists but {ELIXIR_LEDGER} is missing"
            )));
        }
        let recorded: Vec<String> = column(txn, &format!("SELECT name FROM {LEDGER}")).await?;
        if !recorded.iter().any(|n| n == BASELINE_MIGRATION_NAME) {
            return Err(DbError::UnknownState(format!(
                "{LEDGER} does not record {BASELINE_MIGRATION_NAME}"
            )));
        }
        return Ok(Inspection {
            elixir,
            recorded: Some(recorded),
        });
    }

    if elixir.is_none() {
        let existing = user_tables(txn, backend).await?;
        if !existing.is_empty() {
            return Err(DbError::UnknownState(format!(
                "the database has tables ({}) but neither {ELIXIR_LEDGER} nor {LEDGER}; \
                 point mydia-rs at an empty database or one migrated by mydia",
                existing.join(", ")
            )));
        }
    }
    Ok(Inspection {
        elixir,
        recorded: None,
    })
}

/// Checks the database and installs or adopts the baseline. Runs in one
/// transaction; every `Err` is returned before any DDL.
async fn prepare(
    txn: &DatabaseTransaction,
    backend: Backend,
    known: &BTreeSet<String>,
) -> Result<MigrateOutcome, DbError> {
    lock(txn, backend).await?;
    let Inspection { elixir, recorded } = inspect(txn, backend).await?;
    let elixir_version = elixir
        .as_ref()
        .map(ElixirVersions::require_complete)
        .transpose()?;

    if let Some(recorded) = recorded {
        let unknown: Vec<String> = recorded
            .into_iter()
            .filter(|n| n != BASELINE_MIGRATION_NAME && !known.contains(n))
            .collect();
        if !unknown.is_empty() {
            return Err(DbError::UnknownMigrations { unknown });
        }
        return Ok(MigrateOutcome::AlreadyCurrent);
    }

    let outcome = if let Some(version) = elixir_version {
        MigrateOutcome::Adopted {
            elixir_version: version,
        }
    } else {
        txn.execute_unprepared(baseline_sql(backend)).await?;
        if backend == Backend::Postgres {
            txn.execute_unprepared(POSTGRES_BASELINE_RESET).await?;
        }
        MigrateOutcome::Installed
    };
    create_ledger(txn, backend).await?;
    record(txn, BASELINE_MIGRATION_NAME).await?;
    Ok(outcome)
}

/// `schema_migrations` compared with the baseline's version set.
#[derive(Debug)]
struct ElixirVersions {
    /// The highest version recorded.
    found: i64,
    /// Baseline versions not recorded, ascending.
    missing: Vec<i64>,
}

impl ElixirVersions {
    /// The highest version, or [`DbError::ElixirSchemaTooOld`] if any
    /// baseline version is missing.
    fn require_complete(&self) -> Result<i64, DbError> {
        if self.missing.is_empty() {
            return Ok(self.found);
        }
        Err(DbError::ElixirSchemaTooOld {
            found: self.found,
            required: BASELINE_ELIXIR_VERSION,
            missing: self.missing.clone(),
        })
    }
}

/// Reads `schema_migrations` and compares it with the baseline's version set.
///
/// Versions are compared as sets, not by maximum: mydia has committed
/// migrations whose timestamp is lower than one already released, so a
/// newer Elixir can add a version below [`BASELINE_ELIXIR_VERSION`].
///
/// - any version outside baseline ∪ [`RETIRED_ELIXIR_VERSIONS`] →
///   [`DbError::ElixirSchemaTooNew`];
/// - an empty table → [`DbError::UnknownState`].
async fn read_elixir_versions(txn: &DatabaseTransaction) -> Result<ElixirVersions, DbError> {
    let present: BTreeSet<i64> =
        column::<i64>(txn, &format!("SELECT version FROM {ELIXIR_LEDGER}"))
            .await?
            .into_iter()
            .collect();
    classify_elixir_versions(&present, &baseline_versions())
}

fn classify_elixir_versions(
    present: &BTreeSet<i64>,
    baseline: &BTreeSet<i64>,
) -> Result<ElixirVersions, DbError> {
    let Some(&found) = present.last() else {
        return Err(DbError::UnknownState(format!(
            "{ELIXIR_LEDGER} exists but is empty"
        )));
    };
    let unknown: Vec<i64> = present
        .iter()
        .copied()
        .filter(|v| !baseline.contains(v) && !RETIRED_ELIXIR_VERSIONS.contains(v))
        .collect();
    if !unknown.is_empty() {
        return Err(DbError::ElixirSchemaTooNew { unknown });
    }
    let missing = baseline.difference(present).copied().collect();
    Ok(ElixirVersions { found, missing })
}

/// The Elixir migration versions the baseline includes, parsed from the
/// embedded SQLite baseline's `INSERT INTO schema_migrations` rows (a unit
/// test checks both baseline files carry the same `migration_count` set).
pub fn baseline_versions() -> BTreeSet<i64> {
    SQLITE_BASELINE
        .lines()
        .filter(|line| line.starts_with("INSERT INTO schema_migrations"))
        .filter_map(|line| {
            let rest = &line[line.find("VALUES (")? + "VALUES (".len()..];
            rest[..rest.find(',')?].trim().parse().ok()
        })
        .collect()
}

/// Applies `migration` unless the ledger has it. `Ok(true)` if it ran.
async fn apply(
    txn: &DatabaseTransaction,
    backend: Backend,
    migration: &Migration,
) -> Result<bool, DbError> {
    lock(txn, backend).await?;
    let name = &migration.name;
    // Names are validated: digits, '_', and the caller's description; quote
    // the literal anyway.
    let done: Vec<String> = column(
        txn,
        &format!(
            "SELECT name FROM {LEDGER} WHERE name = '{}'",
            name.replace('\'', "''")
        ),
    )
    .await?;
    if !done.is_empty() {
        return Ok(false);
    }
    migration.migration.up(&SchemaManager::new(txn)).await?;
    record(txn, name).await?;
    Ok(true)
}

/// Takes the migration lock for the rest of `txn`, so instances starting
/// together serialize. A no-op on SQLite, whose write transactions already do.
pub async fn lock(txn: &DatabaseTransaction, backend: Backend) -> Result<(), DbError> {
    if backend == Backend::Postgres {
        txn.execute_unprepared(&format!(
            "SELECT pg_advisory_xact_lock({PG_MIGRATION_LOCK})"
        ))
        .await?;
    }
    Ok(())
}

async fn create_ledger(txn: &DatabaseTransaction, backend: Backend) -> Result<(), DbError> {
    let applied_at = match backend {
        Backend::Sqlite => "TEXT",
        Backend::Postgres => "timestamp(0) without time zone",
    };
    txn.execute_unprepared(&format!(
        "CREATE TABLE {LEDGER} (name TEXT PRIMARY KEY, applied_at {applied_at} NOT NULL)"
    ))
    .await?;
    Ok(())
}

async fn record(txn: &DatabaseTransaction, name: &str) -> Result<(), DbError> {
    let insert = Query::insert()
        .into_table(Alias::new(LEDGER))
        .columns([Alias::new("name"), Alias::new("applied_at")])
        .values([name.into(), UtcSeconds::new(Utc::now()).into()])
        .map_err(|err| DbErr::Custom(err.to_string()))?
        .to_owned();
    txn.execute(&insert).await?;
    Ok(())
}

async fn table_exists(
    txn: &DatabaseTransaction,
    backend: Backend,
    table: &str,
) -> Result<bool, DbError> {
    let sql = match backend {
        Backend::Sqlite => {
            format!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = '{table}'")
        }
        Backend::Postgres => format!(
            "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name = '{table}'"
        ),
    };
    Ok(!column::<String>(txn, &sql).await?.is_empty())
}

/// User tables and views, sorted.
async fn user_tables(txn: &DatabaseTransaction, backend: Backend) -> Result<Vec<String>, DbError> {
    let sql = match backend {
        Backend::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type IN ('table', 'view') \
             AND name NOT LIKE 'sqlite_%' ORDER BY name"
        }
        Backend::Postgres => {
            "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
             WHERE table_schema = current_schema() ORDER BY 1"
        }
    };
    column(txn, sql).await
}

/// The first column of every row of `sql`.
async fn column<T: TryGetable>(txn: &DatabaseTransaction, sql: &str) -> Result<Vec<T>, DbError> {
    let rows = txn
        .query_all_raw(Statement::from_string(txn.get_database_backend(), sql))
        .await?;
    rows.iter()
        .map(|row| row.try_get_by_index(0).map_err(DbError::Query))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toml_value(key: &str) -> String {
        include_str!("../baseline/BASELINE.toml")
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once('=')?;
                (k.trim() == key).then(|| v.trim().trim_matches('"').to_owned())
            })
            .unwrap()
    }

    fn inserted_versions(sql: &str) -> Vec<i64> {
        sql.lines()
            .filter(|l| l.starts_with("INSERT INTO") && l.contains("schema_migrations"))
            .map(|l| {
                let start = l.find("VALUES (").unwrap() + "VALUES (".len();
                let rest = &l[start..];
                rest[..rest.find(',').unwrap()].parse().unwrap()
            })
            .collect()
    }

    #[test]
    fn baseline_constant_matches_baseline_files() {
        assert_eq!(
            toml_value("elixir_version").parse::<i64>().unwrap(),
            BASELINE_ELIXIR_VERSION
        );
        let count: usize = toml_value("migration_count").parse().unwrap();
        for backend in [Backend::Sqlite, Backend::Postgres] {
            let versions = inserted_versions(baseline_sql(backend));
            assert_eq!(versions.len(), count, "{backend:?}");
            assert_eq!(versions.iter().max(), Some(&BASELINE_ELIXIR_VERSION));
        }
    }

    #[test]
    fn baseline_version_set_matches_migration_count() {
        let count: usize = toml_value("migration_count").parse().unwrap();
        let set = baseline_versions();
        assert_eq!(set.len(), count);
        assert_eq!(set.last(), Some(&BASELINE_ELIXIR_VERSION));
        for backend in [Backend::Sqlite, Backend::Postgres] {
            let other: BTreeSet<i64> = inserted_versions(baseline_sql(backend))
                .into_iter()
                .collect();
            assert_eq!(other, set, "{backend:?}");
        }
        for retired in RETIRED_ELIXIR_VERSIONS {
            assert!(!set.contains(&retired), "{retired} is in the baseline");
        }
    }

    #[test]
    fn version_sets_are_compared_not_maxima() {
        // Synthetic baseline above every retired version, like the real one.
        let (b1, b2, b3) = (30_000_000_000_010, 30_000_000_000_020, 30_000_000_000_030);
        let gap = 30_000_000_000_015;
        let baseline: BTreeSet<i64> = [b1, b2, b3].into();
        let check = |present: &[i64]| {
            classify_elixir_versions(&present.iter().copied().collect(), &baseline)
                .and_then(|versions| versions.require_complete())
        };
        assert_eq!(check(&[b1, b2, b3]).unwrap(), b3);
        let retired = RETIRED_ELIXIR_VERSIONS[0];
        assert_eq!(check(&[retired, b1, b2, b3]).unwrap(), b3);
        assert!(matches!(
            check(&[b1, gap, b2, b3]),
            Err(DbError::ElixirSchemaTooNew { unknown }) if unknown == [gap]
        ));
        assert!(matches!(
            check(&[b1, b3]),
            Err(DbError::ElixirSchemaTooOld { found, ref missing, .. })
                if found == b3 && *missing == [b2]
        ));
        assert!(matches!(
            check(&[b1]),
            Err(DbError::ElixirSchemaTooOld { found, ref missing, .. })
                if found == b1 && *missing == [b2, b3]
        ));
        // Both: too new wins.
        assert!(matches!(
            check(&[b1, gap]),
            Err(DbError::ElixirSchemaTooNew { .. })
        ));
        assert!(matches!(check(&[]), Err(DbError::UnknownState(_))));
    }

    fn named(name: &str) -> Migration {
        struct Noop;
        impl sea_orm_migration::MigrationName for Noop {
            fn name(&self) -> &'static str {
                "noop"
            }
        }
        #[sea_orm_migration::async_trait::async_trait]
        impl MigrationTrait for Noop {
            async fn up(&self, _: &SchemaManager) -> Result<(), DbErr> {
                Ok(())
            }
        }
        Migration {
            name: name.to_owned(),
            migration: Box::new(Noop),
        }
    }

    #[test]
    fn validate_sorts_and_checks_names() {
        let mut ms = vec![named("20270106000000_b"), named("20270105000000_a")];
        validate(&mut ms).unwrap();
        assert_eq!(ms[0].name, "20270105000000_a");
        for bad in ["x", "20270105000000", "20270105000000_", "2027010500000a_x"] {
            assert!(matches!(
                validate(&mut [named(bad)]),
                Err(DbError::InvalidMigrationName { .. })
            ));
        }
    }
}
