//! Provider-generic watch-sync types (`Mydia.WatchSync.Provider`).

use chrono::{DateTime, Utc};
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::DbError;
use mydia_library::LibraryError;
use mydia_streaming::playback::PlaybackError;
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::error::{ClientError, MediaServersError};
use crate::watch_sync::reconciler::Change;

/// External ids a remote item may carry (`tmdb`, `tvdb`, `imdb`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExternalIds {
    pub tmdb: Option<String>,
    pub tvdb: Option<String>,
    pub imdb: Option<String>,
}

/// Whether a remote mapping names a movie or an episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MappingKind {
    Movie,
    Episode,
}

/// One remote item as `refresh_mappings/2` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMapping {
    pub remote_id: String,
    pub external_ids: ExternalIds,
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub kind: MappingKind,
}

/// One remote watch state as `list_changes/3` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteState {
    pub remote_id: String,
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub at: Option<DateTime<Utc>>,
}

/// `%{user_id, remote_user_id, access_token}` passed to the provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserScope {
    pub user_id: Uuid,
    pub remote_user_id: Option<String>,
    pub access_token: Option<String>,
}

/// Errors a watch sync can fail with.
#[derive(Debug, thiserror::Error)]
pub enum WatchSyncError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Servers(#[from] MediaServersError),
    /// Jellyfin's user scope names no account GUID.
    #[error("missing remote user id")]
    MissingRemoteUserId,
    /// A provider needs a per-user credential the link does not carry.
    #[error("missing user token")]
    MissingUserToken,
}

impl From<sea_orm::DbErr> for WatchSyncError {
    fn from(err: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(err))
    }
}

impl Classify for WatchSyncError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Client(_) => ErrorKind::Unavailable,
            Self::Library(err) => err.kind(),
            Self::Playback(err) => err.kind(),
            Self::Db(err) => err.kind(),
            Self::Servers(err) => err.kind(),
            Self::MissingRemoteUserId | Self::MissingUserToken => ErrorKind::Invalid,
        }
    }
}

/// The provider behaviour (`Mydia.WatchSync.Provider`).
#[mydia_jobs::async_trait]
pub trait Provider: Send + Sync {
    /// Enumerates remote items so they can be matched to local media.
    async fn refresh_mappings(
        &self,
        instance: &ServerConfig,
    ) -> Result<Vec<RemoteMapping>, WatchSyncError>;

    /// Remote watch state changed since `since` (`None` is a full listing).
    async fn list_changes(
        &self,
        instance: &ServerConfig,
        scope: &UserScope,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<RemoteState>, WatchSyncError>;

    /// Applies one resolved change to the remote side.
    async fn apply_change(
        &self,
        instance: &ServerConfig,
        scope: &UserScope,
        remote_id: &str,
        change: &Change,
    ) -> Result<(), WatchSyncError>;
}
