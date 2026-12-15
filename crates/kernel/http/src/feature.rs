use axum::Router;
use mydia_db::Migration;
use utoipa::openapi::OpenApi;

use crate::AppState;

/// A vertical slice mounted by the server.
pub trait Feature: Send + Sync {
    /// Slice name; routes are nested under `/api/v1/{name}`.
    fn name(&self) -> &'static str;

    /// Routes relative to `/api/v1/{name}`.
    fn routes(&self) -> Router<AppState> {
        Router::new()
    }

    /// `OpenAPI` paths relative to `/api/v1/{name}`; the kernel adds the prefix.
    fn openapi(&self) -> OpenApi {
        OpenApi::default()
    }

    fn migrations(&self) -> Vec<Migration> {
        vec![]
    }
}
