//! REST routes under `/api/v1/vpn` (admins only). Thin: everything goes
//! through [`VpnService`].

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use utoipa::OpenApi;

use crate::error::VpnError;
use crate::service::{VpnConnectivityTest, VpnRestartResult, VpnService, VpnStatus};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/status", get(status))
        .route("/test", post(test_connectivity))
        .route("/restart", post(restart))
}

#[derive(OpenApi)]
#[openapi(
    paths(status, test_connectivity, restart),
    components(schemas(VpnStatus, VpnConnectivityTest, VpnRestartResult)),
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
