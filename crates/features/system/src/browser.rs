//! Browser routes outside `/api`: `/health`, `/metrics`, `/admin`,
//! `/admin/transcodes`, and `/admin/errors`.

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Json, Router};
use chrono::SecondsFormat;
use mydia_http::AppState;
use mydia_http::auth::{AuthRejection, CurrentUser};
use serde_json::{Value, json};

use crate::metrics;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/metrics", get(prometheus_metrics))
        .route("/admin", get(admin))
        .route("/admin/transcodes", get(admin_transcodes))
        .route("/admin/errors", any(admin_errors))
        .route("/admin/errors/{*rest}", any(admin_errors))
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

/// Prometheus text exposition (`GET /metrics`), off unless
/// `MYDIA_METRICS_ENABLED=true`.
async fn prometheus_metrics(State(state): State<AppState>) -> Response {
    match metrics::export(&state).await {
        Some(body) => (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            )],
            body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

fn redirect(status: StatusCode, to: &'static str) -> Response {
    (status, [(header::LOCATION, to)]).into_response()
}

fn admin_redirect(
    user: Result<CurrentUser, AuthRejection>,
    admin_status: StatusCode,
    to: &'static str,
) -> Response {
    match user {
        Ok(CurrentUser(p)) if p.is_admin() => redirect(admin_status, to),
        Ok(_) => redirect(StatusCode::FOUND, "/"),
        Err(_) => redirect(StatusCode::FOUND, "/auth/login"),
    }
}

/// Admins: 301 to `/admin/status`. Other signed-in users: 302 to `/`
/// (`EnsureRole`). Anonymous or bad credentials: 302 to `/auth/login`
/// (`EnsureAuthenticated`).
async fn admin(user: Result<CurrentUser, AuthRejection>) -> Response {
    admin_redirect(user, StatusCode::MOVED_PERMANENTLY, "/admin/status")
}

/// Admins: 301 to `/admin/dashboard` (`RedirectController.transcodes/2`).
async fn admin_transcodes(user: Result<CurrentUser, AuthRejection>) -> Response {
    admin_redirect(user, StatusCode::MOVED_PERMANENTLY, "/admin/dashboard")
}

/// Admin-only `ErrorTracker` entrypoint (`FORWARD /admin/errors`).
// SIMPLIFIED(route:FORWARD /admin/errors): redirects admins to `/admin/status`
// (while error-tracker data is exposed via `/api/v1/system/errors`); a full
// port serves a dedicated ErrorTracker UI page at `/admin/errors`.
async fn admin_errors(user: Result<CurrentUser, AuthRejection>) -> Response {
    admin_redirect(user, StatusCode::FOUND, "/admin/status")
}
