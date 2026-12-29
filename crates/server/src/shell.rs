//! The SPA shell's feature switches, at `/api/v1/shell`.
//!
//! Elixir's layout reads process-wide switches while it renders the sidebar
//! (`Mydia.Player.enabled?/0` for the Player button, the Devices menu item and
//! the player-gated admin pages; `Mydia.ImportLists.FeatureFlags.enabled?/0`
//! for the Import Lists link; `Mydia.Feedback.enabled?/0` for "Send
//! feedback"). The SPA has no server render, so the shell asks here, and asks
//! again on [`ShellFlagsChanged`]. It is a binary-level route, not a slice:
//! each switch belongs to a slice and is only read through that slice's public
//! API.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use mydia_config::Config;
use mydia_events::{Audience, Event};
use mydia_http::auth::CurrentUser;
use mydia_http::{AppState, Feature};
use mydia_settings::ConfigReloaded;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;
use utoipa::{OpenApi, ToSchema};

/// The shell's routes, mounted at `/api/v1/shell`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShellFeature;

impl Feature for ShellFeature {
    fn name(&self) -> &'static str {
        "shell"
    }

    fn routes(&self) -> Router<AppState> {
        Router::new().route("/flags", get(flags))
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        Doc::openapi()
    }

    /// Publishes [`ShellFlagsChanged`] when a config reload changes a switch.
    fn start(&self, state: &AppState) {
        let mut reloads = state.events.subscribe::<ConfigReloaded>();
        let (events, config) = (state.events.clone(), state.config.clone());
        let mut last = ShellFlags::read(&config.current());
        tokio::spawn(async move {
            while let Ok(_) | Err(RecvError::Lagged(_)) = reloads.recv().await {
                let flags = ShellFlags::read(&config.current());
                if flags != last {
                    last = flags;
                    events.publish(ShellFlagsChanged);
                }
            }
        });
    }
}

/// A switch in [`ShellFlags`] changed. `settings.config_reloaded` names the
/// changed key, so only admins get it; this carries nothing, so every signed-in
/// user may hear it.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ShellFlagsChanged;

impl Event for ShellFlagsChanged {
    const TOPIC: &'static str = "shell.flags_changed";

    fn audience(&self) -> Audience {
        Audience::Everyone
    }
}

#[derive(OpenApi)]
#[openapi(
    paths(flags),
    components(schemas(ShellFlags)),
    tags((name = "shell", description = "Switches the SPA shell renders by"))
)]
struct Doc;

/// The process-wide switches the sidebar and account menu depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct ShellFlags {
    /// `ENABLE_PLAYER` (`Mydia.Player.enabled?/0`).
    pub player_enabled: bool,
    /// `ENABLE_IMPORT_LISTS` (`Mydia.ImportLists.FeatureFlags.enabled?/0`).
    pub import_lists_enabled: bool,
    /// `feedback.enabled` (`Mydia.Feedback.enabled?/0`).
    pub feedback_enabled: bool,
}

impl ShellFlags {
    fn read(config: &Config) -> Self {
        Self {
            player_enabled: mydia_streaming::player_switch::enabled(),
            import_lists_enabled: mydia_import_lists::settings::import_lists_enabled(config),
            feedback_enabled: mydia_system::feedback::enabled(config),
        }
    }
}

/// Feature switches for the signed-in user's shell.
#[utoipa::path(
    get,
    path = "/flags",
    operation_id = "shell_get_flags",
    tag = "shell",
    responses(
        (status = 200, description = "Feature switches", body = ShellFlags),
        (status = 401, description = "Not signed in"),
    )
)]
async fn flags(State(state): State<AppState>, _user: CurrentUser) -> Json<ShellFlags> {
    Json(ShellFlags::read(&state.config.current()))
}
