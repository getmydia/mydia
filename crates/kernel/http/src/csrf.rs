//! CSRF protection for cookie sessions: unsafe methods must carry
//! `x-mydia-csrf: 1`. Bearer and API-key requests are exempt.

use std::convert::Infallible;

use axum::Json;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::Route;
use mydia_core::auth::AuthMethod;
use serde_json::json;
use tower::{Layer, Service};

use crate::AppState;
use crate::auth::resolve;

/// The header the SPA client always sends.
pub const CSRF_HEADER: &str = "x-mydia-csrf";

fn is_safe(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

async fn check(
    axum::extract::State(state): axum::extract::State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    if is_safe(req.method()) {
        return next.run(req).await;
    }
    let (mut parts, body) = req.into_parts();
    // Shares the extension cache with the extractors: one authentication.
    let principal = match resolve(&mut parts, &state).await {
        Ok(p) => p,
        Err(failure) => return failure.into_response(),
    };
    let needs_header = principal.is_some_and(|p| p.method == AuthMethod::Session);
    let has_header = parts
        .headers
        .get(CSRF_HEADER)
        .is_some_and(|v| v.as_bytes() == b"1");
    if needs_header && !has_header {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "error": "Forbidden", "message": "Missing CSRF header" })),
        )
            .into_response();
    }
    next.run(Request::from_parts(parts, body)).await
}

/// Rejects unsafe requests authenticated by the session cookie that lack
/// the CSRF header. Takes the state because it authenticates lazily.
pub fn csrf_layer(
    state: AppState,
) -> impl Layer<
    Route,
    Service = impl Service<Request, Response = Response, Error = Infallible, Future: Send>
              + Clone
              + Send
              + Sync
              + 'static,
> + Clone
+ Send
+ Sync
+ 'static {
    from_fn_with_state(state, check)
}
