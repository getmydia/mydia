//! The database kernel's error type.

use mydia_core::error::{Classify, ErrorKind};
use sea_orm::{DbErr, SqlErr};

/// Errors raised by `mydia-db`.
///
/// Messages never include the connection URL, which may carry a password.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The URL's scheme names no supported backend (`sqlite:`, `postgres:`, `postgresql:`).
    #[error("unsupported database URL scheme {scheme:?}; expected sqlite, postgres or postgresql")]
    UnsupportedUrl { scheme: String },
    /// The pool could not be created or the first connection failed.
    #[error("could not connect to the database: {0}")]
    Connect(DbErr),
    /// A statement, `BEGIN`, `COMMIT` or `ROLLBACK` failed.
    #[error(transparent)]
    Query(#[from] DbErr),
}

impl Classify for DbError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::UnsupportedUrl { .. } => ErrorKind::Invalid,
            Self::Connect(_) => ErrorKind::Unavailable,
            Self::Query(DbErr::RecordNotFound(_)) => ErrorKind::NotFound,
            Self::Query(err) => match err.sql_err() {
                Some(SqlErr::UniqueConstraintViolation(_)) => ErrorKind::Conflict,
                Some(SqlErr::ForeignKeyConstraintViolation(_)) => ErrorKind::Invalid,
                _ => ErrorKind::Internal,
            },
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
            DbError::Connect(DbErr::Custom("down".into())).kind(),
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
    }
}
