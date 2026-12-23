//! Host-run OAuth device (PIN) flow (`Mydia.Plugins.DeviceFlow`).

use mydia_config::Config;
use mydia_events::EventBus;
use serde_json::Value;

use crate::error::{PluginError, PluginErrorType};
use crate::net_gate::{self, AuditMode, Endpoint, GateOptions};

const USER_AGENT: &str = "mydia-plugin-connect";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeResult {
    pub user_code: String,
    pub device_code: Option<String>,
    pub verification_url: Option<String>,
    pub interval_ms: u64,
    pub expires_in_s: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Codes {
    pub user_code: Option<String>,
    pub device_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollResult {
    Ok {
        access_token: String,
        external_user_id: Option<String>,
    },
    Pending,
    SlowDown,
    Expired,
    Denied,
    Failed(String),
}

/// Requests a user code from the descriptor's `code_url`.
pub async fn request_code(
    descriptor: &Value,
    client_id: Option<&str>,
    allowed_hosts: &[String],
    slug: &str,
    opts: &DeviceFlowOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<CodeResult, PluginError> {
    let code_url = descriptor
        .get("code_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if code_url.is_empty() {
        return Err(PluginError::invalid_manifest(
            "connection.code_url is required",
        ));
    }
    let url = render(code_url, client_id, &Codes::default());
    let method = request_method(descriptor);
    let (status, body) = send_request(
        descriptor,
        method,
        &url,
        allowed_hosts,
        slug,
        opts,
        events,
        config,
    )
    .await?;
    if status != 200 {
        return Err(PluginError::new(
            PluginErrorType::NetworkError,
            format!("device flow HTTP {status}"),
        ));
    }
    let data: Value = serde_json::from_slice(&body).map_err(|_| bad_response())?;
    let Some(user_code) = data.get("user_code").and_then(Value::as_str) else {
        return Err(PluginError::new(
            PluginErrorType::InvalidOutput,
            "device flow response has no user_code",
        ));
    };
    let device_code = data
        .get("device_code")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let verification_url = data
        .get("verification_url")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            descriptor
                .get("verification_url")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    let interval = data.get("interval").and_then(Value::as_u64).unwrap_or(5);
    let expires_in_s = data
        .get("expires_in")
        .and_then(Value::as_u64)
        .unwrap_or(900);
    Ok(CodeResult {
        user_code: user_code.to_owned(),
        device_code,
        verification_url,
        interval_ms: (interval.max(1)) * 1000,
        expires_in_s,
    })
}

/// Polls the descriptor's `poll_url` once.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate input of the call"
)]
pub async fn poll(
    descriptor: &Value,
    codes: &Codes,
    client_id: Option<&str>,
    allowed_hosts: &[String],
    slug: &str,
    opts: &DeviceFlowOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> PollResult {
    let poll_url = descriptor
        .get("poll_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let url = render(poll_url, client_id, codes);
    match send_request(
        descriptor,
        "GET",
        &url,
        allowed_hosts,
        slug,
        opts,
        events,
        config,
    )
    .await
    {
        Ok((200, body)) => classify_200(&body),
        Ok((429, _)) => PollResult::SlowDown,
        Ok((status, body)) if (400..500).contains(&status) => classify_4xx(&body),
        Ok((status, _)) => PollResult::Failed(format!("device flow HTTP {status}")),
        Err(error) => PollResult::Failed(error.message),
    }
}

fn classify_200(body: &[u8]) -> PollResult {
    let Ok(data) = serde_json::from_slice::<Value>(body) else {
        return PollResult::Pending;
    };
    if let Some(token) = data.get("access_token").and_then(Value::as_str)
        && !token.is_empty()
    {
        let external_user_id = data
            .get("account")
            .and_then(|a| a.get("id"))
            .map(|id| match id {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        return PollResult::Ok {
            access_token: token.to_owned(),
            external_user_id,
        };
    }
    if let Some(error) = data.get("error").and_then(Value::as_str) {
        return classify_error(error);
    }
    PollResult::Pending
}

fn classify_4xx(body: &[u8]) -> PollResult {
    match serde_json::from_slice::<Value>(body) {
        Ok(data) => data
            .get("error")
            .and_then(Value::as_str)
            .map_or(PollResult::Pending, classify_error),
        Err(_) => PollResult::Pending,
    }
}

fn classify_error(error: &str) -> PollResult {
    match error {
        "authorization_pending" => PollResult::Pending,
        "slow_down" => PollResult::SlowDown,
        "expired_token" => PollResult::Expired,
        "access_denied" => PollResult::Denied,
        _ => PollResult::Pending,
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeviceFlowOptions {
    pub allow_private: bool,
    pub timeout_ms: Option<u64>,
    pub max_bytes: Option<usize>,
}

#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate input of the call"
)]
async fn send_request(
    descriptor: &Value,
    method: &str,
    url: &str,
    allowed_hosts: &[String],
    slug: &str,
    opts: &DeviceFlowOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<(u16, Vec<u8>), PluginError> {
    let mut headers: Vec<(String, String)> = descriptor
        .get("headers")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter_map(|(k, v)| Some((k.to_ascii_lowercase(), v.as_str()?.to_owned())))
                .collect()
        })
        .unwrap_or_default();
    // Host headers win over manifest-declared ones.
    headers.retain(|(k, _)| k != "user-agent" && k != "accept");
    headers.push(("user-agent".to_owned(), USER_AGENT.to_owned()));
    headers.push(("accept".to_owned(), "application/json".to_owned()));
    let gate_opts = GateOptions {
        allowed_hosts: allowed_hosts.to_vec(),
        approved_endpoints: Vec::<Endpoint>::new(),
        slug: Some(slug.to_owned()),
        method: method.to_owned(),
        headers,
        body: None,
        max_bytes: opts.max_bytes.unwrap_or(1_048_576),
        timeout_ms: opts.timeout_ms.unwrap_or(10_000),
        allow_private: opts.allow_private,
        audit: AuditMode::Redacted,
    };
    let response = net_gate::request(url, &gate_opts, events, config).await?;
    Ok((response.status, response.body))
}

fn request_method(descriptor: &Value) -> &'static str {
    match descriptor.get("method").and_then(Value::as_str) {
        Some("POST") => "POST",
        _ => "GET",
    }
}

fn render(template: &str, client_id: Option<&str>, codes: &Codes) -> String {
    template
        .replace("{client_id}", client_id.unwrap_or(""))
        .replace("{user_code}", codes.user_code.as_deref().unwrap_or(""))
        .replace("{device_code}", codes.device_code.as_deref().unwrap_or(""))
}

fn bad_response() -> PluginError {
    PluginError::new(PluginErrorType::InvalidOutput, "bad device flow response")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    #[test]
    fn renders_templates_with_codes_and_client_id() {
        let codes = Codes {
            user_code: Some("ABC".into()),
            device_code: Some("DEV".into()),
        };
        assert_eq!(
            render(
                "https://x.test/{client_id}/{user_code}/{device_code}",
                Some("cid"),
                &codes
            ),
            "https://x.test/cid/ABC/DEV"
        );
        assert_eq!(
            render("https://x.test/{user_code}", None, &Codes::default()),
            "https://x.test/"
        );
    }

    #[test]
    fn classifies_poll_bodies() {
        assert!(matches!(
            classify_200(br#"{"access_token":"tok","account":{"id":7}}"#),
            PollResult::Ok { access_token, external_user_id: Some(id) } if access_token == "tok" && id == "7"
        ));
        assert_eq!(
            classify_200(br#"{"error":"authorization_pending"}"#),
            PollResult::Pending
        );
        assert_eq!(
            classify_4xx(br#"{"error":"expired_token"}"#),
            PollResult::Expired
        );
        assert_eq!(
            classify_4xx(br#"{"error":"access_denied"}"#),
            PollResult::Denied
        );
        assert_eq!(classify_200(b"{}"), PollResult::Pending);
    }
}
