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
    /// A library path failed validation. `message` is the Elixir changeset
    /// message for `field`; an empty `field` means `message` is a whole
    /// sentence (an Elixir flash text) shown without a field name.
    #[error("{}{message}", if field.is_empty() { String::new() } else { format!("{field} ") })]
    Invalid { field: String, message: String },
    /// No library path has this id.
    #[error("library path not found")]
    LibraryPathNotFound,
    /// The row was written but the configuration did not reload.
    #[error("configuration reload failed: {0}")]
    Reload(#[from] ConfigError),
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
    /// A lookup in the `library` slice failed.
    #[error(transparent)]
    Library(#[from] mydia_library::LibraryError),
}

impl SettingsError {
    pub(crate) fn invalid(field: &str, message: impl Into<String>) -> Self {
        SettingsError::Invalid {
            field: field.to_owned(),
            message: message.into(),
        }
    }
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
            | SettingsError::InvalidValue { .. }
            | SettingsError::Invalid { .. } => ErrorKind::Invalid,
            SettingsError::NoOverride
            | SettingsError::InvalidRowNotFound
            | SettingsError::LibraryPathNotFound => ErrorKind::NotFound,
            SettingsError::Reload(_) => ErrorKind::Internal,
            SettingsError::Db(err) => err.kind(),
            SettingsError::Library(err) => err.kind(),
        }
    }
}
