//! The `requests` feature slice. See `AGENTS.md` for what it owns.

mod api;
pub mod entities;
mod error;
mod fulfillment;
pub mod service;

pub use error::RequestsError;
pub use service::{
    ApproveRequestInput, CreateRequestInput, FulfillmentContext, FulfillmentOutcome,
    MediaRequestView, RejectRequestInput, RequestFulfillmentHook, RequestMediaType,
    RequestStatsResponse, RequestStatus, RequestUserView, RequestsService, UserRequestStats,
};

use std::sync::Arc;

use axum::Router;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use utoipa::OpenApi as _;

/// The `requests` slice, mounted at `/api/v1/requests`.
#[derive(Debug, Default, Clone, Copy)]
pub struct RequestsFeature;

impl Feature for RequestsFeature {
    fn name(&self) -> &'static str {
        "requests"
    }

    fn routes(&self) -> Router<AppState> {
        api::routes()
    }

    fn openapi(&self) -> utoipa::openapi::OpenApi {
        api::Doc::openapi()
    }

    fn provide(&self, ctx: &ProvideCtx, services: &mut ServicesBuilder) -> Result<(), String> {
        let hook: Arc<dyn RequestFulfillmentHook> =
            Arc::new(fulfillment::LibraryRequestFulfillment::new(
                ctx.db.clone(),
                ctx.clock.clone(),
                ctx.events.clone(),
            ));
        if let Err(message) = services.insert::<dyn RequestFulfillmentHook>(hook) {
            tracing::warn!(%message, "RequestFulfillmentHook already provided; keeping it");
        }
        let svc = Arc::new(RequestsService::new(
            ctx.db.clone(),
            ctx.clock.clone(),
            ctx.events.clone(),
        ));
        services.insert::<RequestsService>(svc)
    }
}
