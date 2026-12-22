//! Errors from the indexers slice.

use mydia_core::error::{Classify, ErrorKind};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Where a rate limit response came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitSource {
    Cooldown,
    LocalLimit,
    DailyCap,
    Tracker,
}

impl RateLimitSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cooldown => "cooldown",
            Self::LocalLimit => "local_limit",
            Self::DailyCap => "daily_cap",
            Self::Tracker => "tracker",
        }
    }
}

/// Adapter/search error (`Mydia.Indexers.Adapter.Error`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IndexerError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    InvalidConfig(String),
    #[error("{0}")]
    ConnectionFailed(String),
    #[error("{0}")]
    AuthenticationFailed(String),
    #[error("{0}")]
    LoginRequired(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{message}")]
    SearchFailed {
        message: String,
        tracker_status: Option<u16>,
    },
    #[error("{0}")]
    ParseError(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Internal(String),
    #[error("{message}")]
    RateLimited {
        message: String,
        retry_after: Option<u64>,
        origin: Option<RateLimitSource>,
        until: Option<chrono::DateTime<chrono::Utc>>,
    },
}

impl IndexerError {
    pub fn search_failed(message: impl Into<String>) -> Self {
        Self::SearchFailed {
            message: message.into(),
            tracker_status: None,
        }
    }

    pub fn search_failed_status(message: impl Into<String>, status: u16) -> Self {
        Self::SearchFailed {
            message: message.into(),
            tracker_status: Some(status),
        }
    }

    pub fn rate_limited(
        message: impl Into<String>,
        retry_after: Option<u64>,
        origin: Option<RateLimitSource>,
        until: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Self {
        Self::RateLimited {
            message: message.into(),
            retry_after,
            origin,
            until,
        }
    }

    /// The Elixir error's `type` atom name.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "not_found",
            Self::InvalidConfig(_) => "invalid_config",
            Self::ConnectionFailed(_) => "connection_failed",
            Self::AuthenticationFailed(_) => "authentication_failed",
            Self::LoginRequired(_) => "login_required",
            Self::Timeout(_) => "timeout",
            Self::SearchFailed { .. } => "search_failed",
            Self::ParseError(_) => "parse_error",
            Self::Conflict(_) => "conflict",
            Self::Internal(_) => "internal",
            Self::RateLimited { .. } => "rate_limited",
        }
    }

    pub fn message(&self) -> String {
        self.to_string()
    }

    pub fn is_deliberate_skip(&self) -> bool {
        matches!(
            self,
            Self::RateLimited {
                origin: Some(
                    RateLimitSource::Cooldown
                        | RateLimitSource::LocalLimit
                        | RateLimitSource::DailyCap
                ),
                ..
            }
        )
    }

    pub fn outcome(&self) -> &'static str {
        match self {
            Self::RateLimited { origin, .. } => match origin {
                Some(RateLimitSource::Cooldown) => "skipped_cooldown",
                Some(RateLimitSource::LocalLimit) => "skipped_local_limit",
                Some(RateLimitSource::DailyCap) => "skipped_daily_cap",
                _ => "rate_limited",
            },
            other => other.kind_name(),
        }
    }

    pub fn source(&self) -> Option<RateLimitSource> {
        match self {
            Self::RateLimited { origin, .. } => *origin,
            _ => None,
        }
    }

    pub fn retry_after(&self) -> Option<u64> {
        match self {
            Self::RateLimited { retry_after, .. } => *retry_after,
            _ => None,
        }
    }
}

impl Classify for IndexerError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound(_) => ErrorKind::NotFound,
            Self::InvalidConfig(_) => ErrorKind::Invalid,
            Self::AuthenticationFailed(_) | Self::LoginRequired(_) => ErrorKind::Unauthorized,
            Self::Conflict(_) => ErrorKind::Conflict,
            Self::Internal(_) => ErrorKind::Internal,
            Self::ConnectionFailed(_)
            | Self::Timeout(_)
            | Self::SearchFailed { .. }
            | Self::ParseError(_)
            | Self::RateLimited { .. } => ErrorKind::Unavailable,
        }
    }
}

impl From<mydia_db::DbError> for IndexerError {
    fn from(error: mydia_db::DbError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<crate::hooks::GrabError> for IndexerError {
    fn from(error: crate::hooks::GrabError) -> Self {
        use crate::hooks::GrabError;
        match error {
            GrabError::Invalid(message) => Self::InvalidConfig(message),
            GrabError::NotFound(message) => Self::NotFound(message),
            GrabError::Conflict(message) => Self::Conflict(message),
            GrabError::Unavailable(message) => Self::ConnectionFailed(message),
            GrabError::Internal(message) => Self::Internal(message),
        }
    }
}

impl From<sea_orm::DbErr> for IndexerError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Internal(error.to_string())
    }
}
