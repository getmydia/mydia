//! The metadata proxy routes (TMDB, TVDB, music, `OpenLibrary`; Tasks 10-12)
//! and the proxy rate limit that guards the TMDB/TVDB ones.

pub mod proxy_rate_limit;
pub mod tmdb;
pub mod tvdb;
pub mod tvdb_auth;

use axum::Router;

pub use proxy_rate_limit::proxy_rate_limit;

use crate::AppState;

/// The proxy routes (Task 12 adds music and `OpenLibrary`).
pub fn router() -> Router<AppState> {
    Router::new().merge(tmdb::routes()).merge(tvdb::routes())
}
