//! Browser routes outside `/api`: the `/health` probe
//! (`MydiaWeb.HealthController`) and the `/admin` redirect
//! (`RedirectController.admin/2` behind `require_authenticated` and
//! `require_admin`).

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::SecondsFormat;
use mydia_http::AppState;
use mydia_http::auth::{AuthRejection, CurrentUser};
use serde_json::{Value, json};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/admin", get(admin))
}

/// Unauthenticated liveness probe for Docker health checks and load
/// balancers.
async fn health(State(state): State<AppState>) -> Json<Value> {
    Json(json!({
        "status": "ok",
        "service": "mydia",
        "version": env!("CARGO_PKG_VERSION"),
        "dev_mode": cfg!(debug_assertions),
        "timestamp": state.clock.now().to_rfc3339_opts(SecondsFormat::AutoSi, true),
    }))
}

fn redirect(status: StatusCode, to: &'static str) -> Response {
    (status, [(header::LOCATION, to)]).into_response()
}

/// Admins: 301 to `/admin/status`. Other signed-in users: 302 to `/`
/// (`EnsureRole`). Anonymous or bad credentials: 302 to `/auth/login`
/// (`EnsureAuthenticated`).
async fn admin(user: Result<CurrentUser, AuthRejection>) -> Response {
    match user {
        Ok(CurrentUser(p)) if p.is_admin() => {
            redirect(StatusCode::MOVED_PERMANENTLY, "/admin/status")
        }
        Ok(_) => redirect(StatusCode::FOUND, "/"),
        Err(_) => redirect(StatusCode::FOUND, "/auth/login"),
    }
}
