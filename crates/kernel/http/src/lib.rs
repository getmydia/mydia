//! HTTP kernel: the `Feature` trait, shared state, the service registry,
//! error mapping, the API router and the merged `OpenAPI` document.

pub mod auth;
mod csrf;
mod error;
mod feature;
pub mod media_auth;
pub mod metrics;
mod openapi;
mod origin;
mod router;
pub mod services;
mod settings;
mod sse;
mod state;
mod trace;

pub use csrf::CSRF_HEADER;
pub use error::{ApiError, InternalErrorDetail};
pub use feature::{BoxedFuture, Feature, ProvideCtx};
pub use openapi::merged_openapi;
pub use origin::{ClientIp, ListenerOrigin, public_origin, request_origin};
pub use router::{api_router, build_commit, build_version, server_version};
pub use settings::kernel_settings;
pub use sse::UNBUFFERED;
pub use state::AppState;
pub use trace::trace_layer;
