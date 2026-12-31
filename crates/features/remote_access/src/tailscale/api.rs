//! `/api/v1/remote-access/tailscale`: the setting and the connection, for the
//! settings page. Admins only. It stays on with the player off
//! (`mydia_streaming::player_switch`).

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use mydia_config::Source;
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use mydia_settings::Settings;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Status, Tailscale};
use crate::api::{settings_error, unavailable};
use crate::settings;

/// Where the setting's value comes from, as the settings page names it.
#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TailscaleSource {
    EnvironmentVariable,
    Database,
    Yaml,
    Default,
}

impl From<Source> for TailscaleSource {
    fn from(source: Source) -> Self {
        match source {
            Source::Env => Self::EnvironmentVariable,
            Source::Database => Self::Database,
            Source::Yaml => Self::Yaml,
            Source::Default => Self::Default,
        }
    }
}

/// The Tailscale setting and connection.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct TailscaleView {
    enabled: bool,
    enabled_source: TailscaleSource,
    status: Status,
}

/// Turns the connection on or off.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct TailscaleUpdate {
    enabled: bool,
}

fn view(state: &AppState) -> Result<TailscaleView, ApiError> {
    let tailscale: Arc<Tailscale> = state.services.get().ok_or_else(unavailable)?;
    let config = state.config.current();
    Ok(TailscaleView {
        enabled: settings::tailscale_enabled(&config),
        enabled_source: settings::tailscale_enabled_source(&config).into(),
        status: tailscale.status(),
    })
}

/// The server's connection to the user's tailnet.
#[utoipa::path(
    get,
    path = "/tailscale",
    operation_id = "remote_access_get_tailscale",
    tag = "remote-access",
    responses(
        (status = 200, description = "The setting and the connection", body = TailscaleView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_tailscale(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<TailscaleView>, ApiError> {
    Ok(Json(view(&state)?))
}

/// Turns the connection on or off, then answers as `GET /tailscale`.
#[utoipa::path(
    put,
    path = "/tailscale",
    operation_id = "remote_access_update_tailscale",
    tag = "remote-access",
    request_body = TailscaleUpdate,
    responses(
        (status = 200, description = "The setting and the connection", body = TailscaleView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin, or the setting is set by its environment variable")
    )
)]
pub(crate) async fn update_tailscale(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Json(body): Json<TailscaleUpdate>,
) -> Response {
    let written = Settings::from_state(&state)
        .upsert(
            settings::TAILSCALE_ENABLED.key,
            if body.enabled { "true" } else { "false" },
            Some(admin.user_id),
        )
        .await;
    if let Err(error) = written {
        return settings_error(error);
    }
    match view(&state) {
        Ok(view) => Json(view).into_response(),
        Err(error) => error.into_response(),
    }
}
