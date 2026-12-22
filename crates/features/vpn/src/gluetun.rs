//! Reads gluetun's control server (`/v1/...`, `X-API-Key` auth)
//! (`Mydia.Vpn.GluetunClient`).

use std::time::Duration;

use mydia_net::{Client, Method, NetError, RawRequest};
use serde_json::Value;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Why a Gluetun control request failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GluetunError {
    HttpStatus(u16),
    Message(String),
    InvalidJson,
}

impl std::fmt::Display for GluetunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "gluetun answered {status}"),
            Self::Message(message) => write!(f, "{message}"),
            Self::InvalidJson => write!(f, "gluetun sent an invalid response"),
        }
    }
}

/// A client for one gluetun control server base URL + API key.
#[derive(Debug, Clone)]
pub struct GluetunClient {
    net: Client,
    base_url: String,
    api_key: String,
}

impl GluetunClient {
    pub fn new(base_url: &str, api_key: &str) -> Self {
        Self {
            net: Client::direct(),
            base_url: base_url.trim().trim_end_matches('/').to_owned(),
            api_key: api_key.trim().to_owned(),
        }
    }

    /// `GET /v1/vpn/status` -> `status`.
    pub async fn vpn_status(&self) -> Result<Option<String>, GluetunError> {
        let value = self.get("/v1/vpn/status", "status").await?;
        Ok(value.and_then(|v| v.as_str().map(str::to_owned)))
    }

    /// `GET /v1/publicip/ip` -> `public_ip`.
    pub async fn public_ip(&self) -> Result<Option<String>, GluetunError> {
        let value = self.get("/v1/publicip/ip", "public_ip").await?;
        Ok(value.and_then(|v| v.as_str().map(str::to_owned)))
    }

    /// `GET /v1/portforward` -> `port` (`null` or absent is `0`).
    pub async fn forwarded_port(&self) -> Result<i64, GluetunError> {
        let value = self.get("/v1/portforward", "port").await?;
        Ok(match value {
            Some(Value::Number(number)) => number
                .as_i64()
                .or_else(|| number.as_u64().and_then(|n| i64::try_from(n).ok()))
                .unwrap_or(0),
            _ => 0,
        })
    }

    async fn get(&self, path: &str, key: &str) -> Result<Option<Value>, GluetunError> {
        let url = format!("{}{path}", self.base_url);
        let request = RawRequest::get(url, TIMEOUT).header("x-api-key", self.api_key.clone());
        let reply = self.net.raw(request).await.map_err(|error| match error {
            NetError::Request(message) | NetError::Url(message) => GluetunError::Message(message),
            other => GluetunError::Message(other.to_string()),
        })?;
        if reply.status != 200 {
            return Err(GluetunError::HttpStatus(reply.status));
        }
        // Gluetun encodes with json.Encoder and may not send a JSON content
        // type, so parse the raw body regardless of headers.
        let body: Value =
            serde_json::from_slice(&reply.body).map_err(|_| GluetunError::InvalidJson)?;
        let object = body.as_object().ok_or(GluetunError::InvalidJson)?;
        Ok(object.get(key).cloned())
    }
}

/// A PUT request to change the control server's VPN status. Kept separate so
/// tests can assert the method gluetun expects.
pub fn status_write_request(url: &str, api_key: &str, target: &str) -> RawRequest {
    RawRequest::method(Method::Put, url, TIMEOUT)
        .json(serde_json::json!({ "status": target }))
        .header("x-api-key", api_key)
}
