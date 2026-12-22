//! `/admin/config` redirects (`MydiaWeb.RedirectController`): admin pages
//! lived under `/admin/config` before they moved to flat `/admin/<slug>`
//! paths, and old bookmarks still point there.

use axum::Router;
use axum::extract::{Path, Query};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_http::AppState;
use mydia_http::auth::{AdminUser, AuthRejection};
use serde::Deserialize;

/// Admin page paths (the parity inventory's `page:/admin/*`, Elixir
/// `MydiaWeb.AdminNav`).
const ADMIN_PAGES: &[&str] = &[
    "api-keys",
    "clients",
    "custom-formats",
    "dashboard",
    "duplicates",
    "import-lists",
    "indexers",
    "jobs",
    "library-paths",
    "media-servers",
    "path-mappings",
    "plugins",
    "quality",
    "release-blacklist",
    "remote-access",
    "requests",
    "settings",
    "smart-space",
    "status",
    "storage-backends",
    "subtitle-providers",
    "trash",
    "users",
];

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/config", get(config_root))
        .route("/admin/config/{*slug}", get(config_slug))
}

#[derive(Deserialize)]
struct TabQuery {
    tab: Option<String>,
}

fn moved_permanently(path: &str) -> Response {
    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, path)]).into_response()
}

/// Anonymous (or bad credentials) goes to sign-in, as Elixir's
/// `require_authenticated`; a signed-in non-admin gets the 403.
fn refused(rejection: AuthRejection) -> Response {
    match rejection {
        AuthRejection::Forbidden | AuthRejection::MissingCsrf => rejection.into_response(),
        AuthRejection::Unauthorized | AuthRejection::Failure(_) => {
            (StatusCode::FOUND, [(header::LOCATION, "/auth/login")]).into_response()
        }
    }
}

/// `?tab=` values from when every admin page was one tabbed page.
async fn config_root(
    admin: Result<AdminUser, AuthRejection>,
    Query(q): Query<TabQuery>,
) -> Response {
    if let Err(rejection) = admin {
        return refused(rejection);
    }
    let path = match q.tab.as_deref() {
        Some("clients") => "/admin/clients",
        Some("indexers") => "/admin/indexers",
        Some("library") => "/admin/library-paths",
        Some("media_servers") => "/admin/media-servers",
        Some("remote_access") => "/admin/remote-access",
        Some("general") => "/admin/settings",
        _ => "/admin/quality",
    };
    moved_permanently(path)
}

/// `/admin/config/<slug>` to `/admin/<slug>` when that is an admin page.
async fn config_slug(
    admin: Result<AdminUser, AuthRejection>,
    Path(slug): Path<String>,
) -> Response {
    if let Err(rejection) = admin {
        return refused(rejection);
    }
    if ADMIN_PAGES.contains(&slug.as_str()) {
        moved_permanently(&format!("/admin/{slug}"))
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}
