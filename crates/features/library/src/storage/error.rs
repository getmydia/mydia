//! `Mydia.Storage.Error`: the error every storage call returns. `message`
//! never contains secrets (no keys, no presigned query strings).

use mydia_core::error::{Classify, ErrorKind};

/// What went wrong. Only [`StorageErrorKind::NotFound`] means "the file is
/// missing"; every other kind is an outage or a setup problem, and callers
/// must never delete, stamp or trash because of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageErrorKind {
    NotFound,
    Forbidden,
    Unreachable,
    Provider,
    /// An unknown backend, a malformed storage path or an unusable endpoint.
    Misconfigured,
    /// A refused exclusive create.
    Exists,
}

/// A storage failure (`%Mydia.Storage.Error{kind, message}`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct StorageError {
    pub kind: StorageErrorKind,
    pub message: String,
}

impl StorageError {
    pub fn new(kind: StorageErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn is_not_found(&self) -> bool {
        self.kind == StorageErrorKind::NotFound
    }

    /// `Error.from_posix/2` over an I/O error at `path`.
    pub fn from_io(err: &std::io::Error, path: &str) -> Self {
        use std::io::ErrorKind as Io;
        match err.kind() {
            Io::NotFound => Self::new(StorageErrorKind::NotFound, format!("not found: {path}")),
            Io::NotADirectory => Self::new(
                StorageErrorKind::NotFound,
                format!("not a directory: {path}"),
            ),
            Io::PermissionDenied => Self::new(
                StorageErrorKind::Forbidden,
                format!("permission denied: {path}"),
            ),
            Io::AlreadyExists => {
                Self::new(StorageErrorKind::Exists, format!("already exists: {path}"))
            }
            Io::ReadOnlyFilesystem => Self::new(
                StorageErrorKind::Forbidden,
                format!("read-only file system: {path}"),
            ),
            _ => Self::new(StorageErrorKind::Provider, format!("{err}: {path}")),
        }
    }
}

impl Classify for StorageError {
    fn kind(&self) -> ErrorKind {
        match self.kind {
            StorageErrorKind::NotFound => ErrorKind::NotFound,
            StorageErrorKind::Forbidden => ErrorKind::Forbidden,
            StorageErrorKind::Exists => ErrorKind::Conflict,
            StorageErrorKind::Misconfigured => ErrorKind::Invalid,
            StorageErrorKind::Unreachable => ErrorKind::Unavailable,
            StorageErrorKind::Provider => ErrorKind::Internal,
        }
    }
}
