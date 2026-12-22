//! REST routes under `/api/v1/vpn` (admins only). Thin: everything goes
//! through [`VpnService`].

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use mydia_settings::Settings;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::{OpenApi, ToSchema};

use crate::error::VpnError;
use crate::form::{self, SaveOutcome, VpnSettingsView};
use crate::proxy_form::{self, ProxySettingsView, ProxyTestResult};
use crate::service::{VpnConnectivityTest, VpnRestartResult, VpnService, VpnStatus};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/test", post(test_connectivity))
        .route("/restart", post(restart))
        .route("/settings", get(settings).put(save_settings))
        .route("/proxy", get(proxy).put(save_proxy))
        .route("/proxy/test", post(test_proxy))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        status,
        test_connectivity,
        restart,
        settings,
        save_settings,
        proxy,
        save_proxy,
        test_proxy
    ),
    components(schemas(
        VpnStatus,
        VpnConnectivityTest,
        VpnRestartResult,
        VpnSettingsView,
        ProxySettingsView,
        ProxyTestResult,
        SaveVpnRequest,
        SaveVpnResponse,
        SaveProxyRequest
    )),
    tags((name = "vpn", description = "Built-in VPN status and control"))
)]
pub(crate) struct Doc;

fn service(state: &AppState) -> Result<std::sync::Arc<VpnService>, ApiError> {
    VpnService::from_state(state).ok_or_else(|| VpnError::MissingService.into())
}

/// Current built-in VPN configuration and live Gluetun tunnel status.
#[utoipa::path(
    get,
    path = "/status",
    operation_id = "vpn_get_status",
    tag = "vpn",
    responses(
        (status = 200, description = "VPN status", body = VpnStatus),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn status(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<VpnStatus>, ApiError> {
    let vpn = service(&state)?;
    Ok(Json(vpn.status().await))
}

/// Tests live connectivity to the Gluetun control server and tunnel.
#[utoipa::path(
    post,
    path = "/test",
    operation_id = "vpn_test_connectivity",
    tag = "vpn",
    responses(
        (status = 200, description = "Connectivity check result", body = VpnConnectivityTest),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 503, description = "VPN disabled or Gluetun unreachable")
    )
)]
pub(crate) async fn test_connectivity(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<VpnConnectivityTest>, ApiError> {
    let vpn = service(&state)?;
    Ok(Json(vpn.test_connectivity().await?))
}

/// Restarts (cycles) the Gluetun VPN tunnel.
#[utoipa::path(
    post,
    path = "/restart",
    operation_id = "vpn_restart_tunnel",
    tag = "vpn",
    responses(
        (status = 200, description = "Tunnel restarted", body = VpnRestartResult),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin"),
        (status = 503, description = "VPN disabled or Gluetun unreachable")
    )
)]
pub(crate) async fn restart(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<VpnRestartResult>, ApiError> {
    let vpn = service(&state)?;
    Ok(Json(vpn.restart().await?))
}

/// The submitted fields of the VPN form, as text; a blank text field returns
/// to its default and a blank secret keeps the stored one. Fields left out are
/// not changed.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SaveVpnRequest {
    pub values: BTreeMap<String, String>,
    /// The user confirmed turning the VPN off.
    #[serde(default)]
    pub confirm_off: bool,
}

/// The submitted fields of the proxy form. Fields left out are not changed.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SaveProxyRequest {
    pub values: BTreeMap<String, String>,
}

/// Whether the form was saved; when it was not, either the refused fields or
/// that turning the VPN off has to be confirmed.
#[derive(Debug, Default, Serialize, ToSchema)]
pub(crate) struct SaveVpnResponse {
    pub saved: bool,
    /// Messages by field.
    pub errors: BTreeMap<String, String>,
    pub confirm_off: bool,
}

impl From<SaveOutcome> for SaveVpnResponse {
    fn from(outcome: SaveOutcome) -> Self {
        match outcome {
            SaveOutcome::Saved => Self {
                saved: true,
                ..Self::default()
            },
            SaveOutcome::Invalid(errors) => Self {
                errors,
                ..Self::default()
            },
            SaveOutcome::ConfirmOff => Self {
                confirm_off: true,
                ..Self::default()
            },
        }
    }
}

/// The built-in VPN's live status and settings form.
#[utoipa::path(
    get,
    path = "/settings",
    operation_id = "vpn_get_settings",
    tag = "vpn",
    responses(
        (status = 200, description = "The VPN's status and settings", body = VpnSettingsView),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn settings(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Result<Json<VpnSettingsView>, ApiError> {
    let dir = service(&state)?.gluetun_dir();
    Ok(Json(form::view(&state.config.current(), &dir)))
}

/// Saves the built-in VPN's settings and applies them. Nothing is written
/// while a field is refused or turning the VPN off is not confirmed.
#[utoipa::path(
    put,
    path = "/settings",
    operation_id = "vpn_save_settings",
    tag = "vpn",
    request_body = SaveVpnRequest,
    responses(
        (status = 200, description = "Whether it was saved, and if not why", body = SaveVpnResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn save_settings(
    State(state): State<AppState>,
    AtLeast(principal): AdminUser,
    Json(body): Json<SaveVpnRequest>,
) -> Result<Json<SaveVpnResponse>, ApiError> {
    let outcome = form::save(
        &Settings::from_state(&state),
        &state.config.current(),
        &body.values,
        body.confirm_off,
        Some(principal.user_id),
    )
    .await?;
    Ok(Json(outcome.into()))
}

/// The outbound proxy requests use, with its password masked.
#[utoipa::path(
    get,
    path = "/proxy",
    operation_id = "vpn_get_proxy",
    tag = "vpn",
    responses(
        (status = 200, description = "The proxy and its settings", body = ProxySettingsView),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn proxy(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Json<ProxySettingsView> {
    Json(proxy_form::view(&state.config.current()))
}

/// Saves the outbound proxy's settings. Nothing is written while a field is
/// refused.
#[utoipa::path(
    put,
    path = "/proxy",
    operation_id = "vpn_save_proxy",
    tag = "vpn",
    request_body = SaveProxyRequest,
    responses(
        (status = 200, description = "Whether it was saved, and if not why", body = SaveVpnResponse),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn save_proxy(
    State(state): State<AppState>,
    AtLeast(principal): AdminUser,
    Json(body): Json<SaveProxyRequest>,
) -> Result<Json<SaveVpnResponse>, ApiError> {
    let outcome = proxy_form::save(
        &Settings::from_state(&state),
        &state.config.current(),
        &body.values,
        Some(principal.user_id),
    )
    .await?;
    Ok(Json(outcome.into()))
}

/// Asks the metadata relay for its health through the configured proxy.
#[utoipa::path(
    post,
    path = "/proxy/test",
    operation_id = "vpn_test_proxy",
    tag = "vpn",
    responses(
        (status = 200, description = "The relay's answer, or what went wrong", body = ProxyTestResult),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn test_proxy(
    State(state): State<AppState>,
    AtLeast(_): AdminUser,
) -> Json<ProxyTestResult> {
    Json(proxy_form::test(&state.config.current()).await)
}
