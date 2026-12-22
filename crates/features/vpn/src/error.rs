//! The `vpn` slice's error type.

use mydia_core::error::{Classify, ErrorKind};
use mydia_net::NetError;

/// Errors returned by [`crate::VpnService`] and the `/api/v1/vpn` endpoints.
#[derive(Debug, thiserror::Error)]
pub enum VpnError {
    /// The built-in VPN is not enabled (`vpn.enabled` is false).
    #[error("built-in VPN is not enabled")]
    Disabled,
    /// The configured or overridden Gluetun control URL is invalid.
    #[error("invalid VPN control URL: {0}")]
    InvalidUrl(String),
    /// Gluetun's control server could not be reached.
    #[error("gluetun control server unreachable: {0}")]
    Unreachable(String),
    /// Gluetun's control server returned a non-2xx HTTP status.
    #[error("gluetun control server returned HTTP {status}: {message}")]
    ControlHttp { status: u16, message: String },
    /// Gluetun's control server returned an unexpected JSON payload.
    #[error("invalid response from gluetun control server: {0}")]
    InvalidResponse(String),
    /// `VpnService` was not registered in `AppState.services`.
    #[error("VPN service is not registered")]
    MissingService,
}

impl From<NetError> for VpnError {
    fn from(err: NetError) -> Self {
        match err {
            NetError::ProxyUnavailable
            | NetError::Request(_)
            | NetError::TooLarge(_)
            | NetError::Io(_) => Self::Unreachable(err.to_string()),
            NetError::Url(msg) => Self::InvalidUrl(msg),
            NetError::Status(status) => Self::ControlHttp {
                status,
                message: format!("HTTP {status}"),
            },
            NetError::Decode(msg) => Self::InvalidResponse(msg),
        }
    }
}

impl Classify for VpnError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Disabled
            | Self::Unreachable(_)
            | Self::ControlHttp { .. }
            | Self::InvalidResponse(_) => ErrorKind::Unavailable,
            Self::InvalidUrl(_) => ErrorKind::Invalid,
            Self::MissingService => ErrorKind::Internal,
        }
    }
}
