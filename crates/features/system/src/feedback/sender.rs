//! `Mydia.Feedback.Sender`: posts feedback to the metadata relay's
//! `POST /feedback`.

use std::time::Duration;

use mydia_config::Config;
use mydia_net::{Client, NetError, RawReply, RawRequest};
use serde_json::Value;

use crate::relay::{is_timeout, metadata_relay_url, reply_body, retry_after};

/// `@timeout` in Elixir.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// Why sending feedback failed (`Sender.post/1`'s error terms).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SendError {
    /// HTTP 400: `errors` from the answer, or the answer itself.
    #[error("feedback validation failed")]
    ValidationError(Value),
    /// HTTP 429.
    #[error("feedback rate limited")]
    RateLimited { retry_after: Option<u64> },
    /// HTTP 404 or 503.
    #[error("feedback service unavailable")]
    ServiceUnavailable,
    /// Any other HTTP status.
    #[error("feedback failed with HTTP {status}")]
    HttpError { status: u16, body: Value },
    #[error("feedback request timed out")]
    Timeout,
    #[error("feedback request failed: {0}")]
    RequestFailed(String),
}

/// Sends `payload` to `<relay>/feedback`, returning the relay's feedback id
/// on a 201 (`"unknown"` when the relay named none).
pub async fn post(config: &Config, payload: &Value) -> Result<String, SendError> {
    let url = format!("{}/feedback", metadata_relay_url(config));
    let net = Client::new(config);
    let reply = net
        .raw(RawRequest::post_json(url, payload.clone(), TIMEOUT))
        .await
        .map_err(|error| match error {
            NetError::Request(ref message) if is_timeout(message) => {
                tracing::warn!("Feedback request timed out");
                SendError::Timeout
            }
            other => {
                tracing::error!(reason = %other, "Feedback request failed");
                SendError::RequestFailed(other.to_string())
            }
        })?;

    match reply.status {
        201 => {
            let id = extract_id(&reply);
            tracing::debug!(response = ?reply_body(&reply), "Feedback sent successfully");
            Ok(id)
        }
        400 => {
            let response = reply_body(&reply);
            tracing::warn!(response = ?response, "Feedback validation failed");
            Err(SendError::ValidationError(extract_validation_errors(
                &response,
            )))
        }
        429 => {
            let retry_after = retry_after(&reply);
            tracing::warn!(retry_after, "Feedback rate limited");
            Err(SendError::RateLimited { retry_after })
        }
        404 | 503 => {
            tracing::warn!(status = reply.status, "Feedback service unavailable");
            Err(SendError::ServiceUnavailable)
        }
        status => {
            let body = reply_body(&reply);
            tracing::error!(
                status,
                body = ?body,
                "Feedback failed with unexpected HTTP status"
            );
            Err(SendError::HttpError { status, body })
        }
    }
}

/// `extract_id/1`: the relay's `id`, or `"unknown"`.
fn extract_id(reply: &RawReply) -> String {
    match reply.json().and_then(|body| body.get("id").cloned()) {
        Some(Value::String(id)) => id,
        Some(Value::Null | Value::Bool(false)) | None => "unknown".to_owned(),
        Some(other) => other.to_string(),
    }
}

/// `extract_validation_errors/1`: the answer's `errors`, else the answer.
fn extract_validation_errors(response: &Value) -> Value {
    match response {
        Value::Object(map) => match map.get("errors") {
            Some(value) if !value.is_null() && *value != Value::Bool(false) => value.clone(),
            _ => response.clone(),
        },
        _ => response.clone(),
    }
}
