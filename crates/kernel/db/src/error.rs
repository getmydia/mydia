//! The database kernel's error type.

use mydia_core::error::{Classify, ErrorKind};
use sea_orm::sqlx::sqlite::SqliteError;
use sea_orm::{DbErr, RuntimeErr, SqlErr};

use crate::migrate::BASELINE_ELIXIR_VERSION;

/// Errors raised by `mydia-db`.
///
/// Messages never include the connection URL, which may carry a password.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The URL's scheme names no supported backend (`sqlite:`, `postgres:`, `postgresql:`).
    #[error("unsupported database URL scheme {scheme:?}; expected sqlite, postgres or postgresql")]
    UnsupportedUrl { scheme: String },
    /// The connection URL does not parse. `url` has its credentials redacted.
    #[error("cannot parse the database URL {url}: {reason}")]
    InvalidUrl { url: String, reason: String },
    /// The pool could not be created or the first connection failed. The
    /// driver's message, with the URL's credentials scrubbed.
    #[error("could not connect to the database: {0}")]
    Connect(String),
    /// A statement, `BEGIN`, `COMMIT` or `ROLLBACK` failed.
    #[error(transparent)]
    Query(#[from] DbErr),
    /// The database lacks Elixir migrations the baseline includes: it was
    /// last migrated by an Elixir mydia older than the baseline (`found <
    /// required`), or it skipped some below the baseline's latest. `found` is
    /// the highest version present; `missing` the baseline versions absent,
    /// ascending. The message lists `missing` when `found` alone does not
    /// explain the refusal.
    #[error("{}", too_old_message(*found, *required, missing))]
    ElixirSchemaTooOld {
        found: i64,
        required: i64,
        missing: Vec<i64>,
    },
    /// The database carries Elixir migrations newer than the baseline.
    #[error(
        "This database was migrated by a newer mydia (Elixir) than this mydia-rs supports: \
         it has migration(s) {} that mydia-rs does not know (mydia-rs supports up to {}). \
         Upgrade mydia-rs to a release that includes them.",
        join(unknown),
        BASELINE_ELIXIR_VERSION
    )]
    ElixirSchemaTooNew { unknown: Vec<i64> },
    /// The database is neither empty nor migrated by mydia or mydia-rs.
    #[error("refusing to use this database: {0}")]
    UnknownState(String),
    /// `mydia_migrations` records migrations this binary does not have: the
    /// database was migrated by a newer mydia-rs.
    #[error(
        "This database was migrated by a newer mydia-rs: it has migration(s) {} that this \
         binary does not know. Upgrade mydia-rs.",
        unknown.join(", ")
    )]
    UnknownMigrations { unknown: Vec<String> },
    /// Two feature migrations share a name (or one reuses the baseline's).
    #[error("duplicate migration name {name:?}")]
    DuplicateMigration { name: String },
    /// A feature migration's name is not `<14-digit UTC timestamp>_<description>`.
    #[error("migration name {name:?} must look like 20270105120000_description")]
    InvalidMigrationName { name: String },
}

fn too_old_message(found: i64, required: i64, missing: &[i64]) -> String {
    if found < required || missing.is_empty() {
        format!(
            "This database was last migrated by mydia at version {found}. Upgrade mydia (Elixir) \
             to the version that includes migration {required}, start it once, then start \
             mydia-rs."
        )
    } else {
        format!(
            "This database records mydia (Elixir) migrations up to {found} but is missing \
             migration(s) {} that mydia-rs requires. Start mydia (Elixir) at the version that \
             includes migration {required} once so it applies them, then start mydia-rs.",
            join(missing)
        )
    }
}

fn join(versions: &[i64]) -> String {
    versions
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// SQLite `SQLITE_BUSY` (5) or `SQLITE_LOCKED` (6), any extended code: the
/// database is locked by another writer.
fn is_sqlite_locked(err: &DbErr) -> bool {
    let (DbErr::Exec(RuntimeErr::SqlxError(err)) | DbErr::Query(RuntimeErr::SqlxError(err))) = err
    else {
        return false;
    };
    let sea_orm::sqlx::Error::Database(err) = &**err else {
        return false;
    };
    err.try_downcast_ref::<SqliteError>().is_some()
        && err
            .code()
            .and_then(|code| code.parse::<i32>().ok())
            .is_some_and(|code| matches!(code & 0xff, 5 | 6))
}

/// True when `err` is a foreign-key violation on either backend.
///
/// SeaORM's [`DbErr::sql_err`] recognises SQLite's `SQLITE_CONSTRAINT_FOREIGNKEY`
/// (787) but not the code SQLite raises when an `ON DELETE RESTRICT` action
/// fires, `SQLITE_CONSTRAINT_TRIGGER` (1811, message `FOREIGN KEY constraint
/// failed`); this accepts both.
pub fn is_foreign_key_violation(err: &DbErr) -> bool {
    if matches!(
        err.sql_err(),
        Some(SqlErr::ForeignKeyConstraintViolation(_))
    ) {
        return true;
    }
    let (DbErr::Exec(RuntimeErr::SqlxError(err)) | DbErr::Query(RuntimeErr::SqlxError(err))) = err
    else {
        return false;
    };
    let sea_orm::sqlx::Error::Database(err) = &**err else {
        return false;
    };
    err.try_downcast_ref::<SqliteError>().is_some()
        && err.code().as_deref() == Some("1811")
        && err.message().contains("FOREIGN KEY constraint failed")
}

impl Classify for DbError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::UnsupportedUrl { .. } | Self::InvalidUrl { .. } => ErrorKind::Invalid,
            Self::Query(DbErr::RecordNotFound(_)) => ErrorKind::NotFound,
            Self::Connect(_) | Self::Query(DbErr::ConnectionAcquire(_)) => ErrorKind::Unavailable,
            Self::Query(err) if is_sqlite_locked(err) => ErrorKind::Unavailable,
            Self::Query(err) if is_foreign_key_violation(err) => ErrorKind::Invalid,
            Self::Query(err) => match err.sql_err() {
                Some(SqlErr::UniqueConstraintViolation(_)) => ErrorKind::Conflict,
                Some(SqlErr::ForeignKeyConstraintViolation(_)) => ErrorKind::Invalid,
                _ => ErrorKind::Internal,
            },
            // The database's state conflicts with this binary; an operator
            // must upgrade one side. Retrying would not help (not Unavailable).
            Self::ElixirSchemaTooOld { .. }
            | Self::ElixirSchemaTooNew { .. }
            | Self::UnknownState(_)
            | Self::UnknownMigrations { .. } => ErrorKind::Conflict,
            // Programming errors in the migration list.
            Self::DuplicateMigration { .. } | Self::InvalidMigrationName { .. } => {
                ErrorKind::Internal
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_variants() {
        let unsupported = DbError::UnsupportedUrl {
            scheme: "mysql".into(),
        };
        assert_eq!(unsupported.kind(), ErrorKind::Invalid);
        assert_eq!(
            DbError::Connect("down".into()).kind(),
            ErrorKind::Unavailable
        );
        assert_eq!(
            DbError::Query(DbErr::RecordNotFound("x".into())).kind(),
            ErrorKind::NotFound
        );
        assert_eq!(
            DbError::Query(DbErr::Custom("x".into())).kind(),
            ErrorKind::Internal
        );
        assert_eq!(
            DbError::Query(DbErr::ConnectionAcquire(
                sea_orm::error::ConnAcquireErr::Timeout
            ))
            .kind(),
            ErrorKind::Unavailable
        );
        let too_old = DbError::ElixirSchemaTooOld {
            found: 1,
            required: 2,
            missing: vec![2],
        };
        assert_eq!(too_old.kind(), ErrorKind::Conflict);
        let too_new = DbError::ElixirSchemaTooNew {
            unknown: vec![29_991_231_000_000, 29_991_231_000_001],
        };
        assert_eq!(too_new.kind(), ErrorKind::Conflict);
        assert_eq!(
            DbError::UnknownState("x".into()).kind(),
            ErrorKind::Conflict
        );
        assert_eq!(
            DbError::DuplicateMigration { name: "x".into() }.kind(),
            ErrorKind::Internal
        );
    }

    #[test]
    fn schema_messages_name_the_versions() {
        let too_old = DbError::ElixirSchemaTooOld {
            found: 20_261_210_172_735,
            required: 20_261_213_123_300,
            missing: vec![20_261_211_000_000, 20_261_213_123_300],
        };
        assert_eq!(
            too_old.to_string(),
            "This database was last migrated by mydia at version 20261210172735. Upgrade mydia \
             (Elixir) to the version that includes migration 20261213123300, start it once, then \
             start mydia-rs."
        );
        // Missing versions below the latest: the latest alone would read as
        // "last migrated at X ... includes migration X".
        let gaps = DbError::ElixirSchemaTooOld {
            found: 20_261_213_123_300,
            required: 20_261_213_123_300,
            missing: vec![20_261_011_110_156, 20_261_210_172_735],
        };
        assert_eq!(
            gaps.to_string(),
            "This database records mydia (Elixir) migrations up to 20261213123300 but is \
             missing migration(s) 20261011110156, 20261210172735 that mydia-rs requires. Start \
             mydia (Elixir) at the version that includes migration 20261213123300 once so it \
             applies them, then start mydia-rs."
        );
        let too_new = DbError::ElixirSchemaTooNew {
            unknown: vec![29_991_231_000_000, 29_991_231_000_001],
        };
        let message = too_new.to_string();
        assert!(
            message.contains("29991231000000, 29991231000001"),
            "{message}"
        );
        assert!(
            message.contains(&BASELINE_ELIXIR_VERSION.to_string()),
            "{message}"
        );
    }
}
