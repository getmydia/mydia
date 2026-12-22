//! The Admin Settings VPN form's validation (`Mydia.Vpn.Settings`'s
//! changeset), applied to each `vpn.*` write by the settings API through
//! `SettingDef::validate`. The form saves every field at once; a write here
//! changes one key, so the candidate configuration is the effective one with
//! that key replaced and only the rules the key can break are reported.
//!
//! Rules (`validate_vpn/3`): text values are single-line and at most 4096
//! bytes; when the VPN is on or a provider is set the provider must be one
//! of [`providers::ALL`] (blank is "can't be blank" while on), the type one
//! the provider offers, port forwarding one it supports; a VPN that is on
//! also needs its credentials (`WireGuard`: private key and addresses;
//! otherwise `OpenVPN` user and password, except for providers without a
//! login). A field an environment variable sets is never blamed.
//!
//! `vpn.provider` and `vpn.type` also carry the changeset's
//! `normalize_identifier/1` ([`normalize_identifier`]), so saves store them
//! trimmed and lowercased.

use mydia_config::{Config, SettingDef, Source};

use crate::providers::{self, Provider};
use crate::settings::{
    self, OPENVPN_PASSWORD, OPENVPN_USER, PORT_FORWARDING, PROVIDER, TYPE, WIREGUARD_ADDRESSES,
    WIREGUARD_PRIVATE_KEY,
};

/// Written to the VPN settings file, which the root-side loop reads only up
/// to 64 KiB (`SettingsFile.render/2`): eleven fields of 4096 bytes fit.
pub const MAX_VALUE_BYTES: usize = 4096;

/// Providers whose `OpenVPN` login is not a username and password (gluetun's
/// `isUserRequired` in `settings/openvpn.go`).
const NO_LOGIN_PROVIDERS: [&str; 2] = ["airvpn", "vpnsecure"];

/// `Mydia.Vpn.Settings`'s `normalize_identifier/1`: a stored provider or
/// type value is trimmed and lowercased.
pub fn normalize_identifier(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

/// `SettingDef::validate` for every `vpn.*` text and flag setting.
pub fn validate(candidate: &Config, key: &str, raw: &str) -> Result<(), String> {
    let field = key.strip_prefix("vpn.").unwrap_or(key);
    text_error(field, raw)?;
    for (blamed, message) in form_errors(candidate) {
        if !affects(field, blamed) || (blamed != field && locked(candidate, blamed)) {
            continue;
        }
        return Err(if blamed == field {
            message
        } else {
            format!("{blamed} {message}")
        });
    }
    Ok(())
}

/// A text field's own rules: one line, bounded.
pub(crate) fn text_error(field: &str, raw: &str) -> Result<(), String> {
    if field == "enabled" || field == "port_forwarding" {
        return Ok(());
    }
    if raw.contains(['\n', '\r']) {
        return Err("cannot contain a line break".to_owned());
    }
    if raw.len() > MAX_VALUE_BYTES {
        return Err(format!("should be at most {MAX_VALUE_BYTES} byte(s)"));
    }
    Ok(())
}

/// The fields saving `field` can newly break: a provider change re-checks
/// everything, the type its own compatibility and the credentials it needs.
fn affects(field: &str, blamed: &str) -> bool {
    match field {
        "provider" | "enabled" => true,
        "type" => matches!(
            blamed,
            "type"
                | "openvpn_user"
                | "openvpn_password"
                | "wireguard_private_key"
                | "wireguard_addresses"
        ),
        other => other == blamed,
    }
}

pub(crate) fn locked(candidate: &Config, field: &str) -> bool {
    let def = match field {
        "provider" => &PROVIDER,
        "type" => &TYPE,
        "port_forwarding" => &PORT_FORWARDING,
        "openvpn_user" => &OPENVPN_USER,
        "openvpn_password" => &OPENVPN_PASSWORD,
        "wireguard_private_key" => &WIREGUARD_PRIVATE_KEY,
        "wireguard_addresses" => &WIREGUARD_ADDRESSES,
        _ => return false,
    };
    candidate.resolve_def(def).source == Source::Env
}

fn text(candidate: &Config, def: &SettingDef) -> Option<String> {
    candidate
        .typed(def)
        .and_then(|value| value.as_str().map(str::trim).map(str::to_owned))
        .filter(|value| !value.is_empty())
}

/// Every error the form would report for `candidate`, in `validate_vpn/3`'s
/// order, as `(field, message)`.
pub(crate) fn form_errors(candidate: &Config) -> Vec<(&'static str, String)> {
    let enabled = settings::is_enabled(candidate);
    let provider_text = text(candidate, &PROVIDER);
    if !enabled && provider_text.is_none() {
        return Vec::new();
    }
    let info = provider_text.as_deref().and_then(providers::get);
    let mut errors = Vec::new();
    if info.is_none() {
        let message = if provider_text.is_some() {
            "is not a supported provider"
        } else {
            "can't be blank"
        };
        errors.push(("provider", message.to_owned()));
    }
    let Some(info) = info else {
        return errors;
    };
    let vpn_type = text(candidate, &TYPE).map(|t| t.to_lowercase());
    if let Some(vpn_type) = &vpn_type
        && !info.types.contains(&vpn_type.as_str())
    {
        errors.push((
            "type",
            format!(
                "is not available for {} (use {})",
                info.label,
                info.types.join(" or ")
            ),
        ));
    }
    if settings::port_forwarding(candidate) && !info.port_forwarding {
        errors.push((
            "port_forwarding",
            format!("is not supported by {}", info.label),
        ));
    }
    if enabled {
        errors.extend(credential_errors(candidate, info, vpn_type.as_deref()));
    }
    errors
}

fn credential_errors(
    candidate: &Config,
    info: &Provider,
    vpn_type: Option<&str>,
) -> Vec<(&'static str, String)> {
    let required: &[(&'static str, &SettingDef)] = if vpn_type == Some("wireguard") {
        &[
            ("wireguard_private_key", &WIREGUARD_PRIVATE_KEY),
            ("wireguard_addresses", &WIREGUARD_ADDRESSES),
        ]
    } else if NO_LOGIN_PROVIDERS.contains(&info.name) {
        &[]
    } else {
        &[
            ("openvpn_user", &OPENVPN_USER),
            ("openvpn_password", &OPENVPN_PASSWORD),
        ]
    };
    required
        .iter()
        .filter(|(_, def)| text(candidate, def).is_none())
        .map(|(field, _)| (*field, "can't be blank".to_owned()))
        .collect()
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

    use super::*;

    async fn base(env: &[(&str, &str)]) -> Config {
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

    /// Saves `rows` (as the form would have stored them), then checks the
    /// write of `key = raw` on top of them.
    async fn check(
        env: &[(&str, &str)],
        rows: &[(&str, &str)],
        key: &str,
        raw: &str,
    ) -> Result<(), String> {
        let mut config = base(env).await;
        for (k, v) in rows {
            config = config.with_overlay_change(k, Some(v));
        }
        let def = settings::defs().into_iter().find(|d| d.key == key).unwrap();
        def.check_change(&config, raw)
    }

    const LOGIN: [(&str, &str); 2] = [("vpn.openvpn_user", "u"), ("vpn.openvpn_password", "p")];

    #[tokio::test]
    async fn an_unsupported_provider_is_refused_and_known_ones_normalised() {
        assert_eq!(
            check(&[], &[], "vpn.provider", "nordvpn-ish").await,
            Err("is not a supported provider".to_owned())
        );
        // Trimmed, case-insensitive, and the `pia` alias.
        for ok in ["mullvad", " Mullvad ", "PIA", "private internet access"] {
            assert_eq!(check(&[], &[], "vpn.provider", ok).await, Ok(()), "{ok}");
        }
    }

    #[tokio::test]
    async fn a_blank_provider_is_refused_only_while_the_vpn_is_on() {
        assert_eq!(check(&[], &[], "vpn.provider", "").await, Ok(()));
        let on = [("vpn.enabled", "true")];
        assert_eq!(
            check(&[], &on, "vpn.provider", "").await,
            Err("can't be blank".to_owned())
        );
    }

    #[tokio::test]
    async fn enabling_needs_a_provider_and_its_credentials() {
        assert_eq!(
            check(&[], &[], "vpn.enabled", "true").await,
            Err("provider can't be blank".to_owned())
        );
        let rows = [("vpn.provider", "mullvad")];
        assert_eq!(
            check(&[], &rows, "vpn.enabled", "true").await,
            Err("openvpn_user can't be blank".to_owned())
        );
        let mut rows = vec![("vpn.provider", "mullvad")];
        rows.extend(LOGIN);
        assert_eq!(check(&[], &rows, "vpn.enabled", "true").await, Ok(()));
        // Turning it off is never blocked.
        assert_eq!(check(&[], &[], "vpn.enabled", "false").await, Ok(()));
    }

    #[tokio::test]
    async fn the_type_must_be_offered_by_the_provider() {
        let rows = [("vpn.provider", "expressvpn")];
        assert_eq!(
            check(&[], &rows, "vpn.type", "wireguard").await,
            Err("is not available for ExpressVPN (use openvpn)".to_owned())
        );
        assert_eq!(check(&[], &rows, "vpn.type", "OpenVPN").await, Ok(()));
        let rows = [("vpn.provider", "mullvad")];
        assert_eq!(check(&[], &rows, "vpn.type", "wireguard").await, Ok(()));
    }

    #[tokio::test]
    async fn changing_the_provider_is_blamed_on_a_type_it_cannot_serve() {
        let rows = [("vpn.type", "wireguard")];
        let verdict = check(&[], &rows, "vpn.provider", "expressvpn").await;
        assert_eq!(
            verdict,
            Err("type is not available for ExpressVPN (use openvpn)".to_owned())
        );
    }

    #[tokio::test]
    async fn port_forwarding_needs_a_provider_that_supports_it() {
        let rows = [("vpn.provider", "mullvad")];
        assert_eq!(
            check(&[], &rows, "vpn.port_forwarding", "true").await,
            Err("is not supported by Mullvad".to_owned())
        );
        let rows = [("vpn.provider", "protonvpn")];
        assert_eq!(
            check(&[], &rows, "vpn.port_forwarding", "true").await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn wireguard_needs_its_key_and_addresses_and_airvpn_needs_no_login() {
        let rows = [
            ("vpn.provider", "mullvad"),
            ("vpn.type", "wireguard"),
            ("vpn.wireguard_addresses", "10.0.0.2/32"),
        ];
        assert_eq!(
            check(&[], &rows, "vpn.enabled", "true").await,
            Err("wireguard_private_key can't be blank".to_owned())
        );
        let rows = [("vpn.provider", "airvpn")];
        assert_eq!(check(&[], &rows, "vpn.enabled", "true").await, Ok(()));
    }

    #[tokio::test]
    async fn text_values_are_single_line_and_bounded() {
        assert_eq!(
            check(&[], &[], "vpn.server_countries", "a\nb").await,
            Err("cannot contain a line break".to_owned())
        );
        let long = "x".repeat(MAX_VALUE_BYTES + 1);
        assert_eq!(
            check(&[], &[], "vpn.server_cities", &long).await,
            Err("should be at most 4096 byte(s)".to_owned())
        );
        let fits = "x".repeat(MAX_VALUE_BYTES);
        assert_eq!(check(&[], &[], "vpn.server_cities", &fits).await, Ok(()));
    }

    #[tokio::test]
    async fn a_field_an_environment_variable_sets_is_not_blamed() {
        // The type is locked by the environment to something the provider
        // does not offer: saving the provider is not refused for it.
        let env = [("MYDIA_VPN_VPN_TYPE", "wireguard")];
        assert_eq!(check(&env, &[], "vpn.provider", "expressvpn").await, Ok(()));
    }

    #[tokio::test]
    async fn nothing_is_checked_while_off_with_no_provider() {
        assert_eq!(check(&[], &[], "vpn.type", "wireguard").await, Ok(()));
        assert_eq!(check(&[], &[], "vpn.openvpn_user", "me").await, Ok(()));
    }

    #[tokio::test]
    async fn deleting_a_row_runs_the_same_validation() {
        let mut rows = vec![("vpn.enabled", "true"), ("vpn.provider", "mullvad")];
        rows.extend(LOGIN);
        let mut config = base(&[]).await;
        for (k, v) in &rows {
            config = config.with_overlay_change(k, Some(v));
        }
        let def = |key: &str| settings::defs().into_iter().find(|d| d.key == key).unwrap();
        assert_eq!(
            def("vpn.openvpn_password").check_removal(&config),
            Err("can't be blank".to_owned())
        );
        assert_eq!(
            def("vpn.provider").check_removal(&config),
            Err("can't be blank".to_owned())
        );
        assert_eq!(def("vpn.server_countries").check_removal(&config), Ok(()));
    }
}
