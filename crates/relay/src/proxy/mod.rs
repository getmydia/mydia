//! The metadata proxy routes (TMDB, TVDB, music, `OpenLibrary`; Tasks 10-12)
//! and the proxy rate limit that guards the TMDB/TVDB ones.

pub mod proxy_rate_limit;

use axum::Router;

pub use proxy_rate_limit::proxy_rate_limit;

use crate::AppState;

/// The proxy routes. Empty until Tasks 10-12 fill it.
pub fn router() -> Router<AppState> {
    Router::new()
}
