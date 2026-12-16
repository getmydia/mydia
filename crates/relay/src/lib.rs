//! The mydia metadata relay: a Rust port of the Elixir `metadata-relay`.

pub mod cache;
pub mod config;
pub mod db;
pub mod ops;
pub mod state;
pub mod upstream;

pub use state::AppState;

/// The relay's router. Task 7 adds the middleware stack and the areas' routes.
pub fn build_app(state: AppState) -> axum::Router {
    axum::Router::new()
        .fallback(|| async { axum::http::StatusCode::NOT_FOUND })
        .with_state(state)
}
