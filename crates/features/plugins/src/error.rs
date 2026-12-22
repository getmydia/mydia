//! Course-grained errors for the plugin platform, mirroring
//! `Mydia.Plugins.Error` (`type` plus a human message).

use std::fmt;

use mydia_core::error::{Classify, ErrorKind};

/// The `type` of a `Mydia.Plugins.Error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PluginErrorType {
    NotFound,
    Conflict,
    CompileFailed,
    InstantiateFailed,
    Timeout,
    Trap,
    InvalidOutput,
    InvalidManifest,
    CapabilityDenied,
    CapabilityUnavailable,
    NetworkError,
    InvalidUrl,
    Blocked,
    TooLarge,
    InvalidRequest,
    IntegrityMismatch,
    SignatureInvalid,
    KeyChanged,
    InvalidConfig,
    Unsupported,
    Busy,
    HostVersion,
    GuestError,
    Internal,
}

impl PluginErrorType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::CompileFailed => "compile_failed",
            Self::InstantiateFailed => "instantiate_failed",
            Self::Timeout => "timeout",
            Self::Trap => "trap",
            Self::InvalidOutput => "invalid_output",
            Self::InvalidManifest => "invalid_manifest",
            Self::CapabilityDenied => "capability_denied",
            Self::CapabilityUnavailable => "capability_unavailable",
            Self::NetworkError => "network_error",
            Self::InvalidUrl => "invalid_url",
            Self::Blocked => "blocked",
            Self::TooLarge => "too_large",
            Self::InvalidRequest => "invalid_request",
            Self::IntegrityMismatch => "integrity_mismatch",
            Self::SignatureInvalid => "signature_invalid",
            Self::KeyChanged => "key_changed",
            Self::InvalidConfig => "invalid_config",
            Self::Unsupported => "unsupported",
            Self::Busy => "busy",
            Self::HostVersion => "host_version",
            Self::GuestError => "guest_error",
            Self::Internal => "internal",
        }
    }

    fn label(self) -> String {
        let text = self.as_str().replace('_', " ");
        let mut chars = text.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().collect::<String>() + chars.as_str()
        })
    }
}

/// A plugin platform error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError {
    pub kind: PluginErrorType,
    pub message: String,
}

impl PluginError {
    pub fn new(kind: PluginErrorType, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::NotFound, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::Conflict, message)
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::InvalidRequest, message)
    }

    pub fn invalid_manifest(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::InvalidManifest, message)
    }

    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::InvalidConfig, message)
    }

    pub fn invalid_output(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::InvalidOutput, message)
    }

    pub fn capability_denied(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::CapabilityDenied, message)
    }

    pub fn capability_unavailable(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::CapabilityUnavailable, message)
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::Unsupported, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::Internal, message)
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(PluginErrorType::Busy, message)
    }

    /// The WIT `host-error` variant and message (`HostFunctions.host_error/1`).
    pub fn host_error(&self) -> (&'static str, String) {
        let tag = match self.kind {
            PluginErrorType::CapabilityDenied => "denied",
            PluginErrorType::InvalidRequest
            | PluginErrorType::InvalidOutput
            | PluginErrorType::InvalidUrl => "invalid-request",
            PluginErrorType::NotFound => "not-found",
            PluginErrorType::NetworkError
            | PluginErrorType::Timeout
            | PluginErrorType::TooLarge
            | PluginErrorType::Blocked => "network",
            _ => "internal",
        };
        (tag, self.message.clone())
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.label(), self.message)
    }
}

impl std::error::Error for PluginError {}

impl Classify for PluginError {
    fn kind(&self) -> ErrorKind {
        match self.kind {
            PluginErrorType::NotFound => ErrorKind::NotFound,
            PluginErrorType::Conflict => ErrorKind::Conflict,
            PluginErrorType::CapabilityDenied | PluginErrorType::CapabilityUnavailable => {
                ErrorKind::Forbidden
            }
            PluginErrorType::Busy
            | PluginErrorType::Timeout
            | PluginErrorType::NetworkError
            | PluginErrorType::TooLarge
            | PluginErrorType::Blocked
            | PluginErrorType::CompileFailed
            | PluginErrorType::InstantiateFailed
            | PluginErrorType::Trap => ErrorKind::Unavailable,
            PluginErrorType::Internal | PluginErrorType::GuestError => ErrorKind::Internal,
            PluginErrorType::InvalidOutput
            | PluginErrorType::InvalidManifest
            | PluginErrorType::InvalidUrl
            | PluginErrorType::InvalidRequest
            | PluginErrorType::IntegrityMismatch
            | PluginErrorType::SignatureInvalid
            | PluginErrorType::KeyChanged
            | PluginErrorType::InvalidConfig
            | PluginErrorType::Unsupported
            | PluginErrorType::HostVersion => ErrorKind::Invalid,
        }
    }
}

impl From<mydia_db::DbError> for PluginError {
    fn from(error: mydia_db::DbError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<sea_orm::DbErr> for PluginError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::from(mydia_db::DbError::Query(error))
    }
}

impl From<mydia_system::SystemError> for PluginError {
    fn from(error: mydia_system::SystemError) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<mydia_accounts::AccountsError> for PluginError {
    fn from(error: mydia_accounts::AccountsError) -> Self {
        Self::invalid_request(error.to_string())
    }
}

impl From<sea_orm::DbErr> for PluginErrorType {
    fn from(_: sea_orm::DbErr) -> Self {
        Self::Internal
    }
}

impl From<mydia_http::ApiError> for PluginError {
    fn from(error: mydia_http::ApiError) -> Self {
        Self::internal(error.message)
    }
}
