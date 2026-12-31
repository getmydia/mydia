//! TXT records under the node's `ts.net` name. Tailscale hosts that zone and
//! lets each node set the records of its own name, for exactly this use: its
//! own clients get their certificates the same way. `tailscale-rs` has no call
//! for it, so this opens a control connection of its own.

use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use serde::Serialize;
use tailscale::keys::NodeState;
use ts_capabilityversion::CapabilityVersion;
use ts_http_util::{ClientExt as _, ResponseExt as _};
use url::Url;

use crate::acme::TxtPublisher;

/// The answer comes once the record is visible, which can take a while.
const TIMEOUT: Duration = Duration::from_mins(2);

/// `tailcfg.SetDNSRequest`.
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SetDns<'a> {
    version: CapabilityVersion,
    node_key: String,
    name: &'a str,
    #[serde(rename = "Type")]
    kind: &'static str,
    value: &'a str,
}

/// Sets records with the node's own keys.
pub(super) struct TailnetDns {
    pub(super) control: Url,
    pub(super) keys: NodeState,
}

impl TailnetDns {
    async fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let node_key = self.keys.node_keys.public.to_string();
        let body = serde_json::to_vec(&SetDns {
            version: CapabilityVersion::CURRENT,
            node_key: node_key.clone(),
            name,
            kind: "TXT",
            value,
        })
        .map_err(|e| e.to_string())?;
        let url = self
            .control
            .join("machine/set-dns")
            .map_err(|e| e.to_string())?;
        let connection = ts_control::connect(&self.control, &self.keys.machine_keys)
            .await
            .map_err(|e| e.to_string())?;
        // Every request of a node goes to the same control server.
        let routing = (
            axum::http::HeaderName::from_static("ts-lb"),
            node_key
                .parse()
                .map_err(|_| "the node key is not a header value".to_owned())?,
        );
        let answer = connection
            .post(&url, [routing], Bytes::from(body).into())
            .await
            .map_err(|e| e.to_string())?;
        let status = answer.status();
        if status.is_success() {
            return Ok(());
        }
        let text = answer.collect_bytes().await.unwrap_or_default();
        let text: String = String::from_utf8_lossy(&text).chars().take(200).collect();
        Err(format!("it answered {status} {}", text.trim()))
    }
}

#[async_trait]
impl TxtPublisher for TailnetDns {
    async fn publish(&self, name: &str, value: &str) -> Result<(), String> {
        tokio::time::timeout(TIMEOUT, self.set(name, value))
            .await
            .unwrap_or_else(|_| Err("it took too long".to_owned()))
            .map_err(|error| format!("Tailscale did not set the DNS record: {error}"))
    }
}
