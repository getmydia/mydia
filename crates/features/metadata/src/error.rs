//! `Mydia.Metadata.Provider.Error`, as one enum.

use mydia_core::error::{Classify, ErrorKind};

/// Why a metadata call failed. The variants follow Elixir's error types;
/// the transport ones are folded into [`MetadataError::Network`].
#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    /// The relay answered 404, or the title does not exist.
    #[error("{0}")]
    NotFound(String),
    /// The call itself was malformed (an empty query, a TMDB id known to be
    /// of the other media type).
    #[error("{0}")]
    InvalidRequest(String),
    /// A call the relay cannot serve for this config (a TVDB season without
    /// its season id).
    #[error("{0}")]
    InvalidConfig(String),
    /// The relay answered with another non-success status.
    #[error("{0}")]
    Api(String),
    /// The relay could not be reached, or the request timed out.
    #[error("{0}")]
    Network(String),
    /// The relay's answer was not the JSON expected.
    #[error("{0}")]
    Parse(String),
    #[error(transparent)]
    Db(#[from] sea_orm::DbErr),
}

impl Classify for MetadataError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound(_) => ErrorKind::NotFound,
            Self::InvalidRequest(_) | Self::InvalidConfig(_) => ErrorKind::Invalid,
            Self::Api(_) | Self::Network(_) | Self::Parse(_) => ErrorKind::Unavailable,
            Self::Db(_) => ErrorKind::Internal,
        }
    }
}
