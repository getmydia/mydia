//! `POST /api/v1/system/feedback`, the SPA's "Send feedback" dialog
//! (`UserAuth`'s `submit_feedback`). A failure names its cause in `code`, so
//! the dialog can say what to do next.

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use mydia_http::AppState;
use mydia_http::auth::CurrentUser;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{FeedbackError, FeedbackType, submit};
use crate::hooks::InstanceIdentity;

#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct SendFeedbackRequest {
    #[serde(rename = "type")]
    feedback_type: FeedbackType,
    /// Not blank, at most 4096 bytes.
    message: String,
    /// How to reach the sender, in any form they like.
    contact: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FeedbackFailure {
    error: FeedbackFailureDetail,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FeedbackFailureDetail {
    code: FeedbackFailureCode,
    message: String,
    /// Seconds to wait, when `rate_limited` and the relay said.
    retry_after: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FeedbackFailureCode {
    Disabled,
    Invalid,
    RateLimited,
    Unavailable,
    Failed,
}

/// A refused request: its status and the body that says why.
#[derive(Debug)]
pub(crate) struct Refusal {
    status: StatusCode,
    error: FeedbackFailureDetail,
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let body = FeedbackFailure { error: self.error };
        (self.status, Json(body)).into_response()
    }
}

/// A body that is not the form's: not JSON, or a field is missing or unknown.
impl From<JsonRejection> for Refusal {
    fn from(rejection: JsonRejection) -> Self {
        tracing::debug!(error = %rejection.body_text(), "unreadable feedback request");
        Self {
            status: rejection.status(),
            error: FeedbackFailureDetail {
                code: FeedbackFailureCode::Invalid,
                message: "the request is not valid feedback".to_owned(),
                retry_after: None,
            },
        }
    }
}

impl From<FeedbackError> for Refusal {
    fn from(error: FeedbackError) -> Self {
        let (status, code) = match &error {
            FeedbackError::Disabled => (StatusCode::FORBIDDEN, FeedbackFailureCode::Disabled),
            FeedbackError::BlankMessage | FeedbackError::MessageTooLong => (
                StatusCode::UNPROCESSABLE_ENTITY,
                FeedbackFailureCode::Invalid,
            ),
            FeedbackError::RateLimited { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                FeedbackFailureCode::RateLimited,
            ),
            FeedbackError::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                FeedbackFailureCode::Unavailable,
            ),
            FeedbackError::Failed => (StatusCode::BAD_GATEWAY, FeedbackFailureCode::Failed),
        };
        let retry_after = match &error {
            FeedbackError::RateLimited { retry_after } => *retry_after,
            _ => None,
        };
        Self {
            status,
            error: FeedbackFailureDetail {
                code,
                message: error.to_string(),
                retry_after,
            },
        }
    }
}

/// Sends feedback to the Mydia developer, through the metadata relay.
#[utoipa::path(
    post,
    path = "/feedback",
    operation_id = "system_send_feedback",
    tag = "system",
    request_body = SendFeedbackRequest,
    responses(
        (status = 204, description = "Sent"),
        (status = 400, description = "Not JSON", body = FeedbackFailure),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Feedback is turned off; a missing CSRF header is also a 403, with the authentication errors' body", body = FeedbackFailure),
        (status = 413, description = "Too large a request", body = FeedbackFailure),
        (status = 415, description = "No JSON content type", body = FeedbackFailure),
        (status = 422, description = "A blank or too long message, or an unknown type", body = FeedbackFailure),
        (status = 429, description = "Too much feedback sent", body = FeedbackFailure),
        (status = 502, description = "The relay failed or did not answer", body = FeedbackFailure),
        (status = 503, description = "The relay takes no feedback now", body = FeedbackFailure)
    )
)]
pub(crate) async fn send_feedback(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    request: Result<Json<SendFeedbackRequest>, JsonRejection>,
) -> Result<StatusCode, Refusal> {
    let Json(request) = request?;
    let identity = state.services.get::<dyn InstanceIdentity>();
    submit(
        &state.config.current(),
        identity.as_deref(),
        request.feedback_type,
        request.message,
        request.contact,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
