//! Browser routes: the `/admin/devices` redirect
//! (`RedirectController.devices/2`, behind `require_authenticated` and
//! `require_admin`). Device management is a user action now, at `/devices`.

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_http::AppState;
use mydia_http::auth::{AdminUser, AuthRejection};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/admin/devices", get(admin_devices))
}

fn found(to: &'static str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to)]).into_response()
}

/// Admins: 302 to `/devices`. Other signed-in users: 302 to `/`
/// (`EnsureRole`). Anonymous or bad credentials: 302 to `/auth/login`.
async fn admin_devices(admin: Result<AdminUser, AuthRejection>) -> Response {
    match admin {
        Ok(_) => found("/devices"),
        Err(AuthRejection::Forbidden | AuthRejection::MissingCsrf) => found("/"),
        Err(AuthRejection::Unauthorized | AuthRejection::Failure(_)) => found("/auth/login"),
    }
}
