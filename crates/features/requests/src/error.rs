//! Errors for the `requests` slice.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_library::LibraryError;

/// Errors returned by [`crate::RequestsService`].
#[derive(Debug, thiserror::Error)]
pub enum RequestsError {
    /// No media request matched the given ID.
    #[error("Media request not found")]
    NotFound,
    /// Caller does not have permission to access or modify this request.
    #[error("You do not have permission to perform this action")]
    Forbidden,
    /// Input failed domain validation.
    #[error("{0}")]
    Invalid(String),
    /// Requested media item already exists in the library.
    #[error("This media item is already in the library")]
    DuplicateMedia,
    /// A pending or approved request already exists for this media.
    #[error("A request for this media is already pending or approved")]
    DuplicateRequest,
    /// Request is no longer in `pending` state.
    #[error("Only pending requests can be modified")]
    NotPending,
    /// Library fulfillment hook failed while approving a request.
    #[error("Failed to fulfill request: {0}")]
    Fulfillment(String),
    /// A library check failed.
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// A database statement failed.
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sea_orm::DbErr> for RequestsError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(err))
    }
}

impl Classify for RequestsError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound => ErrorKind::NotFound,
            Self::Forbidden => ErrorKind::Forbidden,
            Self::Invalid(_) => ErrorKind::Invalid,
            Self::DuplicateMedia | Self::DuplicateRequest | Self::NotPending => ErrorKind::Conflict,
            Self::Fulfillment(_) => ErrorKind::Unavailable,
            Self::Library(err) => err.kind(),
            Self::Db(err) => err.kind(),
        }
    }
}
