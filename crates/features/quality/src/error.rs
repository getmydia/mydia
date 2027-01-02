//! The `quality` slice's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;

/// Errors from the `quality` service API.
#[derive(Debug, thiserror::Error)]
pub enum QualityError {
    /// No quality profile matched the requested id or name.
    #[error("Quality profile not found")]
    ProfileNotFound,
    /// No curated preset has the requested id.
    #[error("Preset not found")]
    PresetNotFound,
    /// No custom format matched the requested id or slug.
    #[error("Custom format not found")]
    FormatNotFound,
    /// Attempted to delete a profile that is still assigned to media items or files.
    #[error("Quality profile is in use by {count} media item(s)")]
    ProfileInUse { count: u64 },
    /// Attempted to delete a built-in custom format directly.
    #[error("Built-in formats cannot be deleted. Reset instead.")]
    BuiltinCannotDelete,
    /// Validation failure on an input field (or whole-sentence error when `field` is empty).
    #[error("{}{message}", if field.is_empty() { String::new() } else { format!("{field} ") })]
    Invalid { field: String, message: String },
    /// Uniqueness conflict (e.g. duplicate profile name or format slug).
    #[error("{0}")]
    Conflict(String),
    /// A cross-slice usage hook failed.
    #[error("quality profile usage check: {0}")]
    UsageHook(String),
    /// Another slice could not read or store something for the quality guide.
    #[error("quality guide: {0}")]
    GuideHook(String),
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl QualityError {
    /// Builds a validation error for `field` (or empty `field` for a whole sentence).
    pub(crate) fn invalid(field: &str, message: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.to_owned(),
            message: message.into(),
        }
    }
}

impl From<sea_orm::DbErr> for QualityError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(err))
    }
}

impl Classify for QualityError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::ProfileNotFound | Self::PresetNotFound | Self::FormatNotFound => {
                ErrorKind::NotFound
            }
            Self::ProfileInUse { .. } | Self::Conflict(_) => ErrorKind::Conflict,
            Self::BuiltinCannotDelete | Self::Invalid { .. } => ErrorKind::Invalid,
            Self::UsageHook(_) | Self::GuideHook(_) => ErrorKind::Internal,
            Self::Db(err) => err.kind(),
        }
    }
}
