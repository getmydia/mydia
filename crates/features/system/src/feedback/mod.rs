//! `Mydia.Feedback`: sends user feedback to the metadata relay.
//!
//! `enabled` is the in-app affordance switch (`feedback.enabled`, default
//! on); `send` attaches the instance id and server version to the form's
//! fields and posts them to `<METADATA_RELAY_URL>/feedback` in
//! [`sender`].

pub mod sender;

use mydia_config::Config;
use serde::{Deserialize, Serialize};

use crate::hooks::InstanceIdentity;
use crate::settings::FEEDBACK_ENABLED;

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
