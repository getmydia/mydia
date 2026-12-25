//! The `downloads` slice's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_jobs::JobsError;
use mydia_net::NetError;

use crate::clients::ClientError;

/// Errors returned by the downloads service API and its REST endpoints.
#[derive(Debug, thiserror::Error)]
pub enum DownloadsError {
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    /// This release cannot be grabbed, whatever the client's state; another
    /// one may be.
    #[error("{0}")]
    Release(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Internal(String),
}

impl DownloadsError {
    pub fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound(what.into())
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    pub fn release(message: impl Into<String>) -> Self {
        Self::Release(message.into())
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::Internal(message.into())
    }
}

impl From<sea_orm::DbErr> for DownloadsError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<DbError> for DownloadsError {
    fn from(err: DbError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<JobsError> for DownloadsError {
    fn from(err: JobsError) -> Self {
        Self::Internal(err.to_string())
    }
}

impl From<NetError> for DownloadsError {
    fn from(err: NetError) -> Self {
        Self::Unavailable(err.to_string())
    }
}

impl From<ClientError> for DownloadsError {
    fn from(err: ClientError) -> Self {
        match err.kind() {
            ErrorKind::NotFound => Self::NotFound(err.to_string()),
            ErrorKind::Invalid => Self::Invalid(err.to_string()),
            ErrorKind::Conflict => Self::Conflict(err.to_string()),
            ErrorKind::Unavailable => Self::Unavailable(err.to_string()),
            ErrorKind::Unauthorized | ErrorKind::Forbidden => Self::Unavailable(err.to_string()),
            ErrorKind::Internal => Self::Internal(err.to_string()),
        }
    }
}

impl Classify for DownloadsError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound(_) => ErrorKind::NotFound,
            Self::Invalid(_) => ErrorKind::Invalid,
            Self::Conflict(_) | Self::Release(_) => ErrorKind::Conflict,
            Self::Unavailable(_) => ErrorKind::Unavailable,
            Self::Internal(_) => ErrorKind::Internal,
        }
    }
}
