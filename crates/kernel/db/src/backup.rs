//! Pre-migration database backups (`Mydia.Release` and
//! `Mydia.Release.MigrationBackup`).
//!
//! A SQLite database is snapshotted with `VACUUM INTO` before pending
//! migrations run. PostgreSQL takes no automatic backup and logs a loud
//! warning instead. `SKIP_BACKUPS=true` opts out. A failed backup is logged
//! loudly and boot continues: a backup is a safety net, not a boot
//! requirement.
#![allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "Elixir's glob matches a lowercase .db suffix exactly"
)]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{self, ConnectOptions as _, Connection as _};
use sea_orm::{ConnectionTrait, Statement};
use uuid::Uuid;

use crate::{Backend, Db, DbError, Migration};

const MAX_BACKUPS: usize = 10;
const DOCS_URL: &str = "https://docs.mydia.dev/latest/using/how-to/backup-restore/";
/// Every SQLite database file starts with this 16-byte magic string.
const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";

/// `Mydia.Settings.parse_setting_boolean/1`: only these exact strings (or a
/// boolean) are true.
pub fn parse_setting_boolean(value: Option<&str>) -> bool {
    matches!(value, Some("true" | "1" | "yes" | "on"))
}

/// `skip_backups?/0`: `SKIP_BACKUPS` read as a setting boolean.
pub fn skip_backups<S: BuildHasher>(env: &HashMap<String, String, S>) -> bool {
    parse_setting_boolean(env.get("SKIP_BACKUPS").map(String::as_str))
}

/// The result of [`backup_before_migrations`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
    /// A backup was written (or one for this timestamp already existed).
    BackedUp(String),
    /// Nothing is pending, so nothing was backed up.
    NoMigrations,
    /// The database has no applied migrations yet.
    NoSchema,
    /// `SKIP_BACKUPS` is set.
    Skipped,
    /// PostgreSQL: no automatic backup, operator warned.
    UnsupportedAdapter,
}

/// Why the backup failed or could not be taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupError {
    UnsupportedAdapter(String),
    NoDatabaseConfigured,
    InvalidDatabasePath(String),
    DatabaseNotFound(String),
    DatabaseOpenFailed { path: String, reason: String },
    BackupAlreadyExists(String),
    DiskFull(String),
    BackupPathUnwritable { path: String, message: String },
    SourceNotADatabase(String),
    VacuumFailed(String),
    BackupEmpty(String),
    BackupNotADatabase(String),
    BackupVerifyFailed { path: String, reason: String },
    Database(String),
}

impl std::fmt::Display for BackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.explain())
    }
}

impl std::error::Error for BackupError {}

impl BackupError {
    /// `MigrationBackup.explain/1`: what actually went wrong, in words an
    /// operator can act on.
    pub fn explain(&self) -> String {
        match self {
            Self::DiskFull(path) => format!(
                "there was not enough free space to write {path}. Free some disk beside the database and restart."
            ),
            Self::BackupPathUnwritable { path, .. } => format!(
                "{path} could not be opened for writing. Check that the directory exists and is writable by the user Mydia runs as."
            ),
            Self::BackupAlreadyExists(path) => {
                format!(
                    "{path} already exists and was not overwritten. Move or delete it and restart."
                )
            }
            Self::SourceNotADatabase(path) => {
                format!(
                    "{path} is not a SQLite database file. Check DATABASE_PATH points at the right file."
                )
            }
            Self::DatabaseNotFound(path) => format!("there is no database file at {path}."),
            Self::DatabaseOpenFailed { path, .. } => {
                format!("the database at {path} could not be opened to snapshot it.")
            }
            Self::BackupEmpty(path) => format!("{path} was written but is empty."),
            Self::BackupNotADatabase(path) => {
                format!("{path} was written but is not a valid SQLite database.")
            }
            Self::UnsupportedAdapter(adapter) => {
                format!("the automatic backup does not support {adapter}.")
            }
            Self::NoDatabaseConfigured => {
                "the backup step failed with :no_database_configured.".to_owned()
            }
            Self::InvalidDatabasePath(path) => {
                format!("the backup step failed with invalid_database_path {path}.")
            }
            Self::VacuumFailed(message) => format!("the backup step failed with {message}."),
            Self::BackupVerifyFailed { path, reason } => {
                format!("the backup at {path} could not be verified: {reason}.")
            }
            Self::Database(message) => format!("the database could not be read: {message}."),
        }
    }
}

/// Options for [`backup_before_migrations`], mirroring Elixir's test seams.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BackupOptions {
    pub pending_migrations: Option<bool>,
    pub schema: Option<bool>,
}

fn db_message(err: &impl std::fmt::Display) -> BackupError {
    BackupError::Database(err.to_string())
}

async fn table_exists(db: &Db, table: &str) -> Result<bool, BackupError> {
    let conn = db.conn();
    let sql = match db.backend() {
        Backend::Sqlite => {
            format!("SELECT name FROM sqlite_master WHERE type = 'table' AND name = '{table}'")
        }
        Backend::Postgres => format!(
            "SELECT CAST(table_name AS TEXT) FROM information_schema.tables \
             WHERE table_schema = current_schema() AND table_name = '{table}'"
        ),
    };
    let rows = conn
        .query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .map_err(|e| db_message(&DbError::Query(e)))?;
    Ok(!rows.is_empty())
}

async fn count_rows(db: &Db, table: &str) -> Result<i64, BackupError> {
    let conn = db.conn();
    let row = conn
        .query_one_raw(Statement::from_string(
            conn.get_database_backend(),
            format!("SELECT COUNT(*) FROM {table}"),
        ))
        .await
        .map_err(|e| db_message(&DbError::Query(e)))?
        .ok_or_else(|| BackupError::Database(format!("no count row for {table}")))?;
    row.try_get_by_index::<i64>(0)
        .map_err(|e| db_message(&DbError::Query(e)))
}

/// Whether at least one migration has been applied (`schema?/0`).
pub async fn schema_exists(db: &Db) -> Result<bool, BackupError> {
    for table in ["schema_migrations", "mydia_migrations"] {
        if table_exists(db, table).await? && count_rows(db, table).await? > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether any migration in `migrations` is still pending (`pending_migrations?/0`).
///
/// A database without the `mydia_migrations` ledger is pending whatever
/// `migrations` holds: it is empty (and the schema check then skips the
/// backup) or not yet adopted, so adopting it will write to it. Otherwise the
/// feature migrations the ledger has not recorded are pending.
pub async fn pending_migrations(db: &Db, migrations: &[Migration]) -> Result<bool, BackupError> {
    if !table_exists(db, "mydia_migrations").await? {
        return Ok(true);
    }
    if migrations.is_empty() {
        return Ok(false);
    }
    let conn = db.conn();
    let rows = conn
        .query_all_raw(Statement::from_string(
            conn.get_database_backend(),
            "SELECT name FROM mydia_migrations",
        ))
        .await
        .map_err(|e| db_message(&DbError::Query(e)))?;
    let mut recorded: HashSet<String> = HashSet::new();
    for row in rows {
        recorded.insert(
            row.try_get_by_index::<String>(0)
                .map_err(|e| db_message(&DbError::Query(e)))?,
        );
    }
    Ok(migrations
        .iter()
        .any(|migration| !recorded.contains(&migration.name)))
}

/// `backup_before_migrations/1`: decides whether a backup is due and takes it.
pub async fn backup_before_migrations<S: BuildHasher>(
    db: &Db,
    db_path: Option<&str>,
    env: &HashMap<String, String, S>,
    migrations: &[Migration],
    opts: BackupOptions,
) -> Result<BackupOutcome, BackupError> {
    if skip_backups(env) {
        tracing::info!(
            "SKIP_BACKUPS is set, so no pre-migration database backup will be taken. Back up before upgrading: {DOCS_URL}"
        );
        return Ok(BackupOutcome::Skipped);
    }
    let pending = match opts.pending_migrations {
        Some(pending) => pending,
        None => pending_migrations(db, migrations).await?,
    };
    if !pending {
        tracing::info!("No pending migrations detected, skipping backup");
        if db.backend() == Backend::Sqlite
            && let Some(path) = db_path.filter(|path| !path.is_empty() && *path != ":memory:")
        {
            cleanup_old_backups(path, &Cleanup::NothingPending);
        }
        return Ok(BackupOutcome::NoMigrations);
    }
    let schema = match opts.schema {
        Some(schema) => schema,
        None => schema_exists(db).await?,
    };
    if !schema {
        tracing::info!("Database has no applied migrations yet, so there is nothing to back up");
        return Ok(BackupOutcome::NoSchema);
    }
    match db.backend() {
        Backend::Sqlite => create_backup(db, db_path).await,
        Backend::Postgres => {
            warn_no_postgres_backup();
            Ok(BackupOutcome::UnsupportedAdapter)
        }
    }
}

/// Boot path (`Mydia.Release.MigrationBackup`): runs the backup and logs a
/// failure loudly, never preventing startup.
pub async fn boot_backup<S: BuildHasher>(
    db: &Db,
    db_path: Option<&str>,
    env: &HashMap<String, String, S>,
    migrations: &[Migration],
) {
    match backup_before_migrations(db, db_path, env, migrations, BackupOptions::default()).await {
        Ok(_) => {}
        Err(error) => log_failure(&error),
    }
}

/// The `MigrationBackup.log_failure/1` message.
pub fn failure_message(error: &BackupError) -> String {
    format!(
        "THE PRE-MIGRATION DATABASE BACKUP FAILED: {}\n\n\
         Mydia is continuing to start and WILL apply pending migrations without a\n\
         backup. If a migration goes wrong there is no automatic snapshot to restore\n\
         from.\n\n\
         Stop Mydia now if you want to take one by hand first.\n\n\
         {DOCS_URL}\n\n\
         ({error:?})",
        error.explain()
    )
}

fn log_failure(error: &BackupError) {
    tracing::error!("{}", failure_message(error));
}

fn warn_no_postgres_backup() {
    tracing::warn!(
        "Pending database migrations are about to run and NO BACKUP WAS TAKEN.\n\n\
         Mydia's automatic pre-migration backup snapshots the SQLite database with\n\
         VACUUM INTO, which has no PostgreSQL equivalent, and Mydia will not shell out\n\
         to pg_dump because it is not guaranteed to be installed alongside the server.\n\n\
         Back up your database before every upgrade:\n\n\
         \x20   pg_dump -h HOST -U USER DBNAME > mydia_backup.sql\n\n\
         If you have not, stop Mydia now and take one before it finishes starting.\n\
         {DOCS_URL}"
    );
}

/// `create_backup/0`: a timestamped `VACUUM INTO` snapshot of the SQLite
/// database, its verification, and cleanup of old backups.
///
/// Until this server has adopted an Elixir database, the name also says how many
/// Elixir migrations it had, and the new backup only replaces those of the same
/// state. Upgrading commits step by step, so when a step keeps failing the first
/// backup is the only one of the original, and every start takes another. There
/// are at most as many states as steps.
///
/// Once the database is adopted, these count as backups like any other, except
/// that the one with the fewest migrations stays as long as a migration is
/// pending: one that keeps failing must not push it out either. A start with
/// nothing pending ends that ([`backup_before_migrations`]).
pub async fn create_backup(db: &Db, db_path: Option<&str>) -> Result<BackupOutcome, BackupError> {
    let result = create_backup_inner(db, db_path).await;
    if let Err(error) = &result {
        tracing::error!("Failed to create database backup: {error:?}");
    }
    result
}

async fn create_backup_inner(db: &Db, db_path: Option<&str>) -> Result<BackupOutcome, BackupError> {
    if db.backend() != Backend::Sqlite {
        return Err(BackupError::UnsupportedAdapter(
            match db.backend() {
                Backend::Sqlite => "SQLite",
                Backend::Postgres => "PostgreSQL",
            }
            .to_owned(),
        ));
    }
    let db_path = db_path.ok_or(BackupError::NoDatabaseConfigured)?;
    if db_path.is_empty() || db_path == ":memory:" {
        return Err(BackupError::InvalidDatabasePath(db_path.to_owned()));
    }
    if !Path::new(db_path).exists() {
        return Err(BackupError::DatabaseNotFound(db_path.to_owned()));
    }
    let backup_path = generate_backup_path(db_path);
    remove_partial_backups(db_path);
    let partial = backup_path.with_extension(format!("{}{PARTIAL}", Uuid::new_v4()));
    let result = write_backup(db, db_path, &partial, &backup_path).await;
    if result.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    let (backup_path, cleanup) = result?;
    let backup = backup_path.to_string_lossy().into_owned();
    tracing::info!("Created database backup: {backup}");
    cleanup_old_backups(db_path, &cleanup);
    Ok(BackupOutcome::BackedUp(backup))
}

/// Ends the name of a backup that is being written, which no pattern for
/// backups matches.
const PARTIAL: &str = ".partial";

/// Nothing writes for this long without touching the file.
const ABANDONED: Duration = Duration::from_hours(1);

/// Deletes what a process that stopped while it wrote a backup left behind.
/// Another one may be writing right now.
fn remove_partial_backups(db_path: &str) {
    let abandoned = |path: &Path| {
        let modified = std::fs::metadata(path).and_then(|file| file.modified());
        modified.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > ABANDONED))
    };
    // Only at the end: the database itself may be called `x.partial.db`.
    let partial = |name: &str| {
        let name = name.strip_suffix("-journal").unwrap_or(name);
        name.ends_with(PARTIAL)
    };
    for path in files_beside(db_path, partial) {
        if abandoned(&path) {
            remove_backup(&path);
        }
    }
}

/// What the snapshot at `path` says about its database, read without leaving a
/// file beside it: the end of its name when it is not adopted yet.
async fn elixir_state_suffix(path: &Path) -> Result<Option<String>, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .immutable(true);
    let mut snapshot = options.connect().await?;
    let suffix = read_state(&mut snapshot).await;
    // Windows does not rename an open file.
    snapshot.close().await?;
    suffix
}

async fn read_state(snapshot: &mut SqliteConnection) -> Result<Option<String>, sqlx::Error> {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' \
         AND name IN ('mydia_migrations', 'schema_migrations')",
    )
    .fetch_all(&mut *snapshot)
    .await?;
    if tables != ["schema_migrations"] {
        return Ok(None);
    }
    let applied: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM schema_migrations")
        .fetch_one(snapshot)
        .await?;
    Ok(Some(format!("_elixir{applied}")))
}

fn split_db_path(db_path: &str) -> (&Path, String) {
    let path = Path::new(db_path);
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty());
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let basename = file_name.strip_suffix(".db").unwrap_or(&file_name);
    (dir.unwrap_or_else(|| Path::new("")), basename.to_owned())
}

fn generate_backup_path(db_path: &str) -> PathBuf {
    let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
    let (dir, basename) = split_db_path(db_path);
    dir.join(format!("{basename}_backup_{timestamp}.db"))
}

/// Writes the snapshot to `partial`, and names it after what is in it: another
/// process may upgrade the database until the snapshot is taken. `backup_path`
/// is the name without a state, also for errors: `partial` does not stay.
async fn write_backup(
    db: &Db,
    db_path: &str,
    partial: &Path,
    backup_path: &Path,
) -> Result<(PathBuf, Cleanup), BackupError> {
    let escaped = partial.to_string_lossy().replace('\'', "''");
    let sql = format!("VACUUM INTO '{escaped}'");
    let conn = db.conn();
    conn.execute_unprepared(&sql)
        .await
        .map_err(|err| classify_vacuum(&err.to_string(), db_path, backup_path))?;
    verify_backup(partial, backup_path)?;
    let failed = |reason: String| BackupError::BackupVerifyFailed {
        path: backup_path.to_string_lossy().into_owned(),
        reason,
    };
    let state = elixir_state_suffix(partial)
        .await
        .map_err(|error| failed(error.to_string()))?;
    let (path, cleanup) = match state {
        Some(state) => {
            let name = backup_path.file_stem().unwrap_or_default();
            let name = format!("{}{state}.db", name.to_string_lossy());
            (backup_path.with_file_name(name), Cleanup::Unadopted(state))
        }
        None => (backup_path.to_owned(), Cleanup::Pending),
    };
    if path.exists() {
        tracing::info!(
            "Database backup for this timestamp already exists: {}",
            path.display()
        );
        verify_backup(&path, &path)?;
        remove_backup(partial);
    } else {
        std::fs::rename(partial, &path).map_err(|error| failed(error.to_string()))?;
    }
    Ok((path, cleanup))
}

fn classify_vacuum(message: &str, db_path: &str, backup_path: &Path) -> BackupError {
    let backup = backup_path.to_string_lossy().into_owned();
    if message.contains("output file already exists") {
        BackupError::BackupAlreadyExists(backup)
    } else if message.contains("disk is full") || message.contains("database or disk is full") {
        BackupError::DiskFull(backup)
    } else if message.contains("unable to open database") || message.contains("readonly") {
        BackupError::BackupPathUnwritable {
            path: backup,
            message: message.to_owned(),
        }
    } else if message.contains("not a database") || message.contains("file is encrypted") {
        BackupError::SourceNotADatabase(db_path.to_owned())
    } else {
        BackupError::VacuumFailed(message.to_owned())
    }
}

/// `named` is what an error calls the file.
fn verify_backup(backup_path: &Path, named: &Path) -> Result<(), BackupError> {
    let path = named.to_string_lossy().into_owned();
    let mut file = match std::fs::File::open(backup_path) {
        Ok(file) => file,
        Err(error) => {
            return Err(BackupError::BackupVerifyFailed {
                path,
                reason: error.to_string(),
            });
        }
    };
    let mut header = [0u8; 16];
    let read = match file.read(&mut header) {
        Ok(read) => read,
        Err(error) => {
            return Err(BackupError::BackupVerifyFailed {
                path,
                reason: error.to_string(),
            });
        }
    };
    if read == 0 {
        return Err(BackupError::BackupEmpty(path));
    }
    if read < SQLITE_HEADER.len() || &header[..read.min(SQLITE_HEADER.len())] != SQLITE_HEADER {
        return Err(BackupError::BackupNotADatabase(path));
    }
    Ok(())
}

/// Which backups to delete.
enum Cleanup {
    /// All but the newest whose names end in this state.
    Unadopted(String),
    /// All but the newest [`MAX_BACKUPS`] and the original Elixir database.
    Pending,
    /// All but the newest [`MAX_BACKUPS`].
    NothingPending,
}

/// The number of Elixir migrations in the name of a backup, if it has one.
fn elixir_migrations(backup: &Path) -> Option<u64> {
    let (_, applied) = backup.file_stem()?.to_str()?.rsplit_once("_elixir")?;
    applied.parse().ok()
}

fn cleanup_old_backups(db_path: &str, cleanup: &Cleanup) {
    let (suffix, kept) = match cleanup {
        Cleanup::Unadopted(state) => (format!("{state}.db"), 1),
        Cleanup::Pending | Cleanup::NothingPending => (".db".to_owned(), MAX_BACKUPS),
    };
    let mut backups = files_beside(db_path, |name| name.ends_with(&suffix));
    backups.sort();
    backups.reverse();
    if matches!(cleanup, Cleanup::Pending) {
        // The newest of those with the fewest migrations.
        let states = backups.iter().enumerate();
        let original = states
            .filter_map(|(at, path)| Some((elixir_migrations(path)?, at)))
            .min();
        if let Some((_, at)) = original {
            backups.remove(at);
        }
    }
    for old_backup in backups.into_iter().skip(kept) {
        remove_backup(&old_backup);
    }
}

/// The files beside the database whose names start as its backups' do and pass
/// `filter`.
fn files_beside(db_path: &str, filter: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let (dir, basename) = split_db_path(db_path);
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let prefix = format!("{basename}_backup_");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix) && filter(name))
        })
        .collect()
}

fn remove_backup(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => tracing::info!("Cleaned up old backup: {}", path.display()),
        Err(error) => tracing::warn!("Failed to remove old backup {}: {error:?}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    use crate::harness::{TestDb, backends};

    fn pending_migration(name: &str) -> Migration {
        struct Noop;
        impl sea_orm_migration::MigrationName for Noop {
            fn name(&self) -> &'static str {
                "noop"
            }
        }
        #[sea_orm_migration::async_trait::async_trait]
        impl sea_orm_migration::MigrationTrait for Noop {
            async fn up(&self, _: &sea_orm_migration::SchemaManager) -> Result<(), sea_orm::DbErr> {
                Ok(())
            }
        }
        Migration {
            name: name.to_owned(),
            migration: Box::new(Noop),
        }
    }

    #[test]
    fn setting_boolean_and_skip_backups_match_elixir() {
        for truthy in ["true", "1", "yes", "on"] {
            assert!(parse_setting_boolean(Some(truthy)), "{truthy}");
        }
        for falsy in [
            None,
            Some("false"),
            Some("0"),
            Some("TRUE"),
            Some("no"),
            Some(""),
        ] {
            assert!(!parse_setting_boolean(falsy), "{falsy:?}");
        }
        let env = HashMap::from([("SKIP_BACKUPS".to_owned(), "yes".to_owned())]);
        assert!(skip_backups(&env));
        assert!(!skip_backups(&HashMap::new()));
    }

    #[tokio::test]
    async fn skip_no_schema_and_no_migrations() {
        let db = TestDb::empty(Backend::Sqlite).await;
        let path = crate::location(db.url());
        let env = HashMap::from([("SKIP_BACKUPS".to_owned(), "true".to_owned())]);
        assert_eq!(
            backup_before_migrations(db.db(), Some(&path), &env, &[], BackupOptions::default())
                .await
                .unwrap(),
            BackupOutcome::Skipped
        );

        let db = TestDb::empty(Backend::Sqlite).await;
        let path = crate::location(db.url());
        assert_eq!(
            backup_before_migrations(
                db.db(),
                Some(&path),
                &HashMap::new(),
                &[],
                BackupOptions::default()
            )
            .await
            .unwrap(),
            BackupOutcome::NoSchema
        );

        let db = TestDb::migrated(Backend::Sqlite).await;
        let path = crate::location(db.url());
        assert_eq!(
            backup_before_migrations(
                db.db(),
                Some(&path),
                &HashMap::new(),
                &[],
                BackupOptions::default()
            )
            .await
            .unwrap(),
            BackupOutcome::NoMigrations
        );
    }

    #[tokio::test]
    async fn an_unadopted_database_counts_as_pending() {
        for backend in backends() {
            let db = TestDb::empty(backend).await;
            db.db()
                .conn()
                .execute_unprepared(crate::migrate::baseline_sql(backend))
                .await
                .unwrap();
            assert!(
                pending_migrations(db.db(), &[]).await.unwrap(),
                "{backend:?}"
            );

            if backend == Backend::Sqlite {
                let path = crate::location(db.url());
                boot_backup(db.db(), Some(&path), &HashMap::new(), &[]).await;
                let backups = std::fs::read_dir(Path::new(&path).parent().unwrap())
                    .unwrap()
                    .filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().starts_with("test_backup_"))
                    .count();
                assert_eq!(backups, 1);
            }
        }
    }

    #[tokio::test]
    async fn an_unadopted_database_only_replaces_backups_of_its_state() {
        let db = TestDb::empty(Backend::Sqlite).await;
        let conn = db.db().conn();
        conn.execute_unprepared(crate::migrate::baseline_sql(Backend::Sqlite))
            .await
            .unwrap();
        let applied = count_rows(db.db(), "schema_migrations").await.unwrap();
        let path = crate::location(db.url());
        let dir = Path::new(&path).parent().unwrap();
        let mut kept: Vec<String> = (0..12)
            .map(|n| format!("test_backup_20250601_1200{n:02}.db"))
            .collect();
        kept.push(format!("test_backup_20250601_120100_elixir1{applied}.db"));
        kept.push("test_backup_20250601_120101_elixir1.db".to_owned());
        let replaced = format!("test_backup_20250601_120102_elixir{applied}.db");
        for name in kept.iter().chain([&replaced]) {
            std::fs::write(dir.join(name), SQLITE_HEADER).unwrap();
        }

        let outcome = create_backup(db.db(), Some(&path)).await.unwrap();

        let BackupOutcome::BackedUp(backup) = outcome else {
            panic!("expected a backup, got {outcome:?}");
        };
        assert!(
            backup.ends_with(&format!("_elixir{applied}.db")),
            "{backup}"
        );
        assert!(Path::new(&backup).exists());
        assert!(!dir.join(replaced).exists());
        for name in &kept {
            assert!(dir.join(name).exists(), "{name}");
        }

        // Adopted: ten, and the one with the fewest migrations until nothing is
        // pending. It is not the oldest here.
        crate::migrate(db.db(), Vec::new()).await.unwrap();
        for name in &kept[..12] {
            let newer = name.replace("_2025", "_2098");
            std::fs::rename(dir.join(name), dir.join(newer)).unwrap();
        }
        let original = dir.join("test_backup_20250601_120101_elixir1.db");
        for (pending, left) in [(true, MAX_BACKUPS + 1), (false, MAX_BACKUPS)] {
            let opts = BackupOptions {
                pending_migrations: Some(pending),
                schema: Some(true),
            };
            backup_before_migrations(db.db(), Some(&path), &HashMap::new(), &[], opts)
                .await
                .unwrap();
            assert_eq!(original.exists(), pending);
            let backups = std::fs::read_dir(dir)
                .unwrap()
                .filter_map(Result::ok)
                .filter(|e| e.file_name().to_string_lossy().starts_with("test_backup_"))
                .count();
            assert_eq!(backups, left);
        }
    }

    /// The names of the files beside the database that are not its own.
    fn beside(path: &str) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(Path::new(path).parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| !["test.db", "test.db-wal", "test.db-shm"].contains(&name.as_str()))
            .collect();
        names.sort();
        names
    }

    async fn unadopted() -> (TestDb, String) {
        let db = TestDb::empty(Backend::Sqlite).await;
        db.db()
            .conn()
            .execute_unprepared(crate::migrate::baseline_sql(Backend::Sqlite))
            .await
            .unwrap();
        let path = crate::location(db.url());
        (db, path)
    }

    /// Another process may commit a step at any moment while the backup is
    /// taken. The one connection goes to whoever asked first, so `reads` moves
    /// that moment from before the backup's first query to after its last.
    #[tokio::test]
    async fn a_backup_is_named_after_what_is_in_it() {
        let (mut early, mut late) = (0, 0);
        for reads in 0..10 {
            let (db, path) = unadopted().await;
            let applied = count_rows(db.db(), "schema_migrations").await.unwrap();
            let original = format!("test_backup_20250601_120000_elixir{applied}.db");
            let dir = Path::new(&path).parent().unwrap();
            std::fs::write(dir.join(&original), SQLITE_HEADER).unwrap();
            let shared = crate::connect(&crate::DbConfig {
                url: db.url().to_owned(),
                pool_size: 1,
            })
            .await
            .unwrap();
            let step = async {
                for _ in 0..reads {
                    shared.conn().execute_unprepared("SELECT 1").await.unwrap();
                }
                let step = "INSERT INTO schema_migrations VALUES (20990101000000, '2099-01-01')";
                shared.conn().execute_unprepared(step).await.unwrap();
            };
            let env = HashMap::new();
            let backup =
                backup_before_migrations(&shared, Some(&path), &env, &[], BackupOptions::default());

            let ((), outcome) = tokio::join!(step, backup);

            let BackupOutcome::BackedUp(backup) = outcome.unwrap() else {
                panic!("expected a backup");
            };
            let snapshot = crate::connect(&crate::DbConfig {
                url: format!("sqlite://{backup}"),
                pool_size: 1,
            })
            .await
            .unwrap();
            let held = count_rows(&snapshot, "schema_migrations").await.unwrap();
            assert!(
                backup.ends_with(&format!("_elixir{held}.db")),
                "{reads}: {backup} holds {held}"
            );
            assert_eq!(dir.join(&original).exists(), held > applied, "{reads}");
            if held > applied {
                early += 1;
            } else {
                late += 1;
            }
        }
        assert!(early > 0 && late > 0, "{early} {late}");
    }

    #[tokio::test]
    async fn only_the_backup_stays_beside_the_database() {
        let (db, path) = unadopted().await;
        let dir = Path::new(&path).parent().unwrap();
        let old = std::time::SystemTime::now() - 2 * ABANDONED;
        for (name, modified) in [
            ("test_backup_20250601_120000.a.partial", Some(old)),
            ("test_backup_20250601_120000.a.partial-journal", Some(old)),
            // Another process may be writing it.
            ("test_backup_20250601_120001.b.partial", None),
        ] {
            let file = std::fs::File::create(dir.join(name)).unwrap();
            if let Some(at) = modified {
                file.set_modified(at).unwrap();
            }
        }
        let outcome = create_backup(db.db(), Some(&path)).await.unwrap();
        let BackupOutcome::BackedUp(backup) = outcome else {
            panic!("expected a backup, got {outcome:?}");
        };
        let backup = Path::new(&backup).file_name().unwrap().to_string_lossy();
        assert_eq!(
            beside(&path),
            ["test_backup_20250601_120001.b.partial", &backup]
        );
    }

    #[test]
    fn a_database_named_like_a_partial_file_keeps_its_backups() {
        let dir = tempfile::tempdir().unwrap();
        let old = std::time::SystemTime::now() - 2 * ABANDONED;
        let backup = "mydia.partial_backup_20250601_120000_elixir1.db";
        let leftover = "mydia.partial_backup_20250601_120000.a.partial";
        for name in [backup, leftover] {
            let file = std::fs::File::create(dir.path().join(name)).unwrap();
            file.set_modified(old).unwrap();
        }
        remove_partial_backups(&dir.path().join("mydia.partial.db").to_string_lossy());
        assert!(dir.path().join(backup).exists());
        assert!(!dir.path().join(leftover).exists());
    }

    #[tokio::test]
    async fn an_existing_backup_is_kept() {
        let (db, path) = unadopted().await;
        let named = generate_backup_path(&path);
        let partial = named.with_extension("a.partial");
        let (written, _) = write_backup(db.db(), &path, &partial, &named)
            .await
            .unwrap();
        let first = std::fs::read(&written).unwrap();
        // Of the same second and with as many migrations, but another content.
        let change = "CREATE TABLE later (id INTEGER)";
        db.db().conn().execute_unprepared(change).await.unwrap();
        let (again, _) = write_backup(db.db(), &path, &partial, &named)
            .await
            .unwrap();
        assert_eq!(again, written);
        assert_eq!(std::fs::read(&written).unwrap(), first);
        assert_eq!(beside(&path).len(), 1);
    }

    #[tokio::test]
    async fn a_backup_that_cannot_be_written_names_the_backup() {
        let (db, path) = unadopted().await;
        let named = Path::new(&path).with_file_name("missing/test_backup_1.db");
        let partial = named.with_extension("a.partial");
        let result = write_backup(db.db(), &path, &partial, &named).await;
        let Err(error) = result else {
            panic!("the folder does not exist");
        };
        assert!(matches!(error, BackupError::BackupPathUnwritable { .. }));
        assert!(error.explain().contains("test_backup_1.db"));
        assert!(!error.explain().contains("partial"));
    }

    #[tokio::test]
    async fn creates_and_verifies_a_timestamped_sqlite_backup() {
        let db = TestDb::migrated(Backend::Sqlite).await;
        let path = crate::location(db.url());
        let pending = [pending_migration("20270101000000_add_something")];

        let outcome = backup_before_migrations(
            db.db(),
            Some(&path),
            &HashMap::new(),
            &pending,
            BackupOptions::default(),
        )
        .await
        .unwrap();
        let BackupOutcome::BackedUp(backup) = outcome else {
            panic!("expected a backup, got {outcome:?}");
        };
        let backup_path = Path::new(&backup);
        assert!(backup_path.exists());
        let header = std::fs::read(backup_path).unwrap();
        assert_eq!(&header[..16], SQLITE_HEADER);
        let name = backup_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with("test_backup_"), "{name}");
        assert!(name.ends_with(".db"), "{name}");

        // Cleanup keeps the newest 10 backups.
        let dir = backup_path.parent().unwrap();
        for i in 0..12 {
            std::fs::write(
                dir.join(format!("test_backup_20190101_0000{i:02}.db")),
                SQLITE_HEADER,
            )
            .unwrap();
        }
        let again = backup_before_migrations(
            db.db(),
            Some(&path),
            &HashMap::new(),
            &pending,
            BackupOptions::default(),
        )
        .await
        .unwrap();
        assert!(matches!(again, BackupOutcome::BackedUp(_)));
        let remaining: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("test_backup_") && name.ends_with(".db"))
            .collect();
        assert!(remaining.len() <= MAX_BACKUPS, "{remaining:?}");
    }

    #[tokio::test]
    async fn a_postgres_adapter_is_reported_unsupported() {
        assert_eq!(
            BackupError::UnsupportedAdapter("PostgreSQL".to_owned()).explain(),
            "the automatic backup does not support PostgreSQL."
        );
        assert_eq!(
            BackupError::DiskFull("/x.db".to_owned()).explain(),
            "there was not enough free space to write /x.db. Free some disk beside the database and restart."
        );
        let message = failure_message(&BackupError::DatabaseNotFound("/x.db".to_owned()));
        assert!(message.starts_with("THE PRE-MIGRATION DATABASE BACKUP FAILED:"));
        assert!(message.contains("WILL apply pending migrations without a"));
        assert!(message.contains("there is no database file at /x.db."));
        assert!(message.contains("https://docs.mydia.dev/latest/using/how-to/backup-restore/"));
    }
}
