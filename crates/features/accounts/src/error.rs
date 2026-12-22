//! The `accounts` slice's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;

/// Errors from the `accounts` service API. Later tasks add variants.
#[derive(Debug, thiserror::Error)]
pub enum AccountsError {
    /// A password or API key could not be hashed (RNG or parameter failure).
    #[error("could not hash credential: {0}")]
    Hash(String),
    /// Input failed validation. `message` is the Elixir changeset message
    /// (or the Elixir flash text) for `field`.
    ///
    /// An empty `field` means `message` is a whole sentence (an Elixir flash
    /// text) and is shown without a field name.
    #[error("{}{message}", if field.is_empty() { String::new() } else { format!("{field} ") })]
    Invalid { field: String, message: String },
    /// The request conflicts with stored state (setup already done, a user
    /// other rows still reference).
    #[error("{0}")]
    Conflict(String),
    /// The user (or other row) does not exist.
    #[error("not found")]
    NotFound,
    /// The actor may not do this.
    #[error("forbidden")]
    Forbidden,
    /// A file could not be stored.
    #[error("could not store the file: {0}")]
    Io(#[from] std::io::Error),
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// A lookup in the `settings` slice failed.
    #[error(transparent)]
    Settings(#[from] mydia_settings::SettingsError),
}

impl AccountsError {
    pub(crate) fn invalid(field: &str, message: impl Into<String>) -> Self {
        AccountsError::Invalid {
            field: field.to_owned(),
            message: message.into(),
        }
    }
}

impl From<sea_orm::DbErr> for AccountsError {
    fn from(err: sea_orm::DbErr) -> Self {
        AccountsError::Db(DbError::Query(err))
    }
}

impl Classify for AccountsError {
    fn kind(&self) -> ErrorKind {
        match self {
            AccountsError::Hash(_) | AccountsError::Io(_) => ErrorKind::Internal,
            AccountsError::Invalid { .. } => ErrorKind::Invalid,
            AccountsError::Conflict(_) => ErrorKind::Conflict,
            AccountsError::NotFound => ErrorKind::NotFound,
            AccountsError::Forbidden => ErrorKind::Forbidden,
            AccountsError::Db(err) => err.kind(),
            AccountsError::Settings(err) => err.kind(),
        }
    }
}
