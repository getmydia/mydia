//! `Mydia.Feedback`: sends user feedback to the metadata relay.
//!
//! `enabled` is the in-app affordance switch (`feedback.enabled`, default
//! on); `submit` validates the form's fields; `send` attaches the instance id
//! and server version to them and posts them to
//! `<METADATA_RELAY_URL>/feedback` in [`sender`]. The route is in `api`.

pub(crate) mod api;
pub mod sender;

use mydia_config::Config;
use mydia_core::error::{Classify, ErrorKind};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::hooks::InstanceIdentity;
use crate::settings::FEEDBACK_ENABLED;

/// The relay's limit on `message`, in bytes
/// (`UserAuth.validate_feedback_message_bytes/1`).
pub const MAX_MESSAGE_BYTES: usize = 4096;

/// `Mydia.Feedback.enabled?/0`: whether the in-app feedback affordance is
/// shown. Defaults on, as does an unusable stored value.
#[must_use]
pub fn enabled(config: &Config) -> bool {
    config
        .typed(&FEEDBACK_ENABLED)
        .and_then(|value| value.as_bool())
        .unwrap_or(true)
}

/// The feedback form's fields (`feedback_changeset`'s `type`, `message` and
/// `contact`). Missing fields are sent as JSON `null`, as Elixir's normalized
/// map.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedbackInput {
    /// `bug`, `idea` or `question`.
    #[serde(rename = "type")]
    pub feedback_type: Option<String>,
    pub message: Option<String>,
    pub contact: Option<String>,
}

/// `Mydia.Feedback.send/1`: attaches the instance id (from the remote access
/// config through [`InstanceIdentity`], null without one) and the server
/// version, then posts to the relay. Returns the relay's feedback id on a
/// 201.
pub async fn send(
    config: &Config,
    identity: Option<&dyn InstanceIdentity>,
    input: FeedbackInput,
) -> Result<String, sender::SendError> {
    let instance_id = match identity {
        Some(identity) => identity.instance_id().await,
        None => None,
    };
    let payload = serde_json::json!({
        "type": input.feedback_type,
        "message": input.message,
        "contact": input.contact,
        "instance_id": instance_id,
        "mydia_version": crate::compat::server_version(),
    });
    sender::post(config, &payload).await
}

/// What a piece of feedback is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackType {
    Bug,
    Idea,
    Question,
}

impl FeedbackType {
    fn as_str(self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Idea => "idea",
            Self::Question => "question",
        }
    }
}

/// Why feedback was not sent, as far as its sender can act on it. The relay's
/// own answer is logged by [`sender`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeedbackError {
    #[error("feedback is turned off")]
    Disabled,
    #[error("message can't be blank")]
    BlankMessage,
    #[error("message should be at most {MAX_MESSAGE_BYTES} bytes")]
    MessageTooLong,
    #[error("feedback is rate limited")]
    RateLimited { retry_after: Option<u64> },
    #[error("feedback service is temporarily unavailable")]
    Unavailable,
    #[error("could not send feedback")]
    Failed,
}

impl Classify for FeedbackError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Disabled => ErrorKind::Forbidden,
            Self::BlankMessage | Self::MessageTooLong => ErrorKind::Invalid,
            Self::RateLimited { .. } | Self::Unavailable | Self::Failed => ErrorKind::Unavailable,
        }
    }
}

impl From<sender::SendError> for FeedbackError {
    fn from(error: sender::SendError) -> Self {
        match error {
            sender::SendError::RateLimited { retry_after } => Self::RateLimited { retry_after },
            sender::SendError::ServiceUnavailable => Self::Unavailable,
            sender::SendError::ValidationError(_)
            | sender::SendError::HttpError { .. }
            | sender::SendError::Timeout
            | sender::SendError::RequestFailed(_) => Self::Failed,
        }
    }
}

/// `UserAuth`'s `submit_feedback`: checks the form and sends it, unless
/// feedback is turned off.
pub async fn submit(
    config: &Config,
    identity: Option<&dyn InstanceIdentity>,
    feedback_type: FeedbackType,
    message: String,
    contact: Option<String>,
) -> Result<(), FeedbackError> {
    if !enabled(config) {
        return Err(FeedbackError::Disabled);
    }
    if message.trim().is_empty() {
        return Err(FeedbackError::BlankMessage);
    }
    if message.len() > MAX_MESSAGE_BYTES {
        return Err(FeedbackError::MessageTooLong);
    }
    let input = FeedbackInput {
        feedback_type: Some(feedback_type.as_str().to_owned()),
        message: Some(message),
        contact: contact.filter(|contact| !contact.trim().is_empty()),
    };
    send(config, identity, input).await?;
    Ok(())
}
