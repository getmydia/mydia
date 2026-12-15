//! The `accounts` slice's error type.

use mydia_core::error::{Classify, ErrorKind};

/// Errors from the `accounts` service API. Later tasks add variants.
#[derive(Debug, thiserror::Error)]
pub enum AccountsError {
    /// A password or API key could not be hashed (RNG or parameter failure).
    #[error("could not hash credential: {0}")]
    Hash(String),
}

impl Classify for AccountsError {
    fn kind(&self) -> ErrorKind {
        match self {
            AccountsError::Hash(_) => ErrorKind::Internal,
        }
    }
}
