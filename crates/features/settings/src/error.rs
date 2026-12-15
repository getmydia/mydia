//! The `settings` slice's error type.

use mydia_config::ConfigError;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;

/// Errors from the `settings` service API.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// Not a registered setting (Elixir `Schema.Paths` wording).
    #[error("{key}: unknown configuration key")]
    UnknownKey { key: String },
    /// A shown-only setting (`database.*`); `env` is the variable that sets it.
    #[error("{key}: set via the {env} environment variable, not the database")]
    ReadOnly { key: String, env: &'static str },
    /// An environment variable currently sets this key, and it wins.
    #[error("{key}: set via the {env} environment variable, not the database")]
    EnvControlled { key: String, env: &'static str },
    /// The value does not parse for the setting's kind; `reason` names the key.
    #[error("{reason}")]
    InvalidValue { key: String, reason: String },
    /// No stored row to remove.
    #[error("No database override exists for this setting")]
    NoOverride,
    /// No such invalid row.
    #[error("no such invalid setting")]
    InvalidRowNotFound,
    /// The row was written but the configuration did not reload.
    #[error("configuration reload failed: {0}")]
    Reload(#[from] ConfigError),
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
            SettingsError::UnknownKey { .. }
            | SettingsError::ReadOnly { .. }
            | SettingsError::EnvControlled { .. }
            | SettingsError::InvalidValue { .. } => ErrorKind::Invalid,
            SettingsError::NoOverride | SettingsError::InvalidRowNotFound => ErrorKind::NotFound,
            SettingsError::Reload(_) => ErrorKind::Internal,
            SettingsError::Db(err) => err.kind(),
        }
    }
}
