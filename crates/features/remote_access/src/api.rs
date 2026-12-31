//! REST routes under `/api/v1/remote-access` for the devices page and the
//! admin remote access page (`DevicesLive`, `AdminRemoteAccessLive`). Thin:
//! the services hold the rules.
//!
//! - Signed-in users (`CurrentUser`), on their own devices: `GET /devices`,
//!   `POST /devices/{id}/revoke`, `DELETE /devices/{id}`,
//!   `POST /devices/clear-inactive`, `POST /claims` (a claim code and what
//!   its QR code carries), `GET /status`. Another user's device is a 404,
//!   as the page resolves ids against the caller's own list.
//! - Admins: `GET /config` and `PUT /config` (`enabled`, `relay_urls`,
//!   `direct_urls`). Settings are written through
//!   `mydia_settings::Settings`; a relay URL that is not `https` (or holds
//!   a comma, which the stored row cannot keep) is refused before anything
//!   is written, with the config API's 422 body. `GET /tailscale` and
//!   `PUT /tailscale` are in [`crate::tailscale::api`].
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_config::Source;
use mydia_core::error::ErrorKind;
use mydia_http::auth::{AdminUser, AtLeast, CurrentUser};
use mydia_http::{ApiError, AppState};
use mydia_settings::{Settings, SettingsError};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::claims::{ClaimError, Claims};
use crate::config::RemoteAccess;
use crate::devices::{DeviceError, DeviceInfo, Devices};
use crate::settings;
use crate::tailscale::api as tailscale;

/// Routes under `/api/v1/remote-access`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/devices", get(list_devices))
        .route("/devices/clear-inactive", post(clear_inactive))
        .route("/devices/{id}", delete(delete_device))
        .route("/devices/{id}/revoke", post(revoke_device))
        .route("/claims", post(create_claim))
        .route("/status", get(status))
        .route("/config", get(get_config).put(update_config))
        .route(
            "/tailscale",
            get(tailscale::get_tailscale).put(tailscale::update_tailscale),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_devices,
        revoke_device,
        delete_device,
        clear_inactive,
        create_claim,
        status,
        get_config,
        update_config,
        tailscale::get_tailscale,
        tailscale::update_tailscale
    ),
    components(schemas(
        DeviceView,
        ClearedDevices,
        ClaimView,
        ClaimQr,
        StatusView,
        ConfigView,
        ConfigUpdate,
        tailscale::TailscaleView,
        tailscale::TailscaleUpdate
    )),
    tags((name = "remote-access", description = "Paired devices and remote access"))
)]
pub(crate) struct Doc;

/// A paired device.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct DeviceView {
    id: Uuid,
    device_name: String,
    /// `ios`, `android`, `web`, ... (the player's device type or OS).
    platform: String,
    last_seen_at: Option<DateTime<Utc>>,
    /// Seen within the last 15 minutes.
    online: bool,
    is_revoked: bool,
    revoked_at: Option<DateTime<Utc>>,
    /// When it was paired.
    created_at: DateTime<Utc>,
    /// The iroh node id it last reported.
    node_id: Option<String>,
}

impl From<DeviceInfo> for DeviceView {
    fn from(d: DeviceInfo) -> Self {
        Self {
            id: d.id,
            is_revoked: d.is_revoked(),
            device_name: d.device_name,
            platform: d.platform,
            last_seen_at: d.last_seen_at,
            online: d.online,
            revoked_at: d.revoked_at,
            created_at: d.created_at,
            node_id: d.node_id,
        }
    }
}

/// `{"deleted": n}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ClearedDevices {
    /// How many devices were removed.
    deleted: u64,
}

/// What the pairing QR code carries (encoded as JSON by the page).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ClaimQr {
    instance_id: String,
    /// The node's `EndpointAddr` JSON; the player dials it directly.
    node_addr: String,
    claim_code: String,
}

/// A new claim code.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ClaimView {
    code: String,
    expires_at: DateTime<Utc>,
    /// False: the relay was unreachable, so only the QR code works.
    relay_registered: bool,
    qr: ClaimQr,
}

/// Remote access status for the devices page.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct StatusView {
    /// Remote access is on (the switch), whether or not the node runs.
    remote_access_enabled: bool,
    /// Remote access is on and the p2p node is running.
    enabled: bool,
    endpoint_addr: Option<String>,
    connected_peers: usize,
    /// The p2p node is connected to an iroh relay.
    relay_connected: bool,
}

/// The admin remote access settings and node state.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub(crate) struct ConfigView {
    /// The `remote_access.enabled` setting.
    enabled: bool,
    /// `env`, `database`, `yaml` or `default`; `env` locks the toggle.
    enabled_source: String,
    /// Custom iroh relays (empty: mydia's).
    relay_urls: Vec<String>,
    /// As `enabled_source`; `env` locks the field.
    relay_urls_source: String,
    /// URLs players may use to reach this server directly.
    direct_urls: Vec<String>,
    /// URLs this server can be reached at, as detected now.
    detected_direct_urls: Vec<String>,
    node_id: Option<String>,
    relay_connected: bool,
    relay_url: Option<String>,
    /// The first connected peer's connection: `direct`, `relay` or `mixed`.
    connection_type: Option<String>,
}

/// `PUT /config` body; absent fields are left alone.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub(crate) struct ConfigUpdate {
    enabled: Option<bool>,
    /// Empty clears the setting (mydia's relays).
    relay_urls: Option<Vec<String>>,
    direct_urls: Option<Vec<String>>,
}

pub(crate) fn unavailable() -> ApiError {
    ApiError::new(
        ErrorKind::Internal,
        "internal",
        "remote access is not available",
    )
}

fn remote(state: &AppState) -> Result<Arc<RemoteAccess>, ApiError> {
    state.services.get::<RemoteAccess>().ok_or_else(unavailable)
}

fn device_api_error(error: DeviceError) -> ApiError {
    match error {
        // Ids are resolved against the caller's own devices.
        DeviceError::NotFound | DeviceError::Forbidden => ApiError::not_found("Device not found"),
        other => other.into(),
    }
}

fn device_id(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::not_found("Device not found"))
}

/// The caller's devices, revoked ones included, newest first.
#[utoipa::path(
    get,
    path = "/devices",
    operation_id = "remote_access_list_devices",
    tag = "remote-access",
    responses(
        (status = 200, description = "The caller's devices", body = [DeviceView]),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn list_devices(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<Vec<DeviceView>>, ApiError> {
    let devices = Devices::from_state(&state)
        .list(p.user_id)
        .await
        .map_err(device_api_error)?;
    Ok(Json(devices.into_iter().map(DeviceView::from).collect()))
}

/// Revokes one of the caller's devices: its tokens stop working.
#[utoipa::path(
    post,
    path = "/devices/{id}/revoke",
    operation_id = "remote_access_revoke_device",
    tag = "remote-access",
    params(("id" = String, Path, description = "Device id")),
    responses(
        (status = 200, description = "The revoked device", body = DeviceView),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not one of the caller's devices")
    )
)]
pub(crate) async fn revoke_device(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<DeviceView>, ApiError> {
    let device = Devices::from_state(&state)
        .revoke(&p, device_id(&id)?)
        .await
        .map_err(device_api_error)?;
    Ok(Json(device.into()))
}

/// Removes one of the caller's devices.
#[utoipa::path(
    delete,
    path = "/devices/{id}",
    operation_id = "remote_access_delete_device",
    tag = "remote-access",
    params(("id" = String, Path, description = "Device id")),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Not one of the caller's devices")
    )
)]
pub(crate) async fn delete_device(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    Devices::from_state(&state)
        .delete(&p, device_id(&id)?)
        .await
        .map_err(device_api_error)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes the caller's devices that are offline or revoked.
#[utoipa::path(
    post,
    path = "/devices/clear-inactive",
    operation_id = "remote_access_clear_inactive_devices",
    tag = "remote-access",
    responses(
        (status = 200, description = "How many were removed", body = ClearedDevices),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn clear_inactive(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<ClearedDevices>, ApiError> {
    let deleted = Devices::from_state(&state)
        .clear_inactive(p.user_id)
        .await
        .map_err(device_api_error)?;
    Ok(Json(ClearedDevices { deleted }))
}

/// A claim code for pairing a new player, valid for five minutes.
#[utoipa::path(
    post,
    path = "/claims",
    operation_id = "remote_access_create_claim",
    tag = "remote-access",
    responses(
        (status = 200, description = "The claim", body = ClaimView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Remote access is off"),
        (status = 503, description = "The p2p node is not ready, or the instance has no id")
    )
)]
pub(crate) async fn create_claim(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<ClaimView>, ApiError> {
    let claims = Claims::from_state(&state).ok_or_else(unavailable)?;
    // The devices page's messages (`DevicesLive.do_generate_claim_code/1`).
    let claim = claims
        .generate(p.user_id)
        .await
        .map_err(|error| match error {
            ClaimError::Disabled => ApiError::new(
                ErrorKind::Forbidden,
                "forbidden",
                "Remote access is turned off on this server. Ask an administrator to turn it on.",
            ),
            ClaimError::P2pNotReady => ApiError::new(
                ErrorKind::Unavailable,
                "unavailable",
                "P2P service is still starting up. Please try again in a moment.",
            ),
            ClaimError::NotConfigured => ApiError::new(
                ErrorKind::Unavailable,
                "unavailable",
                "This server has no instance ID yet. Restart it, or ask an administrator to check \
             the remote access settings.",
            ),
            other => other.into(),
        })?;
    Ok(Json(ClaimView {
        qr: ClaimQr {
            instance_id: claim.instance_id,
            node_addr: claim.node_addr,
            claim_code: claim.code.clone(),
        },
        code: claim.code,
        expires_at: claim.expires_at,
        relay_registered: claim.relay_registered,
    }))
}

/// Whether remote access is on and the p2p node runs.
#[utoipa::path(
    get,
    path = "/status",
    operation_id = "remote_access_get_status",
    tag = "remote-access",
    responses(
        (status = 200, description = "Remote access status", body = StatusView),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn status(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
) -> Result<Json<StatusView>, ApiError> {
    let remote = remote(&state)?;
    let status = remote.status();
    Ok(Json(StatusView {
        remote_access_enabled: remote.enabled(),
        enabled: status.enabled,
        endpoint_addr: status.endpoint_addr,
        connected_peers: status.connected_peers,
        relay_connected: status.relay_connected,
    }))
}

fn source_name(source: Source) -> &'static str {
    match source {
        Source::Env => "env",
        Source::Database => "database",
        Source::Yaml => "yaml",
        Source::Default => "default",
    }
}

async fn config_view(state: &AppState) -> Result<ConfigView, ApiError> {
    let remote = remote(state)?;
    let config = state.config.current();
    let (relay_urls, relay_source) = settings::configured_relay_urls(&config);
    let direct_urls = remote
        .existing_config()
        .await?
        .map(|c| c.direct_urls)
        .unwrap_or_default();
    let host = remote.host();
    let snapshot = host.snapshot();
    Ok(ConfigView {
        enabled: settings::enabled(&config),
        enabled_source: source_name(settings::enabled_source(&config)).to_owned(),
        relay_urls,
        relay_urls_source: source_name(relay_source).to_owned(),
        direct_urls,
        detected_direct_urls: remote.detected_direct_urls().await,
        node_id: snapshot.node_id,
        relay_connected: snapshot.relay_connected,
        relay_url: snapshot.relay_url,
        connection_type: snapshot.connection_type,
    })
}

/// The remote access settings and the p2p node's state.
#[utoipa::path(
    get,
    path = "/config",
    operation_id = "remote_access_get_config",
    tag = "remote-access",
    responses(
        (status = 200, description = "Settings and node state", body = ConfigView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn get_config(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<ConfigView>, ApiError> {
    Ok(Json(config_view(&state).await?))
}

/// The config API's refusal of a setting an environment variable controls.
const ENV_LOCKED: &str = "Cannot update setting controlled by environment variable. \
                          Remove the environment variable to allow UI/API configuration.";

pub(crate) fn settings_error(error: SettingsError) -> Response {
    match error {
        SettingsError::EnvControlled { .. } | SettingsError::ReadOnly { .. } => {
            (StatusCode::FORBIDDEN, Json(json!({ "error": ENV_LOCKED }))).into_response()
        }
        other => ApiError::from(other).into_response(),
    }
}

/// Trimmed entries, blanks dropped.
fn cleaned(urls: Vec<String>) -> Vec<String> {
    urls.into_iter()
        .map(|u| u.trim().to_owned())
        .filter(|u| !u.is_empty())
        .collect()
}

/// Changes the remote access settings, then answers as `GET /config`.
/// Nothing is written when a relay URL is refused or a setting is locked
/// by its environment variable.
#[utoipa::path(
    put,
    path = "/config",
    operation_id = "remote_access_update_config",
    tag = "remote-access",
    request_body = ConfigUpdate,
    responses(
        (status = 200, description = "Settings and node state", body = ConfigView),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin, or the setting is set by its environment variable"),
        (status = 422, description = "A relay URL is not https: {\"error\": \"Validation failed\", \"details\": {\"relay_urls\": [...]}}")
    )
)]
pub(crate) async fn update_config(
    State(state): State<AppState>,
    AtLeast(admin): AdminUser,
    Json(body): Json<ConfigUpdate>,
) -> Response {
    let settings = Settings::from_state(&state);
    let relay_urls = body.relay_urls.map(cleaned);
    // `Mydia.Player.RemoteAccess.set_relay_urls/2`'s checks, before any write.
    if let Some(urls) = &relay_urls
        && let Some(bad) = urls
            .iter()
            .find(|u| !settings::relay_url_ok(u) || u.contains(','))
    {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({
                "error": "Validation failed",
                "details": { "relay_urls": [format!("{bad} is not an https URL")] },
            })),
        )
            .into_response();
    }
    for (wanted, def) in [
        (body.enabled.is_some(), &settings::ENABLED),
        (relay_urls.is_some(), &settings::RELAY_URLS),
    ] {
        if wanted && settings.env_controlled(def).is_some() {
            return settings_error(SettingsError::EnvControlled {
                key: def.key.to_owned(),
                env: "",
            });
        }
    }

    if let Some(enabled) = body.enabled
        && let Err(error) = settings
            .upsert(
                settings::ENABLED.key,
                if enabled { "true" } else { "false" },
                Some(admin.user_id),
            )
            .await
    {
        return settings_error(error);
    }
    if let Some(urls) = relay_urls {
        // An empty list removes the row, handing the choice back to mydia's
        // list.
        let written = if urls.is_empty() {
            match settings.delete_override(settings::RELAY_URLS.key).await {
                Err(SettingsError::NoOverride) => Ok(()),
                other => other.map(|_| ()),
            }
        } else {
            settings
                .upsert(
                    settings::RELAY_URLS.key,
                    &urls.join(","),
                    Some(admin.user_id),
                )
                .await
                .map(|_| ())
        };
        if let Err(error) = written {
            return settings_error(error);
        }
    }
    if let Some(urls) = body.direct_urls {
        let mut unique: Vec<String> = Vec::new();
        for url in cleaned(urls) {
            if !unique.contains(&url) {
                unique.push(url);
            }
        }
        let result = match remote(&state) {
            Ok(remote) => remote.set_direct_urls(unique).await.map_err(ApiError::from),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            return error.into_response();
        }
    }
    match config_view(&state).await {
        Ok(view) => Json(view).into_response(),
        Err(error) => error.into_response(),
    }
}
