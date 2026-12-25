//! The SPA shell's feature switches, at `/api/v1/shell`.
//!
//! Elixir's layout reads process-wide switches while it renders the sidebar
//! (`Mydia.Player.enabled?/0` for the Player button, the Devices menu item and
//! the player-gated admin pages; `Mydia.ImportLists.FeatureFlags.enabled?/0`
//! for the Import Lists link; `Mydia.Feedback.enabled?/0` for "Send
//! feedback"). The SPA has no server render, so the shell asks here. It is a binary-level route, not a slice: each switch belongs to
//! a slice and is only read through that slice's public API.

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use mydia_http::auth::CurrentUser;
use mydia_http::{AppState, Feature};
use serde::Serialize;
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
}

#[derive(OpenApi)]
#[openapi(
    paths(flags),
    components(schemas(ShellFlags)),
    tags((name = "shell", description = "Switches the SPA shell renders by"))
)]
struct Doc;

/// The process-wide switches the sidebar and account menu depend on.
#[derive(Debug, Serialize, ToSchema)]
pub struct ShellFlags {
    /// `ENABLE_PLAYER` (`Mydia.Player.enabled?/0`).
    pub player_enabled: bool,
    /// `ENABLE_IMPORT_LISTS` (`Mydia.ImportLists.FeatureFlags.enabled?/0`).
    pub import_lists_enabled: bool,
    /// `feedback.enabled` (`Mydia.Feedback.enabled?/0`).
    pub feedback_enabled: bool,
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
    let config = state.config.current();
    Json(ShellFlags {
        player_enabled: mydia_streaming::player_switch::enabled(),
        import_lists_enabled: mydia_import_lists::settings::import_lists_enabled(&config),
        feedback_enabled: mydia_system::feedback::enabled(&config),
    })
}
