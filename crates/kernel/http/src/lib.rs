//! HTTP kernel: the `Feature` trait, shared state, the service registry,
//! error mapping, the API router and the merged `OpenAPI` document.

mod error;
mod feature;
mod openapi;
mod router;
pub mod services;
mod state;

pub use error::ApiError;
pub use feature::{Feature, ProvideCtx};
pub use openapi::merged_openapi;
pub use router::api_router;
pub use state::AppState;
