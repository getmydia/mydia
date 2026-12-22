//! Errors for the `import_lists` slice.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_library::LibraryError;
use mydia_quality::QualityError;

/// Errors returned by [`crate::ImportListsService`] and its providers.
#[derive(Debug, thiserror::Error)]
pub enum ImportListsError {
    /// No import list matched the given ID.
    #[error("Import list not found")]
    NotFound,
    /// No import list item matched the given ID.
    #[error("Import list item not found")]
    ItemNotFound,
    /// No preset import list matched the given ID.
    #[error("Preset not found")]
    PresetNotFound,
    /// Input failed domain validation.
    #[error("{0}")]
    Invalid(String),
    /// A list with the same `(type, media_type)` already exists.
    #[error("{0}")]
    Conflict(String),
    /// Import Lists feature is disabled via `ENABLE_IMPORT_LISTS=false`.
    #[error("Import Lists is currently disabled")]
    Disabled,
    /// External provider request or response failed.
    #[error("{0}")]
    Provider(String),
    /// Adding an item to the library failed.
    #[error("{0}")]
    AddItem(String),
    /// A library check or hook failed.
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// A quality profile check failed.
    #[error(transparent)]
    Quality(#[from] QualityError),
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sea_orm::DbErr> for ImportListsError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(err))
    }
}

impl Classify for ImportListsError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound | Self::ItemNotFound | Self::PresetNotFound => ErrorKind::NotFound,
            Self::Invalid(_) => ErrorKind::Invalid,
            Self::Conflict(_) => ErrorKind::Conflict,
            Self::Disabled => ErrorKind::Forbidden,
            Self::Provider(_) | Self::AddItem(_) => ErrorKind::Unavailable,
            Self::Library(err) => err.kind(),
            Self::Quality(err) => err.kind(),
            Self::Db(err) => err.kind(),
        }
    }
}
