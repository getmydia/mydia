//! Metadata relay endpoint helpers (`Mydia.Metadata.metadata_relay_url/0`).

use mydia_config::Config;
use mydia_net::RawReply;
use serde_json::Value;

/// `Mydia.Metadata.metadata_relay_url/0`'s default.
pub const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";

/// `Mydia.Metadata.metadata_relay_url/0`: `METADATA_RELAY_URL`, else
/// [`DEFAULT_RELAY_URL`]. An explicitly empty variable stays empty, which the
/// senders report as not configured rather than posting anywhere.
#[must_use]
pub fn metadata_relay_url(config: &Config) -> String {
    match config.env_value("METADATA_RELAY_URL") {
        Some(value) => value.trim().trim_end_matches('/').to_owned(),
        None => DEFAULT_RELAY_URL.to_owned(),
    }
}

/// The answer body as JSON, or its text (`Value::Null` when empty).
pub(crate) fn reply_body(reply: &RawReply) -> Value {
    reply.json().unwrap_or_else(|| {
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        if text.is_empty() {
            Value::Null
        } else {
            Value::String(text)
        }
    })
}

/// The `Retry-After` header in seconds, `None` when absent or not an integer.
pub(crate) fn retry_after(reply: &RawReply) -> Option<u64> {
    reply
        .header("retry-after")
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// Whether a transport failure is a timeout.
pub(crate) fn is_timeout(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}
