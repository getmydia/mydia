//! Errors for the `media_servers` slice (`Mydia.MediaServer.Error` + service errors).

use mydia_accounts::AccountsError;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_jobs::JobsError;
use mydia_library::LibraryError;
use mydia_net::NetError;
use mydia_streaming::playback::PlaybackError;
use sea_orm::DbErr;

/// A classified failure from talking to a remote media server
/// (Elixir `Mydia.MediaServer.Error`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    /// 401 or 403: the credential was rejected by the remote server.
    #[error("Authentication failed: {0}")]
    Auth(String),
    /// Transport failure: DNS, refused connection, timeout, TLS.
    #[error("Server unreachable: {0}")]
    Unreachable(String),
    /// 404: the remote resource was not found.
    #[error("Not found: {0}")]
    NotFound(String),
    /// Any other HTTP status or malformed response body.
    #[error("Unexpected response: {0}")]
    Unexpected(String),
}

impl From<NetError> for ClientError {
    fn from(err: NetError) -> Self {
        match err {
            NetError::Status(401 | 403) => ClientError::Auth(err.to_string()),
            NetError::Status(404) => ClientError::NotFound(err.to_string()),
            NetError::Status(code) => ClientError::Unexpected(format!("HTTP {code}")),
            NetError::Request(detail) => ClientError::Unreachable(detail),
            NetError::ProxyUnavailable | NetError::Url(_) | NetError::Decode(_) => {
                ClientError::Unexpected(err.to_string())
            }
        }
    }
}

/// Service-level errors for the `media_servers` slice.
#[derive(Debug, thiserror::Error)]
pub enum MediaServersError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    #[error(transparent)]
    Accounts(#[from] AccountsError),
    #[error(transparent)]
    Jobs(#[from] JobsError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    ReadOnly(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("Unsupported media server type: {0}")]
    UnsupportedProvider(String),
    #[error("Missing user link credential: {0}")]
    MisconfiguredLink(String),
}

impl From<DbErr> for MediaServersError {
    fn from(err: DbErr) -> Self {
        MediaServersError::Db(DbError::Query(err))
    }
}

impl Classify for MediaServersError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Db(err) => err.kind(),
            Self::Library(err) => err.kind(),
            Self::Playback(err) => err.kind(),
            Self::Accounts(err) => err.kind(),
            Self::Jobs(_) => ErrorKind::Internal,
            Self::Client(ClientError::Auth(_)) => ErrorKind::Unauthorized,
            Self::Client(ClientError::Unreachable(_) | ClientError::Unexpected(_)) => {
                ErrorKind::Unavailable
            }
            Self::Client(ClientError::NotFound(_)) | Self::NotFound(_) => ErrorKind::NotFound,
            Self::ReadOnly(_) => ErrorKind::Forbidden,
            Self::Invalid(_) | Self::UnsupportedProvider(_) | Self::MisconfiguredLink(_) => {
                ErrorKind::Invalid
            }
            Self::Conflict(_) => ErrorKind::Conflict,
        }
    }
}
