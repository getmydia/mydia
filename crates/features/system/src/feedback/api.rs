//! `POST /api/v1/system/feedback`, the SPA's "Send feedback" dialog
//! (`UserAuth`'s `submit_feedback`). A failure names its cause in `code`, so
//! the dialog can say what to do next.

use axum::Json;
use axum::extract::State;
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

impl IntoResponse for FeedbackError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::Disabled => (StatusCode::FORBIDDEN, FeedbackFailureCode::Disabled),
            Self::BlankMessage | Self::MessageTooLong => (
                StatusCode::UNPROCESSABLE_ENTITY,
                FeedbackFailureCode::Invalid,
            ),
            Self::RateLimited { .. } => (
                StatusCode::TOO_MANY_REQUESTS,
                FeedbackFailureCode::RateLimited,
            ),
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                FeedbackFailureCode::Unavailable,
            ),
            Self::Failed => (StatusCode::BAD_GATEWAY, FeedbackFailureCode::Failed),
        };
        let retry_after = match &self {
            Self::RateLimited { retry_after } => *retry_after,
            _ => None,
        };
        let error = FeedbackFailureDetail {
            code,
            message: self.to_string(),
            retry_after,
        };
        (status, Json(FeedbackFailure { error })).into_response()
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
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Feedback is turned off", body = FeedbackFailure),
        (status = 422, description = "Blank or too long a message", body = FeedbackFailure),
        (status = 429, description = "Too much feedback sent", body = FeedbackFailure),
        (status = 502, description = "The relay failed or did not answer", body = FeedbackFailure),
        (status = 503, description = "The relay takes no feedback now", body = FeedbackFailure)
    )
)]
pub(crate) async fn send_feedback(
    State(state): State<AppState>,
    CurrentUser(_): CurrentUser,
    Json(request): Json<SendFeedbackRequest>,
) -> Result<StatusCode, FeedbackError> {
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
