//! Shared runtime state for the built-in VPN (`Mydia.Vpn`, `Mydia.Vpn.Status`,
//! `Mydia.Vpn.Config`): proxy readiness, the Gluetun proxy credentials and the
//! reason a `proxy.target = vpn` request is refused.
//!
//! The `vpn` slice owns the Gluetun manager and gate and writes this state;
//! `mydia-net` reads it when routing, without depending on the slice.

use std::sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use mydia_config::{Config, SettingDef, SettingKind, Source};
use serde_json::Value;
use url::Url;

const VPN_ENABLED: SettingDef =
    SettingDef::new("vpn.enabled", "vpn", "Use the VPN", SettingKind::Bool)
        .env(&["MYDIA_VPN_SERVICE_PROVIDER"])
        .default("false");
const VPN_PROXY_PORT: SettingDef =
    SettingDef::new("vpn.proxy_port", "vpn", "vpn.proxy_port", SettingKind::Int)
        .env(&["MYDIA_VPN_PROXY_PORT"])
        .default("47801");

/// The default Gluetun HTTP proxy port (`Schema.Vpn`).
pub const DEFAULT_VPN_PROXY_PORT: u16 = 47_801;

/// The `proxy.target = vpn` refusal when no VPN is configured.
pub const VPN_NOT_CONFIGURED_MESSAGE: &str =
    "Proxy target is the built-in VPN but the VPN is not configured";
/// The fallback refusal when no gate has published a reason.
pub const VPN_DOWN_MESSAGE: &str = "Built-in VPN is not connected";
/// The initial refusal while the tunnel connects.
pub const VPN_CONNECTING_MESSAGE: &str = "Built-in VPN is connecting";
/// The refusal when the proxy side of the leak check detected a leak.
pub const PROXY_LEAK_DETECTED_MESSAGE: &str =
    "Proxy leak check failed; requests that use the built-in VPN are refused";

/// The VPN's layered proxy settings, read from the `vpn` section of the
/// config (`Mydia.Net.Proxy.resolve/3` with `target: :vpn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VpnProxySettings {
    pub enabled: bool,
    pub proxy_port: u16,
}

/// Reads `vpn.enabled` and `vpn.proxy_port` from the layered config. A
/// non-blank `MYDIA_VPN_SERVICE_PROVIDER` implies enabled, matching
/// `Mydia.Config.Env.VpnEnv`.
pub fn vpn_proxy_settings(config: &Config) -> VpnProxySettings {
    let enabled = {
        let resolved = config.resolve_def(&VPN_ENABLED);
        if resolved.source == Source::Env {
            resolved
                .value
                .as_ref()
                .and_then(Value::as_str)
                .is_none_or(|value| !value.trim().is_empty())
        } else {
            config
                .typed(&VPN_ENABLED)
                .and_then(|value| value.as_bool())
                .unwrap_or(false)
        }
    };
    let proxy_port = config
        .typed(&VPN_PROXY_PORT)
        .and_then(|value| value.as_i64())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|port| *port >= 1)
        .unwrap_or(DEFAULT_VPN_PROXY_PORT);
    VpnProxySettings {
        enabled,
        proxy_port,
    }
}

/// gluetun's loopback HTTP proxy URL for `port`.
#[allow(
    clippy::expect_used,
    reason = "a loopback URL with a numeric port always parses"
)]
pub fn proxy_url(port: u16) -> Url {
    Url::parse(&format!("http://127.0.0.1:{port}/"))
        .expect("a loopback HTTP URL with a valid port parses")
}

#[derive(Debug, Clone, Default)]
struct GateState {
    ready: bool,
    headers: Vec<(String, String)>,
    blocking_message: Option<String>,
}

static STATE: OnceLock<RwLock<GateState>> = OnceLock::new();

fn state() -> &'static RwLock<GateState> {
    STATE.get_or_init(|| RwLock::new(GateState::default()))
}

fn read() -> RwLockReadGuard<'static, GateState> {
    state().read().unwrap_or_else(PoisonError::into_inner)
}

fn write() -> RwLockWriteGuard<'static, GateState> {
    state().write().unwrap_or_else(PoisonError::into_inner)
}

/// Whether gluetun's proxy may carry requests: the tunnel is up and the proxy
/// side of the leak check passed (`Mydia.Vpn.proxy_ready?/0`).
pub fn proxy_ready() -> bool {
    read().ready
}

/// Writes readiness, skipping a no-op change.
pub fn put_proxy_ready(ready: bool) {
    let mut guard = write();
    if guard.ready != ready {
        guard.ready = ready;
    }
}

/// The `proxy-authorization` header for gluetun's proxy, or empty when the
/// gate has not published credentials (`Mydia.Vpn.proxy_headers/0`).
pub fn proxy_headers() -> Vec<(String, String)> {
    let guard = read();
    if guard.headers.len() == 1 && guard.headers[0].0 == "proxy-authorization" {
        guard.headers.clone()
    } else {
        Vec::new()
    }
}

/// Writes the proxy credentials (`Mydia.Vpn.put_proxy_headers/2`).
pub fn put_proxy_headers(headers: Vec<(String, String)>) {
    let mut guard = write();
    if guard.headers != headers {
        guard.headers = headers;
    }
}

/// The refusal reason published by the gate, or `None`.
pub fn blocking_message() -> Option<String> {
    read().blocking_message.clone()
}

/// Replaces the refusal reason.
pub fn put_blocking_message(message: Option<String>) {
    let mut guard = write();
    if guard.blocking_message != message {
        guard.blocking_message = message;
    }
}

/// Atomically publishes readiness, credentials and the refusal reason.
pub fn put_state(ready: bool, headers: Vec<(String, String)>, blocking_message: Option<String>) {
    let mut guard = write();
    guard.ready = ready;
    if guard.headers != headers {
        guard.headers = headers;
    }
    guard.blocking_message = blocking_message;
}

/// Clears every published value (tests and full shutdown).
#[doc(hidden)]
pub fn reset() {
    let mut guard = write();
    *guard = GateState::default();
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    use mydia_config::{LoadOptions, load};
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;
    use std::collections::HashMap;
    use std::path::PathBuf;

    async fn config(env: &[(&str, &str)]) -> Config {
        let db = TestDb::migrated(Backend::Sqlite).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent.yml"),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>(),
        };
        load(&opts, db.db()).await.unwrap()
    }

    #[tokio::test]
    async fn vpn_proxy_settings_follow_the_config() {
        let off = config(&[]).await;
        assert_eq!(
            vpn_proxy_settings(&off),
            VpnProxySettings {
                enabled: false,
                proxy_port: 47_801
            }
        );
        let on = config(&[
            ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
            ("MYDIA_VPN_PROXY_PORT", "49001"),
        ])
        .await;
        assert_eq!(
            vpn_proxy_settings(&on),
            VpnProxySettings {
                enabled: true,
                proxy_port: 49_001
            }
        );
    }

    #[test]
    fn state_round_trips_and_headers_need_proxy_authorization() {
        reset();
        assert!(!proxy_ready());
        assert!(proxy_headers().is_empty());
        put_proxy_ready(true);
        assert!(proxy_ready());
        put_blocking_message(Some("why".to_owned()));
        assert_eq!(blocking_message().as_deref(), Some("why"));
        put_proxy_headers(vec![("x".to_owned(), "y".to_owned())]);
        assert!(proxy_headers().is_empty());
        put_proxy_headers(vec![(
            "proxy-authorization".to_owned(),
            "Basic abc".to_owned(),
        )]);
        assert_eq!(proxy_headers().len(), 1);
        put_state(false, Vec::new(), Some("down".to_owned()));
        assert!(!proxy_ready());
        assert!(proxy_headers().is_empty());
        assert_eq!(blocking_message().as_deref(), Some("down"));
        reset();
    }
}
