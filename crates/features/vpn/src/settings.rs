//! Settings the `vpn` slice owns (`vpn.*`), registered through
//! `VpnFeature::settings()`. Defaults, categories, secret flags and
//! environment variables match Elixir's `Mydia.Config.Schema.Vpn` at commit
//! `870a9ecb0`; labels match the Elixir msgids in `VpnFormComponents` (and
//! key names where `AdminSettingsLive.Labels` has no entry).

use mydia_config::{Config, SettingDef, SettingKind, Source};
use serde_json::Value;

use crate::validation;

/// Default Gluetun HTTP control server port (`Mydia.Config.Schema.Vpn`).
pub const DEFAULT_CONTROL_PORT: u16 = 47_800;

/// Default Gluetun HTTP proxy port (`Mydia.Config.Schema.Vpn`).
pub const DEFAULT_PROXY_PORT: u16 = 47_801;

/// `vpn.enabled`: whether the built-in VPN is enabled. In Elixir, setting a
/// non-blank `MYDIA_VPN_SERVICE_PROVIDER` also implies `enabled = true`.
pub const ENABLED: SettingDef =
    SettingDef::new("vpn.enabled", "vpn", "Use the VPN", SettingKind::Bool)
        .env(&["MYDIA_VPN_SERVICE_PROVIDER"])
        .default("false");

/// `vpn.provider`: Gluetun `VPN_SERVICE_PROVIDER` identifier (e.g. `mullvad`).
pub const PROVIDER: SettingDef =
    SettingDef::new("vpn.provider", "vpn", "Provider", SettingKind::String)
        .env(&["MYDIA_VPN_SERVICE_PROVIDER"]);

/// `vpn.type`: VPN tunnel protocol (`openvpn` or `wireguard`).
pub const TYPE: SettingDef = SettingDef::new("vpn.type", "vpn", "VPN type", SettingKind::String)
    .env(&["MYDIA_VPN_VPN_TYPE"]);

/// `vpn.openvpn_user`: `OpenVPN` username.
pub const OPENVPN_USER: SettingDef = SettingDef::new(
    "vpn.openvpn_user",
    "vpn",
    "OpenVPN username",
    SettingKind::String,
)
.env(&["MYDIA_VPN_OPENVPN_USER"]);

/// `vpn.openvpn_password`: `OpenVPN` password (secret, never returned in clear).
pub const OPENVPN_PASSWORD: SettingDef = SettingDef::new(
    "vpn.openvpn_password",
    "vpn",
    "OpenVPN password",
    SettingKind::String,
)
.env(&["MYDIA_VPN_OPENVPN_PASSWORD"])
.secret();

/// `vpn.wireguard_private_key`: `WireGuard` private key (secret, never returned in clear).
pub const WIREGUARD_PRIVATE_KEY: SettingDef = SettingDef::new(
    "vpn.wireguard_private_key",
    "vpn",
    "WireGuard private key",
    SettingKind::String,
)
.env(&["MYDIA_VPN_WIREGUARD_PRIVATE_KEY"])
.secret();

/// `vpn.wireguard_addresses`: `WireGuard` interface addresses (e.g. `10.64.0.2/32`).
pub const WIREGUARD_ADDRESSES: SettingDef = SettingDef::new(
    "vpn.wireguard_addresses",
    "vpn",
    "WireGuard addresses",
    SettingKind::String,
)
.env(&["MYDIA_VPN_WIREGUARD_ADDRESSES"])
.placeholder("10.64.0.2/32");

/// `vpn.server_countries`: comma-separated server countries.
pub const SERVER_COUNTRIES: SettingDef = SettingDef::new(
    "vpn.server_countries",
    "vpn",
    "Server countries",
    SettingKind::String,
)
.env(&["MYDIA_VPN_SERVER_COUNTRIES"]);

/// `vpn.server_cities`: comma-separated server cities.
pub const SERVER_CITIES: SettingDef = SettingDef::new(
    "vpn.server_cities",
    "vpn",
    "Server cities",
    SettingKind::String,
)
.env(&["MYDIA_VPN_SERVER_CITIES"]);

/// `vpn.server_regions`: comma-separated server regions.
pub const SERVER_REGIONS: SettingDef = SettingDef::new(
    "vpn.server_regions",
    "vpn",
    "Server regions",
    SettingKind::String,
)
.env(&["MYDIA_VPN_SERVER_REGIONS"]);

/// `vpn.server_hostnames`: comma-separated server hostnames.
pub const SERVER_HOSTNAMES: SettingDef = SettingDef::new(
    "vpn.server_hostnames",
    "vpn",
    "Server hostnames",
    SettingKind::String,
)
.env(&["MYDIA_VPN_SERVER_HOSTNAMES"]);

/// `vpn.port_forwarding`: request a forwarded port from the provider.
pub const PORT_FORWARDING: SettingDef = SettingDef::new(
    "vpn.port_forwarding",
    "vpn",
    "Port forwarding",
    SettingKind::Bool,
)
.env(&["MYDIA_VPN_VPN_PORT_FORWARDING"])
.default("false");

/// `vpn.proxy_port`: Gluetun HTTP proxy port (`127.0.0.1:<proxy_port>`).
pub const PROXY_PORT: SettingDef =
    SettingDef::new("vpn.proxy_port", "vpn", "vpn.proxy_port", SettingKind::Int)
        .env(&["MYDIA_VPN_PROXY_PORT"])
        .default("47801");

/// `vpn.control_port`: Gluetun HTTP control server port (`127.0.0.1:<control_port>`).
pub const CONTROL_PORT: SettingDef = SettingDef::new(
    "vpn.control_port",
    "vpn",
    "vpn.control_port",
    SettingKind::Int,
)
.env(&["MYDIA_VPN_CONTROL_PORT"])
.default("47800");

/// All 14 `vpn.*` setting definitions, in Elixir's schema order. Every
/// setting but the two ports carries the Admin Settings form's validation
/// (`validation::validate`), and `provider`/`type` the form's
/// `normalize_identifier` (`validation::normalize_identifier`).
pub fn defs() -> Vec<SettingDef> {
    [
        ENABLED,
        PROVIDER,
        TYPE,
        OPENVPN_USER,
        OPENVPN_PASSWORD,
        WIREGUARD_PRIVATE_KEY,
        WIREGUARD_ADDRESSES,
        SERVER_COUNTRIES,
        SERVER_REGIONS,
        SERVER_CITIES,
        SERVER_HOSTNAMES,
        PORT_FORWARDING,
        PROXY_PORT,
        CONTROL_PORT,
    ]
    .into_iter()
    .map(|def| match def.key {
        "vpn.proxy_port" | "vpn.control_port" => def,
        "vpn.provider" | "vpn.type" => def
            .validate_with(validation::validate)
            .normalize_with(validation::normalize_identifier),
        _ => def.validate_with(validation::validate),
    })
    .collect()
}

/// Whether the built-in VPN is enabled.
///
/// Mirrors Elixir `Mydia.Config.Env.VpnEnv`: any non-blank
/// `MYDIA_VPN_SERVICE_PROVIDER` implies `enabled = true` regardless of its
/// value; otherwise reads the layered `vpn.enabled` boolean.
pub fn is_enabled(config: &Config) -> bool {
    let resolved = config.resolve_def(&ENABLED);
    if resolved.source == Source::Env {
        return resolved
            .value
            .as_ref()
            .and_then(Value::as_str)
            .is_none_or(|s| !s.trim().is_empty());
    }
    config
        .typed(&ENABLED)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Normalized (`trim().to_ascii_lowercase()`) `vpn.provider`, if non-empty.
pub fn provider(config: &Config) -> Option<String> {
    normalized_string(config, &PROVIDER)
}

/// Normalized (`trim().to_ascii_lowercase()`) `vpn.type`, if non-empty.
pub fn vpn_type(config: &Config) -> Option<String> {
    normalized_string(config, &TYPE)
}

/// Effective `vpn.port_forwarding` flag.
pub fn port_forwarding(config: &Config) -> bool {
    config
        .typed(&PORT_FORWARDING)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

/// Effective `vpn.control_port`, clamped to valid TCP ports (`1..=65535`),
/// falling back to [`DEFAULT_CONTROL_PORT`] (`47800`).
pub fn control_port(config: &Config) -> u16 {
    port_setting(config, &CONTROL_PORT, DEFAULT_CONTROL_PORT)
}

/// Effective `vpn.proxy_port`, clamped to valid TCP ports (`1..=65535`),
/// falling back to [`DEFAULT_PROXY_PORT`] (`47801`).
pub fn proxy_port(config: &Config) -> u16 {
    port_setting(config, &PROXY_PORT, DEFAULT_PROXY_PORT)
}

/// The raw `vpn.openvpn_user`, if non-blank.
pub fn openvpn_user(config: &Config) -> Option<String> {
    string_setting(config, &OPENVPN_USER)
}

/// The raw `vpn.openvpn_password`, if non-blank.
pub fn openvpn_password(config: &Config) -> Option<String> {
    string_setting(config, &OPENVPN_PASSWORD)
}

/// The raw `vpn.wireguard_private_key`, if non-blank.
pub fn wireguard_private_key(config: &Config) -> Option<String> {
    string_setting(config, &WIREGUARD_PRIVATE_KEY)
}

/// The raw `vpn.wireguard_addresses`, if non-blank.
pub fn wireguard_addresses(config: &Config) -> Option<String> {
    string_setting(config, &WIREGUARD_ADDRESSES)
}

/// The raw `vpn.server_countries`, if non-blank.
pub fn server_countries(config: &Config) -> Option<String> {
    string_setting(config, &SERVER_COUNTRIES)
}

/// The raw `vpn.server_regions`, if non-blank.
pub fn server_regions(config: &Config) -> Option<String> {
    string_setting(config, &SERVER_REGIONS)
}

/// The raw `vpn.server_cities`, if non-blank.
pub fn server_cities(config: &Config) -> Option<String> {
    string_setting(config, &SERVER_CITIES)
}

/// The raw `vpn.server_hostnames`, if non-blank.
pub fn server_hostnames(config: &Config) -> Option<String> {
    string_setting(config, &SERVER_HOSTNAMES)
}

/// The raw non-blank value of a `vpn.*` string setting. Values keep their
/// exact bytes (a secret is never trimmed before it reaches gluetun).
pub fn string_setting(config: &Config, def: &SettingDef) -> Option<String> {
    config
        .typed(def)
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.trim().is_empty())
}

/// Proxy URL (`http://127.0.0.1:<proxy_port>`) when the VPN is enabled.
pub fn proxy_url(config: &Config) -> Option<String> {
    is_enabled(config).then(|| format!("http://127.0.0.1:{}", proxy_port(config)))
}

fn normalized_string(config: &Config, def: &SettingDef) -> Option<String> {
    config
        .typed(def)
        .and_then(|v| v.as_str().map(str::trim).map(str::to_ascii_lowercase))
        .filter(|s| !s.is_empty())
}

fn port_setting(config: &Config, def: &SettingDef, fallback: u16) -> u16 {
    config
        .typed(def)
        .and_then(|v| v.as_i64())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|p| *p >= 1)
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use std::collections::HashMap;
    use std::path::PathBuf;

    use mydia_config::{LoadOptions, load};
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;
    use serde_json::json;

    use super::*;

    async fn config_with_env(env: &[(&str, &str)]) -> Config {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>(),
        };
        load(&opts, test_db.db()).await.unwrap()
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "test: single table checking all 14 vpn.* settings"
    )]
    fn defaults_and_metadata_match_elixir() {
        let all = defs();
        assert_eq!(all.len(), 14);

        let defaults: Vec<_> = all
            .iter()
            .map(|d| (d.key, d.category, d.secret, d.env, d.default_value()))
            .collect();

        assert_eq!(
            defaults,
            vec![
                (
                    "vpn.enabled",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVICE_PROVIDER"][..],
                    Some(json!(false)),
                ),
                (
                    "vpn.provider",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVICE_PROVIDER"][..],
                    None,
                ),
                ("vpn.type", "vpn", false, &["MYDIA_VPN_VPN_TYPE"][..], None,),
                (
                    "vpn.openvpn_user",
                    "vpn",
                    false,
                    &["MYDIA_VPN_OPENVPN_USER"][..],
                    None,
                ),
                (
                    "vpn.openvpn_password",
                    "vpn",
                    true,
                    &["MYDIA_VPN_OPENVPN_PASSWORD"][..],
                    None,
                ),
                (
                    "vpn.wireguard_private_key",
                    "vpn",
                    true,
                    &["MYDIA_VPN_WIREGUARD_PRIVATE_KEY"][..],
                    None,
                ),
                (
                    "vpn.wireguard_addresses",
                    "vpn",
                    false,
                    &["MYDIA_VPN_WIREGUARD_ADDRESSES"][..],
                    None,
                ),
                (
                    "vpn.server_countries",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVER_COUNTRIES"][..],
                    None,
                ),
                (
                    "vpn.server_regions",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVER_REGIONS"][..],
                    None,
                ),
                (
                    "vpn.server_cities",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVER_CITIES"][..],
                    None,
                ),
                (
                    "vpn.server_hostnames",
                    "vpn",
                    false,
                    &["MYDIA_VPN_SERVER_HOSTNAMES"][..],
                    None,
                ),
                (
                    "vpn.port_forwarding",
                    "vpn",
                    false,
                    &["MYDIA_VPN_VPN_PORT_FORWARDING"][..],
                    Some(json!(false)),
                ),
                (
                    "vpn.proxy_port",
                    "vpn",
                    false,
                    &["MYDIA_VPN_PROXY_PORT"][..],
                    Some(json!(47_801)),
                ),
                (
                    "vpn.control_port",
                    "vpn",
                    false,
                    &["MYDIA_VPN_CONTROL_PORT"][..],
                    Some(json!(47_800)),
                ),
            ]
        );
    }

    #[test]
    fn provider_and_type_defs_normalise_on_save() {
        let all = defs();
        let find = |key: &str| all.iter().find(|d| d.key == key).unwrap();
        assert_eq!(find("vpn.provider").normalized("  Mullvad  "), "mullvad");
        assert_eq!(find("vpn.type").normalized(" WireGuard "), "wireguard");
        assert_eq!(
            find("vpn.server_cities").normalized("  Stockholm  "),
            "  Stockholm  "
        );
    }

    #[tokio::test]
    async fn env_vars_override_all_vpn_settings() {
        let cfg = config_with_env(&[
            ("MYDIA_VPN_SERVICE_PROVIDER", "  Mullvad  "),
            ("MYDIA_VPN_VPN_TYPE", "  WireGuard "),
            ("MYDIA_VPN_OPENVPN_USER", "ovpn-user"),
            ("MYDIA_VPN_OPENVPN_PASSWORD", "ovpn-secret"),
            ("MYDIA_VPN_WIREGUARD_PRIVATE_KEY", "wg-secret"),
            ("MYDIA_VPN_WIREGUARD_ADDRESSES", "10.64.0.2/32"),
            ("MYDIA_VPN_SERVER_COUNTRIES", "Sweden"),
            ("MYDIA_VPN_SERVER_REGIONS", "Stockholm"),
            ("MYDIA_VPN_SERVER_CITIES", "Stockholm"),
            ("MYDIA_VPN_SERVER_HOSTNAMES", "se-sto-wg-001"),
            ("MYDIA_VPN_VPN_PORT_FORWARDING", "true"),
            ("MYDIA_VPN_PROXY_PORT", "48801"),
            ("MYDIA_VPN_CONTROL_PORT", "48800"),
        ])
        .await;

        assert!(is_enabled(&cfg));
        assert_eq!(provider(&cfg).as_deref(), Some("mullvad"));
        assert_eq!(vpn_type(&cfg).as_deref(), Some("wireguard"));
        assert_eq!(
            cfg.typed(&OPENVPN_USER).as_ref().and_then(Value::as_str),
            Some("ovpn-user")
        );
        assert_eq!(
            cfg.typed(&OPENVPN_PASSWORD)
                .as_ref()
                .and_then(Value::as_str),
            Some("ovpn-secret")
        );
        assert_eq!(
            cfg.typed(&WIREGUARD_PRIVATE_KEY)
                .as_ref()
                .and_then(Value::as_str),
            Some("wg-secret")
        );
        assert_eq!(
            cfg.typed(&WIREGUARD_ADDRESSES)
                .as_ref()
                .and_then(Value::as_str),
            Some("10.64.0.2/32")
        );
        assert_eq!(
            cfg.typed(&SERVER_COUNTRIES)
                .as_ref()
                .and_then(Value::as_str),
            Some("Sweden")
        );
        assert_eq!(
            cfg.typed(&SERVER_REGIONS).as_ref().and_then(Value::as_str),
            Some("Stockholm")
        );
        assert_eq!(
            cfg.typed(&SERVER_CITIES).as_ref().and_then(Value::as_str),
            Some("Stockholm")
        );
        assert_eq!(
            cfg.typed(&SERVER_HOSTNAMES)
                .as_ref()
                .and_then(Value::as_str),
            Some("se-sto-wg-001")
        );
        assert!(port_forwarding(&cfg));
        assert_eq!(proxy_port(&cfg), 48_801);
        assert_eq!(control_port(&cfg), 48_800);
        assert_eq!(proxy_url(&cfg).as_deref(), Some("http://127.0.0.1:48801"));
    }

    #[tokio::test]
    async fn defaults_when_env_unset_and_out_of_range_ports_fall_back() {
        let cfg = config_with_env(&[]).await;
        assert!(!is_enabled(&cfg));
        assert_eq!(provider(&cfg), None);
        assert_eq!(vpn_type(&cfg), None);
        assert!(!port_forwarding(&cfg));
        assert_eq!(control_port(&cfg), 47_800);
        assert_eq!(proxy_port(&cfg), 47_801);
        assert_eq!(proxy_url(&cfg), None);

        let bad_ports = config_with_env(&[
            ("MYDIA_VPN_CONTROL_PORT", "70000"),
            ("MYDIA_VPN_PROXY_PORT", "0"),
        ])
        .await;
        assert_eq!(control_port(&bad_ports), 47_800);
        assert_eq!(proxy_port(&bad_ports), 47_801);
    }
}
