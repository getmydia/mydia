use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::{
    Json, Router,
    routing::{any, get},
};
use serde::Serialize;
use serde_json::json;
use tower_http::trace::TraceLayer;
use utoipa::ToSchema;

use crate::{ApiError, AppState, Feature, merged_openapi};

/// `BUILD_VERSION` at compile time.
const BUILD_VERSION: Option<&str> = option_env!("BUILD_VERSION");
/// `BUILD_COMMIT` at compile time.
const BUILD_COMMIT: Option<&str> = option_env!("BUILD_COMMIT");

/// `BUILD_VERSION` when set at compile time, `0.0.0-dev` otherwise (never the
/// crate version, which the player would read as a real release).
pub fn build_version() -> &'static str {
    BUILD_VERSION
        .filter(|version| !version.is_empty())
        .unwrap_or("0.0.0-dev")
}

/// `BUILD_COMMIT` when set and non-empty at compile time.
pub fn build_commit() -> Option<&'static str> {
    BUILD_COMMIT.filter(|commit| !commit.is_empty())
}

/// The version this binary was built as: [`build_version`] plus `*<first 7 of
/// BUILD_COMMIT>` when [`build_commit`] is set. Elixir's
/// `Mydia.System.app_version/0`; `/health`, `/api/v1/health`,
/// `mydia_build_info` and `serverCompatibility` all report it.
pub fn server_version() -> String {
    version_with(Some(build_version()), build_commit())
}

/// [`server_version`] for explicit build values.
fn version_with(version: Option<&str>, commit: Option<&str>) -> String {
    let base = version.filter(|v| !v.is_empty()).unwrap_or("0.0.0-dev");
    match commit.filter(|c| !c.is_empty()) {
        Some(commit) => format!("{base}*{}", commit.chars().take(7).collect::<String>()),
        None => base.to_owned(),
    }
}

/// Liveness probe response.
#[derive(Serialize, ToSchema)]
pub(crate) struct Health {
    status: &'static str,
    version: String,
}

/// Liveness probe.
#[utoipa::path(
    get,
    path = "/api/v1/health",
    operation_id = "http_health",
    tag = "kernel",
    responses((status = 200, description = "Server is up", body = Health))
)]
pub(crate) async fn health() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: server_version(),
    })
}

/// The merged `OpenAPI` document.
#[utoipa::path(
    get,
    path = "/api/v1/openapi.json",
    operation_id = "http_openapi_doc",
    tag = "kernel",
    responses((status = 200, description = "OpenAPI document", body = serde_json::Value))
)]
#[expect(
    dead_code,
    reason = "documentation anchor for utoipa; the route is a closure"
)]
pub(crate) fn openapi_doc() {}

async fn method_not_allowed() -> impl IntoResponse {
    let body =
        json!({ "error": { "code": "method_not_allowed", "message": "method not allowed" } });
    (StatusCode::METHOD_NOT_ALLOWED, Json(body))
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("no such API endpoint")
}

/// Builds the `/api` router: `GET /api/v1/health`, `GET /api/v1/openapi.json`,
/// every feature under `/api/v1/{name}`, every feature's legacy routes at
/// their absolute paths, and a JSON 404 for any other `/api/...` path.
///
/// Serving a SPA: the fallback here is attached to the `/api` subtree, not to
/// the router as a whole. The server should `.merge()` this router into its
/// own and add its SPA handler with `Router::fallback`; the merged router's
/// fallback only runs for paths outside `/api`, because the `/api/{*rest}`
/// wildcard route inside this router already claims everything beneath it.
pub fn api_router(state: AppState, features: &[Arc<dyn Feature>]) -> Router {
    let doc = Arc::new(merged_openapi(features));
    let mut v1: Router<AppState> = Router::new()
        .route("/health", get(health))
        .route("/events", get(crate::sse::events))
        .route(
            "/openapi.json",
            get(move || {
                let doc = Arc::clone(&doc);
                async move { Json(doc) }
            }),
        )
        .fallback(api_not_found)
        .method_not_allowed_fallback(method_not_allowed);
    for feature in features {
        // Each nest needs its own fallback, otherwise unknown paths below a
        // feature would get axum's empty 404.
        let routes = feature
            .routes()
            .fallback(api_not_found)
            .method_not_allowed_fallback(method_not_allowed);
        v1 = v1.nest(&format!("/{}", feature.name()), routes);
    }
    // Legacy routes are merged at the top level: their static paths outrank
    // the `/api/v1` nest's and `/api/{*rest}`'s wildcards.
    let legacy = features
        .iter()
        .fold(Router::new(), |router, f| router.merge(f.legacy_routes()));
    legacy
        .nest("/api/v1", v1)
        .method_not_allowed_fallback(method_not_allowed)
        .route("/api/", any(api_not_found))
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::{build_commit, build_version, server_version, version_with};

    #[test]
    fn version_defaults_and_commit_suffix() {
        assert_eq!(version_with(None, None), "0.0.0-dev");
        assert_eq!(version_with(Some(""), Some("")), "0.0.0-dev");
        assert_eq!(version_with(Some("0.16.0"), None), "0.16.0");
        assert_eq!(
            version_with(Some("0.16.0"), Some("0123456789abcdef")),
            "0.16.0*0123456"
        );
        assert_eq!(version_with(None, Some("abc")), "0.0.0-dev*abc");
    }

    #[test]
    fn build_helpers_reflect_the_compiled_values() {
        let expected_version = option_env!("BUILD_VERSION")
            .filter(|value| !value.is_empty())
            .unwrap_or("0.0.0-dev");
        assert_eq!(build_version(), expected_version);
        let expected_commit = option_env!("BUILD_COMMIT").filter(|value| !value.is_empty());
        assert_eq!(build_commit(), expected_commit);
        assert_eq!(
            server_version(),
            version_with(Some(expected_version), expected_commit)
        );
    }
}
