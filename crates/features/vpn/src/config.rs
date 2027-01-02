//! The built-in VPN's settings (`Mydia.Vpn.Config`), built from the layered
//! runtime config's `vpn` section and `built_in_torrent.through_vpn`.
//!
//! Pure: callers pass the config and environment snapshots, so tests never
//! touch global env. The environment is read only for the reserved-variable
//! warnings, `VPN_INTERFACE` and `env_vpn_names`.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use mydia_config::Config;
use serde_json::Value;

use crate::settings::{self as vpn_settings, DEFAULT_CONTROL_PORT, DEFAULT_PROXY_PORT};

/// Where gluetun lives when the manager is not given another directory.
pub const DEFAULT_GLUETUN_DIR: &str = "/config/gluetun";
/// The built-in torrent client's static listen port fallback.
pub const DEFAULT_PORT: u16 = 51_413;
/// The built-in torrent client's rqbit API port.
pub const DEFAULT_API_PORT: u16 = 3_030;

// The VPN runs whether or not the built-in torrent client does; only these
// `built_in_torrent` values are read here (Elixir `Manager.build_config/2`).
// The downloads slice owns their SettingDefs and depends on this one, so they
// are read by name, layer by layer as it reads them: a value one layer cannot
// use falls through to the next, and both slices always agree on whether
// torrents are tunneled.
const THROUGH_VPN_ENV: &str = "TORRENT_THROUGH_VPN";
const LISTEN_PORT_ENV: &str = "TORRENT_PORT";
const API_PORT_ENV: &str = "TORRENT_API_PORT";
const BUILT_IN_TORRENT_PREFIX: &str = "built_in_torrent.";

/// The VPN form's fields, in the settings-file allowlist order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VpnField {
    Provider,
    Type,
    OpenvpnUser,
    OpenvpnPassword,
    WireguardPrivateKey,
    WireguardAddresses,
    ServerCountries,
    ServerRegions,
    ServerCities,
    ServerHostnames,
    PortForwarding,
    ControlPort,
    ProxyPort,
}

impl VpnField {
    /// The `VPN_*` variable that sets this field (`Schema.Vpn.env_vars/0`).
    pub fn env_var(self) -> &'static str {
        match self {
            Self::Provider => "VPN_SERVICE_PROVIDER",
            Self::Type => "VPN_TYPE",
            Self::OpenvpnUser => "VPN_OPENVPN_USER",
            Self::OpenvpnPassword => "VPN_OPENVPN_PASSWORD",
            Self::WireguardPrivateKey => "VPN_WIREGUARD_PRIVATE_KEY",
            Self::WireguardAddresses => "VPN_WIREGUARD_ADDRESSES",
            Self::ServerCountries => "VPN_SERVER_COUNTRIES",
            Self::ServerRegions => "VPN_SERVER_REGIONS",
            Self::ServerCities => "VPN_SERVER_CITIES",
            Self::ServerHostnames => "VPN_SERVER_HOSTNAMES",
            Self::PortForwarding => "VPN_PORT_FORWARDING",
            Self::ControlPort => "VPN_CONTROL_PORT",
            Self::ProxyPort => "VPN_PROXY_PORT",
        }
    }
    /// The gluetun key for a field (`SettingsFile.@fields`).
    pub fn gluetun_key(self) -> &'static str {
        match self {
            VpnField::Provider => "VPN_SERVICE_PROVIDER",
            VpnField::Type => "VPN_TYPE",
            VpnField::OpenvpnUser => "OPENVPN_USER",
            VpnField::OpenvpnPassword => "OPENVPN_PASSWORD",
            VpnField::WireguardPrivateKey => "WIREGUARD_PRIVATE_KEY",
            VpnField::WireguardAddresses => "WIREGUARD_ADDRESSES",
            VpnField::ServerCountries => "SERVER_COUNTRIES",
            VpnField::ServerRegions => "SERVER_REGIONS",
            VpnField::ServerCities => "SERVER_CITIES",
            VpnField::ServerHostnames => "SERVER_HOSTNAMES",
            VpnField::PortForwarding => "VPN_PORT_FORWARDING",
            VpnField::ControlPort => "CONTROL_PORT",
            VpnField::ProxyPort => "PROXY_PORT",
        }
    }
}

/// Every field this slice's schema covers (including `enabled`, which shares
/// `VPN_SERVICE_PROVIDER`).
pub fn all_env_vars() -> Vec<&'static str> {
    let mut vars: Vec<&'static str> = vec![
        "VPN_SERVICE_PROVIDER",
        "VPN_TYPE",
        "VPN_OPENVPN_USER",
        "VPN_OPENVPN_PASSWORD",
        "VPN_WIREGUARD_PRIVATE_KEY",
        "VPN_WIREGUARD_ADDRESSES",
        "VPN_SERVER_COUNTRIES",
        "VPN_SERVER_REGIONS",
        "VPN_SERVER_CITIES",
        "VPN_SERVER_HOSTNAMES",
        "VPN_PORT_FORWARDING",
        "VPN_CONTROL_PORT",
        "VPN_PROXY_PORT",
    ];
    vars.sort_unstable();
    vars.dedup();
    vars
}

/// The `vpn` section's values (`Schema.Vpn`), as `Config.from_runtime/4` sees
/// them: identifiers normalized, blank strings absent, effective ports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnSection {
    pub enabled: bool,
    pub provider: Option<String>,
    pub r#type: Option<String>,
    pub openvpn_user: Option<String>,
    pub openvpn_password: Option<String>,
    pub wireguard_private_key: Option<String>,
    pub wireguard_addresses: Option<String>,
    pub server_countries: Option<String>,
    pub server_regions: Option<String>,
    pub server_cities: Option<String>,
    pub server_hostnames: Option<String>,
    pub port_forwarding: bool,
    pub control_port: u16,
    pub proxy_port: u16,
}

impl Default for VpnSection {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: None,
            r#type: None,
            openvpn_user: None,
            openvpn_password: None,
            wireguard_private_key: None,
            wireguard_addresses: None,
            server_countries: None,
            server_regions: None,
            server_cities: None,
            server_hostnames: None,
            port_forwarding: false,
            control_port: DEFAULT_CONTROL_PORT,
            proxy_port: DEFAULT_PROXY_PORT,
        }
    }
}

impl VpnSection {
    pub fn from_config(config: &Config) -> Self {
        Self {
            enabled: vpn_settings::is_enabled(config),
            provider: vpn_settings::provider(config),
            r#type: vpn_settings::vpn_type(config),
            openvpn_user: vpn_settings::openvpn_user(config),
            openvpn_password: vpn_settings::openvpn_password(config),
            wireguard_private_key: vpn_settings::wireguard_private_key(config),
            wireguard_addresses: vpn_settings::wireguard_addresses(config),
            server_countries: vpn_settings::server_countries(config),
            server_regions: vpn_settings::server_regions(config),
            server_cities: vpn_settings::server_cities(config),
            server_hostnames: vpn_settings::server_hostnames(config),
            port_forwarding: vpn_settings::port_forwarding(config),
            control_port: vpn_settings::control_port(config),
            proxy_port: vpn_settings::proxy_port(config),
        }
    }

    /// The value written to gluetun's settings file for `field` (port
    /// forwarding is `on` only when true; blank values are left out).
    pub fn settings_file_value(&self, field: VpnField) -> Option<String> {
        let blank_to_none = |value: &Option<String>| {
            value
                .as_ref()
                .filter(|value| !value.trim().is_empty())
                .cloned()
        };
        match field {
            VpnField::Provider => blank_to_none(&self.provider),
            VpnField::Type => blank_to_none(&self.r#type),
            VpnField::OpenvpnUser => blank_to_none(&self.openvpn_user),
            VpnField::OpenvpnPassword => blank_to_none(&self.openvpn_password),
            VpnField::WireguardPrivateKey => blank_to_none(&self.wireguard_private_key),
            VpnField::WireguardAddresses => blank_to_none(&self.wireguard_addresses),
            VpnField::ServerCountries => blank_to_none(&self.server_countries),
            VpnField::ServerRegions => blank_to_none(&self.server_regions),
            VpnField::ServerCities => blank_to_none(&self.server_cities),
            VpnField::ServerHostnames => blank_to_none(&self.server_hostnames),
            VpnField::PortForwarding => self.port_forwarding.then(|| "on".to_owned()),
            VpnField::ControlPort => Some(self.control_port.to_string()),
            VpnField::ProxyPort => Some(self.proxy_port.to_string()),
        }
    }
}

/// The fields written to the settings file, in the root-side loop's allowlist
/// order.
pub const SETTINGS_FILE_FIELDS: &[VpnField] = &[
    VpnField::Provider,
    VpnField::Type,
    VpnField::OpenvpnUser,
    VpnField::OpenvpnPassword,
    VpnField::WireguardPrivateKey,
    VpnField::WireguardAddresses,
    VpnField::ServerCountries,
    VpnField::ServerRegions,
    VpnField::ServerCities,
    VpnField::ServerHostnames,
    VpnField::PortForwarding,
];

/// A config warning shown on the admin panel (`Mydia.Vpn.Status` warnings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VpnWarning {
    ReservedVariable(String),
    MovedConfigKey { old: String, new: String },
    SettingsWriteFailed(String),
    StartFailed(String),
}

/// Gluetun variables Mydia sets itself (`Mydia.Vpn.Config.@reserved`).
const RESERVED: &[&str] = &[
    "HTTP_CONTROL_SERVER_ADDRESS",
    "HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE",
    "HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH",
    "DNS_ADDRESS",
    "DNS_SERVER",
    "HTTPPROXY",
    "HTTPPROXY_LISTENING_ADDRESS",
    "HTTPPROXY_STEALTH",
    "HTTPPROXY_USER",
    "HTTPPROXY_PASSWORD",
    "FIREWALL",
    "FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT",
    "OPENVPN_PROCESS_USER",
    "OPENVPN_ROOT",
];
const RESERVED_PREFIXES: &[&str] = &["FIREWALL_", "HTTPPROXY_"];
const PASSED_THROUGH: &[&str] = &["FIREWALL_VPN_INPUT_PORTS"];

/// The built-in VPN's config (`Mydia.Vpn.Config`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnConfig {
    pub enabled: bool,
    pub provider: Option<String>,
    pub r#type: Option<String>,
    pub section: VpnSection,
    pub interface: String,
    pub env_vpn_names: Vec<String>,
    pub gluetun_dir: PathBuf,
    pub tunnel_torrents: bool,
    /// The static listen port the built-in client falls back to.
    pub port: u16,
    pub control_port: u16,
    pub proxy_port: u16,
    pub api_port: u16,
    pub warnings: Vec<VpnWarning>,
}

/// Options for [`VpnConfig::from_config`], mirroring `Config.from_runtime/4`.
#[derive(Debug, Clone, Default)]
pub struct ConfigOptions {
    pub port: Option<u16>,
    pub api_port: Option<u16>,
    pub gluetun_dir: Option<PathBuf>,
    pub moved_keys: Vec<(String, String)>,
}

impl VpnConfig {
    /// Builds the VPN config from the layered config (`from_runtime/4`).
    pub fn from_config(config: &Config, opts: ConfigOptions) -> Self {
        let section = VpnSection::from_config(config);
        let env = config.env_snapshot();
        let through_vpn = built_in_bool(config, "through_vpn", THROUGH_VPN_ENV);
        let port = opts
            .port
            .or_else(|| built_in_int(config, "listen_port", LISTEN_PORT_ENV))
            .filter(|port| *port > 0)
            .unwrap_or(DEFAULT_PORT);
        let api_port = opts
            .api_port
            .or_else(|| built_in_int(config, "api_port", API_PORT_ENV))
            .filter(|port| *port > 0)
            .unwrap_or(DEFAULT_API_PORT);
        let interface = match present(env.get("VPN_INTERFACE").map(String::as_str)) {
            Some(interface) => interface,
            None => {
                if section.r#type.as_deref() == Some("wireguard") {
                    "wg0".to_owned()
                } else {
                    "tun0".to_owned()
                }
            }
        };
        let mut warnings: Vec<VpnWarning> = reserved_warnings(&env);
        warnings.extend(
            opts.moved_keys
                .iter()
                .map(|(old, new)| VpnWarning::MovedConfigKey {
                    old: old.clone(),
                    new: new.clone(),
                }),
        );
        Self {
            enabled: section.enabled,
            provider: section.provider.clone(),
            r#type: section.r#type.clone(),
            interface,
            env_vpn_names: env_vpn_names(&env),
            gluetun_dir: opts
                .gluetun_dir
                .unwrap_or_else(|| PathBuf::from(DEFAULT_GLUETUN_DIR)),
            tunnel_torrents: through_vpn != Some(false),
            port,
            control_port: section.control_port,
            proxy_port: section.proxy_port,
            api_port,
            section,
            warnings,
        }
    }

    /// What the manager compares to decide whether a reload replaces the VPN
    /// gate (`Config.restart_key/1`).
    pub fn restart_key(&self) -> RestartKey {
        if !self.enabled {
            return RestartKey::Off;
        }
        RestartKey::On(Box::new(RestartConfig {
            provider: self.provider.clone(),
            r#type: self.r#type.clone(),
            section: self.section.clone(),
            interface: self.interface.clone(),
            env_vpn_names: self.env_vpn_names.clone(),
            gluetun_dir: self.gluetun_dir.clone(),
            tunnel_torrents: self.tunnel_torrents,
            port: self.tunnel_torrents.then_some(self.port),
            control_port: self.control_port,
            proxy_port: self.proxy_port,
            api_port: self.api_port,
        }))
    }

    /// The base URL of gluetun's control server (`control_url/1`).
    pub fn control_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.control_port)
    }

    /// gluetun's HTTP proxy as `(host, port)` (`proxy_tuple/1`).
    pub fn proxy_port(&self) -> u16 {
        self.proxy_port
    }

    /// The `proxy-authorization` header for gluetun's proxy, from
    /// `<gluetun_dir>/proxyauth` (`user:password`), or `None` when missing,
    /// unreadable or malformed.
    pub fn proxy_auth_headers(gluetun_dir: &Path) -> Option<Vec<(String, String)>> {
        let body = std::fs::read_to_string(gluetun_dir.join("proxyauth")).ok()?;
        let trimmed = body.trim();
        let (user, password) = trimmed.split_once(':')?;
        if user.is_empty() || password.is_empty() {
            return None;
        }
        let encoded = base64::engine::general_purpose::STANDARD
            .encode(format!("{user}:{password}").as_bytes());
        Some(vec![(
            "proxy-authorization".to_owned(),
            format!("Basic {encoded}"),
        )])
    }
}

/// Restart comparison key (`RestartKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestartKey {
    Off,
    On(Box<RestartConfig>),
}

/// The VPN portion of the restart key, minus warnings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartConfig {
    pub provider: Option<String>,
    pub r#type: Option<String>,
    pub section: VpnSection,
    pub interface: String,
    pub env_vpn_names: Vec<String>,
    pub gluetun_dir: PathBuf,
    pub tunnel_torrents: bool,
    pub port: Option<u16>,
    pub control_port: u16,
    pub proxy_port: u16,
    pub api_port: u16,
}

/// The first layer (environment, stored row, YAML) whose value parses.
fn built_in_value<T>(
    config: &Config,
    field: &str,
    env_var: &str,
    parse: impl Fn(&str) -> Option<T>,
) -> Option<T> {
    let key = format!("{BUILT_IN_TORRENT_PREFIX}{field}");
    let env = config.env_value(env_var).and_then(|raw| parse(raw.trim()));
    env.or_else(|| {
        config
            .stored_rows_with_prefix(BUILT_IN_TORRENT_PREFIX)
            .get(&key)
            .and_then(|raw| parse(raw.trim()))
    })
    .or_else(|| {
        let raw = match config.yaml_raw("built_in_torrent")?.get(field)? {
            Value::String(text) => text.trim().to_owned(),
            Value::Null => return None,
            other => other.to_string(),
        };
        parse(&raw)
    })
}

fn built_in_bool(config: &Config, field: &str, env_var: &str) -> Option<bool> {
    built_in_value(config, field, env_var, |raw| {
        match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        }
    })
}

fn built_in_int(config: &Config, field: &str, env_var: &str) -> Option<u16> {
    built_in_value(config, field, env_var, |raw| {
        raw.parse::<u16>().ok().filter(|port| *port > 0)
    })
}

fn present(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// `VPN_*` variables the section has no field for, under the names the user set,
/// sorted.
fn env_vpn_names(env: &HashMap<String, String>) -> Vec<String> {
    let covered = all_env_vars();
    let mut names: Vec<String> = env
        .iter()
        .filter(|(name, value)| {
            name.starts_with("VPN_")
                && !covered.iter().any(|covered| covered == name)
                && present(Some(value.as_str())).is_some()
        })
        .map(|(name, _)| mydia_config::supplied_name(env, name).to_owned())
        .collect();
    names.sort();
    names
}

fn reserved(env: &HashMap<String, String>, name: &str) -> VpnWarning {
    VpnWarning::ReservedVariable(mydia_config::supplied_name(env, name).to_owned())
}

/// Reserved-variable warnings (`Config.reserved_warnings/1`).
fn reserved_warnings(env: &HashMap<String, String>) -> Vec<VpnWarning> {
    let mut warnings = Vec::new();
    for name in RESERVED {
        let variable = format!("VPN_{name}");
        if env.contains_key(&variable) {
            warnings.push(reserved(env, &variable));
        }
    }
    let mut prefixed: BTreeSet<String> = BTreeSet::new();
    for key in env.keys() {
        let Some(name) = key.strip_prefix("VPN_") else {
            continue;
        };
        if RESERVED.contains(&name)
            || PASSED_THROUGH.contains(&name)
            || !RESERVED_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
        {
            continue;
        }
        prefixed.insert(key.clone());
    }
    warnings.extend(prefixed.iter().map(|name| reserved(env, name)));
    warnings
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
    async fn defaults_and_fields_match_elixir() {
        let cfg = config(&[]).await;
        let vpn = VpnConfig::from_config(&cfg, ConfigOptions::default());
        assert!(!vpn.enabled);
        assert_eq!(vpn.provider, None);
        assert_eq!(vpn.r#type, None);
        assert_eq!(vpn.interface, "tun0");
        assert_eq!(vpn.gluetun_dir, PathBuf::from("/config/gluetun"));
        assert!(vpn.env_vpn_names.is_empty());
        assert!(vpn.tunnel_torrents);
        assert_eq!(
            (vpn.port, vpn.control_port, vpn.proxy_port, vpn.api_port),
            (51_413, 47_800, 47_801, 3_030)
        );
        assert!(vpn.warnings.is_empty());
        assert_eq!(vpn.control_url(), "http://127.0.0.1:47800");

        let cfg = config(&[
            ("VPN_SERVICE_PROVIDER", "ProtonVPN"),
            ("VPN_TYPE", "WireGuard"),
            ("VPN_CONTROL_PORT", "50000"),
            ("TORRENT_PORT", "6881"),
            ("TORRENT_API_PORT", "4000"),
            ("TORRENT_THROUGH_VPN", "false"),
            ("VPN_INTERFACE", "tun5"),
        ])
        .await;
        let vpn = VpnConfig::from_config(&cfg, ConfigOptions::default());
        assert!(vpn.enabled);
        assert_eq!(vpn.provider.as_deref(), Some("protonvpn"));
        assert_eq!(vpn.r#type.as_deref(), Some("wireguard"));
        assert_eq!(vpn.interface, "tun5");
        assert!(!vpn.tunnel_torrents);
        assert_eq!(vpn.port, 6881);
        assert_eq!(vpn.control_port, 50_000);
        assert_eq!(vpn.api_port, 4_000);

        let cfg = config(&[("VPN_TYPE", "wireguard")]).await;
        assert_eq!(
            VpnConfig::from_config(&cfg, ConfigOptions::default()).interface,
            "wg0"
        );
    }

    #[tokio::test]
    async fn env_names_reserved_warnings_and_moved_keys() {
        let cfg = config(&[
            ("VPN_SERVER_NAMES", "x"),
            ("VPN_OPENVPN_USER", "u"),
            ("VPN_BLANK_ONE", " "),
        ])
        .await;
        let vpn = VpnConfig::from_config(&cfg, ConfigOptions::default());
        assert_eq!(vpn.env_vpn_names, ["VPN_SERVER_NAMES"]);

        // As the loaded environment holds deprecated names.
        let cfg = config(&[
            ("MYDIA_VPN_TZ", "UTC"),
            ("VPN_TZ", "UTC"),
            ("MYDIA_VPN_HTTPPROXY_USER", "me"),
            ("VPN_HTTPPROXY_USER", "me"),
        ])
        .await;
        let vpn = VpnConfig::from_config(&cfg, ConfigOptions::default());
        assert!(vpn.env_vpn_names.contains(&"MYDIA_VPN_TZ".to_owned()));
        assert_eq!(
            vpn.warnings,
            [VpnWarning::ReservedVariable(
                "MYDIA_VPN_HTTPPROXY_USER".to_owned()
            )]
        );

        let cfg = config(&[
            ("VPN_DNS_SERVER", "off"),
            ("VPN_FIREWALL_OUTBOUND_SUBNETS", "0.0.0.0/0"),
            ("VPN_HTTPPROXY_USER", "me"),
            ("VPN_FIREWALLX", "kept"),
            ("VPN_FIREWALL_VPN_INPUT_PORTS", "51413"),
        ])
        .await;
        let warnings = VpnConfig::from_config(&cfg, ConfigOptions::default()).warnings;
        assert!(warnings.contains(&VpnWarning::ReservedVariable("VPN_DNS_SERVER".to_owned())));
        assert!(warnings.contains(&VpnWarning::ReservedVariable(
            "VPN_FIREWALL_OUTBOUND_SUBNETS".to_owned()
        )));
        assert!(warnings.contains(&VpnWarning::ReservedVariable(
            "VPN_HTTPPROXY_USER".to_owned()
        )));
        assert!(!warnings.contains(&VpnWarning::ReservedVariable("VPN_FIREWALLX".to_owned())));
        assert!(!warnings.contains(&VpnWarning::ReservedVariable(
            "VPN_FIREWALL_VPN_INPUT_PORTS".to_owned()
        )));

        let vpn = VpnConfig::from_config(
            &cfg,
            ConfigOptions {
                moved_keys: vec![("vpn_provider".to_owned(), "provider".to_owned())],
                ..ConfigOptions::default()
            },
        );
        assert!(vpn.warnings.contains(&VpnWarning::MovedConfigKey {
            old: "vpn_provider".to_owned(),
            new: "provider".to_owned()
        }));
    }

    #[test]
    fn restart_key_ignores_warnings_and_the_port_when_not_tunneling() {
        let base = VpnConfig {
            enabled: false,
            ..VpnConfig::from_stub()
        };
        assert_eq!(base.restart_key(), RestartKey::Off);
        let mut on = VpnConfig::from_stub();
        on.enabled = true;
        let mut warned = on.clone();
        warned
            .warnings
            .push(VpnWarning::ReservedVariable("VPN_DNS_SERVER".to_owned()));
        assert_eq!(on.restart_key(), warned.restart_key());
        let mut different = on.clone();
        different.provider = Some("pia".to_owned());
        assert_ne!(on.restart_key(), different.restart_key());
        let mut untunneled = on;
        untunneled.tunnel_torrents = false;
        untunneled.port = 1;
        let mut untunneled2 = untunneled.clone();
        untunneled2.port = 2;
        assert_eq!(untunneled.restart_key(), untunneled2.restart_key());
    }

    impl VpnConfig {
        fn from_stub() -> Self {
            Self {
                enabled: false,
                provider: Some("mullvad".to_owned()),
                r#type: Some("wireguard".to_owned()),
                section: VpnSection::default(),
                interface: "wg0".to_owned(),
                env_vpn_names: Vec::new(),
                gluetun_dir: PathBuf::from(DEFAULT_GLUETUN_DIR),
                tunnel_torrents: true,
                port: DEFAULT_PORT,
                control_port: DEFAULT_CONTROL_PORT,
                proxy_port: DEFAULT_PROXY_PORT,
                api_port: DEFAULT_API_PORT,
                warnings: Vec::new(),
            }
        }
    }

    #[test]
    fn proxy_auth_headers_read_proxyauth() {
        let dir = tempfile::tempdir().unwrap();
        assert!(VpnConfig::proxy_auth_headers(dir.path()).is_none());
        std::fs::write(dir.path().join("proxyauth"), "mydia:s3cret\n").unwrap();
        let headers = VpnConfig::proxy_auth_headers(dir.path()).unwrap();
        assert_eq!(headers[0].0, "proxy-authorization");
        assert_eq!(headers[0].1, "Basic bXlkaWE6czNjcmV0");
        for bad in ["", "mydia", "mydia:", ":pw\n"] {
            std::fs::write(dir.path().join("proxyauth"), bad).unwrap();
            assert!(
                VpnConfig::proxy_auth_headers(dir.path()).is_none(),
                "{bad:?}"
            );
        }
    }
}
