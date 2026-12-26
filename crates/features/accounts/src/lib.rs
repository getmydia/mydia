//! The `accounts` feature slice. See `AGENTS.md` for what it owns.

mod admin;
mod api;
mod authn;
mod avatar;
pub mod crypto;
pub mod entities;
mod error;
mod feed;
pub mod graphql;
pub mod guest_role;
pub mod hooks;
mod keys;
pub mod media_token;
pub mod oidc;
mod passkeys;
mod prefs;
mod restrictions;
mod session_profile;
pub mod settings;
mod system_hooks;
mod themes;
mod two_factor;
mod users;
pub mod webauthn;

pub use admin::PasswordChoice;
pub use avatar::MAX_AVATAR_BYTES;
pub use error::AccountsError;
pub use keys::{ApiKeyInfo, ApiKeyState};
pub use oidc::OidcError;
pub use passkeys::Passkey;
pub use prefs::{LOCALES, default_preferences};
pub use restrictions::{CATEGORIES, CONTENT_AGES, RestrictionsChanged};
pub use themes::{CustomTheme, ParsedTheme, color_to_hex, export_theme, parse_theme};
pub use users::{Accounts, AuthType, NewUser, ProfileUpdate, User, UserSummary, any_user};

use std::sync::Arc;

use crate::oidc::OidcTransport;
use axum::Router;
use mydia_config::SettingDef;
use mydia_http::auth::{Authenticator, SessionProfiles};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};

use crate::authn::AccountsAuthenticator;
use crate::hooks::DeviceDirectory;

/// The `accounts` slice, mounted at `/api/v1/accounts`.
#[derive(Debug, Default, Clone, Copy)]
pub struct AccountsFeature;

impl Feature for AccountsFeature {
    fn name(&self) -> &'static str {
        "accounts"
    }

    fn settings(&self) -> Vec<SettingDef> {
        settings::defs()
    }

    fn migrations(&self) -> Vec<mydia_db::Migration> {
        guest_role::migrations()
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::openapi()
    }

    fn browser_routes(&self) -> Router<AppState> {
        api::browser_routes()
    }

    /// Registers the authenticator (`Arc<dyn Authenticator>`, and as itself
    /// for this slice's handlers) and the token-signing [`Accounts`]
    /// service. Needs `server.guardian_secret_key`.
    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let authenticator = Arc::new(AccountsAuthenticator::new(ctx)?);
        let accounts = authenticator.accounts().clone();
        services.insert::<Accounts>(Arc::new(accounts.clone()))?;
        services.insert::<dyn Authenticator>(authenticator.clone())?;
        services.insert::<dyn SessionProfiles>(authenticator.clone())?;
        services.insert::<dyn mydia_system::hooks::ChangelogSeen>(Arc::new(
            system_hooks::ChangelogSeenHook::new(accounts),
        ))?;
        services.insert::<AccountsAuthenticator>(authenticator)
    }

    /// Picks up the `DeviceDirectory` hook and starts the rate limiter's
    /// sweep.
    fn start(&self, state: &AppState) {
        let config = state.config.current();
        if let Ok(server) = config.section::<mydia_config::ServerConfig>() {
            oidc::OidcConfig::from_config(&config).log(&server);
        }
        if let Some(authenticator) = state.services.get::<AccountsAuthenticator>() {
            authenticator.set_devices(state.services.get::<dyn DeviceDirectory>());
            authenticator.set_oidc_transport(state.services.get::<dyn OidcTransport>());
            authenticator
                .accounts()
                .set_plugin_user_data(state.services.get::<dyn hooks::PluginUserData>());
            if let Some(base) = state.services.get::<mydia_config::GeneratedMediaBase>() {
                authenticator.accounts().set_generated_base(&base);
            }
            authenticator.spawn_sweeper();
        }
    }

    /// `AdminGuard.restore/0`, finished before the server listens (and before
    /// any request or test insert can race it).
    fn after_start(&self, state: &AppState) -> mydia_http::BoxedFuture {
        let accounts = Accounts::new(state.db.clone(), state.clock.clone(), state.events.clone());
        Box::pin(async move {
            if let Err(error) = accounts.restore_admin().await {
                tracing::error!(%error, "Could not restore an admin account");
            }
        })
    }
}
