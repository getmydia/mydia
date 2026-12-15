//! The `accounts` feature slice. See `AGENTS.md` for what it owns.

pub mod crypto;
pub mod entities;
mod error;
mod prefs;
mod restrictions;
pub mod settings;
mod users;

pub use error::AccountsError;
pub use prefs::{LOCALES, default_preferences};
pub use restrictions::{CATEGORIES, CONTENT_AGES, RestrictionsChanged};
pub use users::{Accounts, AuthType, NewUser, ProfileUpdate, User, UserSummary};

use mydia_config::SettingDef;
use mydia_http::{AppState, Feature};

/// The `accounts` slice, mounted at `/api/v1/accounts`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct AccountsFeature;

impl Feature for AccountsFeature {
    fn name(&self) -> &'static str {
        "accounts"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    /// Promotes an admin back when users exist but none is an admin
    /// (`AdminGuard.restore/0` at Elixir boot).
    fn start(&self, state: &AppState) {
        let accounts = Accounts::new(state.db.clone(), state.clock.clone(), state.events.clone());
        tokio::spawn(async move {
            if let Err(error) = accounts.restore_admin().await {
                tracing::error!(%error, "Could not restore an admin account");
            }
        });
    }
}
