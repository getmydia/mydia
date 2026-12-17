//! VPN service: Gluetun HTTP control API client and proxy URL resolution.
//!
//! SIMPLIFIED(vpn): the Gluetun container supervisor, settings-file writer,
//! leak-check gate and proxy-readiness lifecycle (`Mydia.Vpn.Manager` /
//! `Supervisor` / `Gate`) are not ported yet; this slice queries the control
//! API and resolves proxy URLs against a Gluetun instance managed out of
//! process (Phase 5).

use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant};

use mydia_config::ConfigHandle;
use mydia_http::AppState;
use mydia_net::Client;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::error::VpnError;
use crate::settings;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);

/// Current configuration and live Gluetun tunnel status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnStatus {
    /// Whether the built-in VPN is enabled.
    pub enabled: bool,
    /// Whether Gluetun reports the tunnel as `running`.
    pub connected: bool,
    /// Tunnel state (`"off"`, `"running"`, `"stopped"`, `"unreachable"`, ...).
    pub tunnel_status: String,
    /// Normalized VPN service provider, if configured.
    pub provider: Option<String>,
    /// Normalized VPN protocol (`"openvpn"` or `"wireguard"`), if configured.
    pub vpn_type: Option<String>,
    /// Whether port forwarding is enabled in configuration.
    pub port_forwarding: bool,
    /// Configured Gluetun control server port.
    pub control_port: u16,
    /// Configured Gluetun HTTP proxy port.
    pub proxy_port: u16,
    /// Loopback HTTP proxy URL (`http://127.0.0.1:<proxy_port>`) when enabled.
    pub proxy_url: Option<String>,
    /// Public IP reported by Gluetun when connected.
    pub public_ip: Option<String>,
    /// Forwarded port reported by Gluetun when port forwarding is active.
    pub forwarded_port: Option<u16>,
    /// Diagnostic message if Gluetun could not be queried.
    pub error: Option<String>,
}

/// Result of a live Gluetun connectivity check (`POST /api/v1/vpn/test`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnConnectivityTest {
    /// True when Gluetun is reachable and the tunnel status is `"running"`.
    pub ok: bool,
    /// Tunnel status reported by Gluetun.
    pub tunnel_status: String,
    /// Public IP reported by Gluetun when connected.
    pub public_ip: Option<String>,
    /// Forwarded port reported by Gluetun when port forwarding is active.
    pub forwarded_port: Option<u16>,
    /// Loopback HTTP proxy URL when enabled.
    pub proxy_url: Option<String>,
    /// Round-trip duration in milliseconds.
    pub latency_ms: u64,
}

/// Result of cycling the Gluetun tunnel (`POST /api/v1/vpn/restart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnRestartResult {
    /// True once Gluetun accepted the stop and start cycle.
    pub restarted: bool,
    /// Tunnel status reported after restarting.
    pub tunnel_status: String,
}

/// Gluetun control API client and configuration reader, registered in
/// [`mydia_http::services::Services`] by [`crate::VpnFeature`].
#[derive(Clone)]
pub struct VpnService {
    config: ConfigHandle,
    net: Client,
    control_url_override: Arc<RwLock<Option<String>>>,
}

impl std::fmt::Debug for VpnService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VpnService")
            .field("control_url", &self.control_url())
            .finish_non_exhaustive()
    }
}

impl VpnService {
    /// Creates a [`VpnService`] reading `vpn.*` from `config` and using
    /// [`Client::direct`] for Gluetun control calls.
    pub fn new(config: ConfigHandle) -> Self {
        Self {
            config,
            net: Client::direct(),
            control_url_override: Arc::new(RwLock::new(None)),
        }
    }

    /// Creates a [`VpnService`] with an explicit Gluetun control server base
    /// URL (intended for tests against a mock HTTP server).
    pub fn with_control_url(config: ConfigHandle, control_url: impl Into<String>) -> Self {
        Self {
            config,
            net: Client::direct(),
            control_url_override: Arc::new(RwLock::new(Some(normalize_base_url(
                &control_url.into(),
            )))),
        }
    }

    /// Overrides (or clears with `None`) the Gluetun control server base URL.
    pub fn set_control_url(&self, control_url: Option<String>) {
        let mut guard = self
            .control_url_override
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *guard = control_url.map(|u| normalize_base_url(&u));
    }

    /// Looks up the shared [`VpnService`] from [`AppState::services`].
    pub fn from_state(state: &AppState) -> Option<Arc<Self>> {
        state.services.get::<Self>()
    }

    /// Whether the built-in VPN is enabled.
    pub fn is_enabled(&self) -> bool {
        settings::is_enabled(&self.config.current())
    }

    /// Effective Gluetun control server port.
    pub fn control_port(&self) -> u16 {
        settings::control_port(&self.config.current())
    }

    /// Effective Gluetun HTTP proxy port.
    pub fn proxy_port(&self) -> u16 {
        settings::proxy_port(&self.config.current())
    }

    /// Gluetun control server base URL (the test override if set, otherwise
    /// `http://127.0.0.1:<control_port>`).
    pub fn control_url(&self) -> String {
        let override_url = self
            .control_url_override
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        override_url.unwrap_or_else(|| format!("http://127.0.0.1:{}", self.control_port()))
    }

    /// Gluetun HTTP proxy URL (`http://127.0.0.1:<proxy_port>`) when enabled.
    pub fn proxy_url(&self) -> Option<String> {
        self.proxy_url_for_host("127.0.0.1")
    }

    /// Gluetun HTTP proxy URL on `host` (`http://<host>:<proxy_port>`) when
    /// enabled.
    pub fn proxy_url_for_host(&self, host: &str) -> Option<String> {
        let cfg = self.config.current();
        if !settings::is_enabled(&cfg) {
            return None;
        }
        let host = host.trim();
        let host = if host.is_empty() { "127.0.0.1" } else { host };
        Some(format!("http://{host}:{}", settings::proxy_port(&cfg)))
    }

    /// Queries Gluetun `GET /v1/vpn/status` and returns its `"status"` string.
    pub async fn gluetun_status(&self) -> Result<String, VpnError> {
        let url = format!("{}/v1/vpn/status", self.control_url());
        let body = self.net.get_json(&url, CONTROL_TIMEOUT).await?;
        extract_required_string(&body, "status")
    }

    /// Queries Gluetun `GET /v1/publicip/ip` and returns its `"public_ip"`.
    pub async fn gluetun_public_ip(&self) -> Result<Option<String>, VpnError> {
        let url = format!("{}/v1/publicip/ip", self.control_url());
        let body = self.net.get_json(&url, CONTROL_TIMEOUT).await?;
        extract_optional_string(&body, "public_ip")
    }

    /// Queries Gluetun `GET /v1/portforward` and returns its `"port"` (`0` or
    /// `null` becomes `None`).
    pub async fn gluetun_forwarded_port(&self) -> Result<Option<u16>, VpnError> {
        let url = format!("{}/v1/portforward", self.control_url());
        let body = self.net.get_json(&url, CONTROL_TIMEOUT).await?;
        extract_optional_port(&body, "port")
    }

    /// Returns the combined configuration and live Gluetun tunnel status.
    /// When the VPN is disabled, Gluetun is not contacted (`tunnel_status` is
    /// `"off"`). When enabled and Gluetun is unreachable, `error` carries the
    /// diagnostic without failing the status response.
    pub async fn status(&self) -> VpnStatus {
        let cfg = self.config.current();
        let enabled = settings::is_enabled(&cfg);
        let provider = settings::provider(&cfg);
        let vpn_type = settings::vpn_type(&cfg);
        let port_forwarding = settings::port_forwarding(&cfg);
        let control_port = settings::control_port(&cfg);
        let proxy_port = settings::proxy_port(&cfg);
        let proxy_url = enabled.then(|| format!("http://127.0.0.1:{proxy_port}"));

        if !enabled {
            return VpnStatus {
                enabled: false,
                connected: false,
                tunnel_status: "off".to_owned(),
                provider,
                vpn_type,
                port_forwarding,
                control_port,
                proxy_port,
                proxy_url: None,
                public_ip: None,
                forwarded_port: None,
                error: None,
            };
        }

        match self.gluetun_status().await {
            Ok(tunnel_status) => {
                let connected = tunnel_status == "running";
                let (public_ip, error) = if connected {
                    match self.gluetun_public_ip().await {
                        Ok(ip) => (ip, None),
                        Err(err) => (None, Some(err.to_string())),
                    }
                } else {
                    (None, None)
                };
                let forwarded_port = if connected && port_forwarding {
                    self.gluetun_forwarded_port().await.ok().flatten()
                } else {
                    None
                };
                VpnStatus {
                    enabled: true,
                    connected,
                    tunnel_status,
                    provider,
                    vpn_type,
                    port_forwarding,
                    control_port,
                    proxy_port,
                    proxy_url,
                    public_ip,
                    forwarded_port,
                    error,
                }
            }
            Err(err) => VpnStatus {
                enabled: true,
                connected: false,
                tunnel_status: "unreachable".to_owned(),
                provider,
                vpn_type,
                port_forwarding,
                control_port,
                proxy_port,
                proxy_url,
                public_ip: None,
                forwarded_port: None,
                error: Some(err.to_string()),
            },
        }
    }

    /// Tests live connectivity against Gluetun's control server.
    pub async fn test_connectivity(&self) -> Result<VpnConnectivityTest, VpnError> {
        let cfg = self.config.current();
        if !settings::is_enabled(&cfg) {
            return Err(VpnError::Disabled);
        }
        let port_forwarding = settings::port_forwarding(&cfg);
        let proxy_url = settings::proxy_url(&cfg);
        let started = Instant::now();

        let tunnel_status = self.gluetun_status().await?;
        let ok = tunnel_status == "running";
        let public_ip = if ok {
            self.gluetun_public_ip().await?
        } else {
            None
        };
        let forwarded_port = if ok && port_forwarding {
            self.gluetun_forwarded_port().await.ok().flatten()
        } else {
            None
        };
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(VpnConnectivityTest {
            ok,
            tunnel_status,
            public_ip,
            forwarded_port,
            proxy_url,
            latency_ms,
        })
    }

    /// Cycles the VPN tunnel via Gluetun's `/v1/vpn/status` endpoint
    /// (`"stopped"` -> `"running"`).
    pub async fn restart(&self) -> Result<VpnRestartResult, VpnError> {
        if !self.is_enabled() {
            return Err(VpnError::Disabled);
        }
        let url = format!("{}/v1/vpn/status", self.control_url());
        self.set_gluetun_status(&url, "stopped").await?;
        let reply_body = self.set_gluetun_status(&url, "running").await?;

        let tunnel_status = extract_optional_string(&reply_body, "status")
            .ok()
            .flatten()
            .unwrap_or_else(|| "running".to_owned());

        Ok(VpnRestartResult {
            restarted: true,
            tunnel_status,
        })
    }

    async fn set_gluetun_status(&self, url: &str, target: &str) -> Result<Value, VpnError> {
        let reply = self
            .net
            .post_json(url, &json!({ "status": target }), CONTROL_TIMEOUT)
            .await?;
        if !(200..300).contains(&reply.status) {
            return Err(VpnError::ControlHttp {
                status: reply.status,
                message: format!("status transition to `{target}` failed"),
            });
        }
        Ok(reply.body)
    }
}

fn normalize_base_url(url: &str) -> String {
    url.trim().trim_end_matches('/').to_owned()
}

fn extract_required_string(body: &Value, key: &str) -> Result<String, VpnError> {
    let Some(obj) = body.as_object() else {
        return Err(VpnError::InvalidResponse("expected JSON object".to_owned()));
    };
    let Some(value) = obj.get(key).and_then(Value::as_str) else {
        return Err(VpnError::InvalidResponse(format!(
            "missing string field `{key}`"
        )));
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(VpnError::InvalidResponse(format!(
            "blank string field `{key}`"
        )));
    }
    Ok(trimmed.to_owned())
}

fn extract_optional_string(body: &Value, key: &str) -> Result<Option<String>, VpnError> {
    let Some(obj) = body.as_object() else {
        return Err(VpnError::InvalidResponse("expected JSON object".to_owned()));
    };
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(VpnError::InvalidResponse(format!(
            "expected string or null for `{key}`"
        ))),
    }
}

fn extract_optional_port(body: &Value, key: &str) -> Result<Option<u16>, VpnError> {
    let Some(obj) = body.as_object() else {
        return Err(VpnError::InvalidResponse("expected JSON object".to_owned()));
    };
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => {
            let Some(port) = n.as_u64() else {
                return Err(VpnError::InvalidResponse(format!(
                    "expected non-negative integer for `{key}`"
                )));
            };
            if port == 0 {
                return Ok(None);
            }
            let port = u16::try_from(port).map_err(|_| {
                VpnError::InvalidResponse(format!("port `{port}` out of range for `{key}`"))
            })?;
            Ok(Some(port))
        }
        Some(_) => Err(VpnError::InvalidResponse(format!(
            "expected integer or null for `{key}`"
        ))),
    }
}
