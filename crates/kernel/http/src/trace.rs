//! Request tracing for the routers.

use std::time::Duration;

use axum::http::StatusCode;
use tower_http::classify::ServerErrorsFailureClass;
use tower_http::trace::{
    DefaultMakeSpan, DefaultOnBodyChunk, DefaultOnEos, DefaultOnFailure, DefaultOnRequest,
    DefaultOnResponse, HttpMakeClassifier, OnFailure, TraceLayer,
};
use tracing::{Level, Span};

/// `TraceLayer::new_for_http` that logs a 503 at debug: it is a deliberate
/// answer ("not ready, ask again"), which a player polls for every few seconds.
pub fn trace_layer() -> TraceLayer<
    HttpMakeClassifier,
    DefaultMakeSpan,
    DefaultOnRequest,
    DefaultOnResponse,
    DefaultOnBodyChunk,
    DefaultOnEos,
    LogFailure,
> {
    TraceLayer::new_for_http().on_failure(LogFailure)
}

/// Logs a failed response as `tower_http` does, a 503 at debug.
#[derive(Debug, Clone, Copy)]
pub struct LogFailure;

impl OnFailure<ServerErrorsFailureClass> for LogFailure {
    fn on_failure(&mut self, failure: ServerErrorsFailureClass, latency: Duration, span: &Span) {
        let level = match failure {
            ServerErrorsFailureClass::StatusCode(StatusCode::SERVICE_UNAVAILABLE) => Level::DEBUG,
            _ => Level::ERROR,
        };
        DefaultOnFailure::new()
            .level(level)
            .on_failure(failure, latency, span);
    }
}
