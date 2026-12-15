//! The `settings` slice's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;

/// Errors from the `settings` service API. Later tasks add variants.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sea_orm::DbErr> for SettingsError {
    fn from(err: sea_orm::DbErr) -> Self {
        SettingsError::Db(DbError::Query(err))
    }
}

impl Classify for SettingsError {
    fn kind(&self) -> ErrorKind {
        match self {
            SettingsError::Db(err) => err.kind(),
        }
    }
}
