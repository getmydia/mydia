use std::sync::Arc;

use axum::{
    Json, Router,
    routing::{any, get},
};
use serde_json::{Value, json};
use tower_http::trace::TraceLayer;

use crate::{ApiError, AppState, Feature, merged_openapi};

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION") }))
}

async fn api_not_found() -> ApiError {
    ApiError::not_found("no such API endpoint")
}

/// Builds the `/api` router: `GET /api/v1/health`, `GET /api/v1/openapi.json`,
/// every feature under `/api/v1/{name}`, and a JSON 404 for any other
/// `/api/...` path.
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
        .route(
            "/openapi.json",
            get(move || {
                let doc = Arc::clone(&doc);
                async move { Json(doc) }
            }),
        )
        .fallback(api_not_found);
    for feature in features {
        // Each nest needs its own fallback, otherwise unknown paths below a
        // feature would get axum's empty 404.
        let routes = feature.routes().fallback(api_not_found);
        v1 = v1.nest(&format!("/{}", feature.name()), routes);
    }
    Router::new()
        .nest("/api/v1", v1)
        .route("/api", any(api_not_found))
        .route("/api/{*rest}", any(api_not_found))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
