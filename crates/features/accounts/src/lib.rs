//! The `accounts` feature slice. See `AGENTS.md` for what it owns.

pub mod crypto;
pub mod entities;
mod error;

pub use error::AccountsError;

use mydia_http::Feature;

/// The `accounts` slice, mounted at `/api/v1/accounts`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct AccountsFeature;

impl Feature for AccountsFeature {
    fn name(&self) -> &'static str {
        "accounts"
    }
}
