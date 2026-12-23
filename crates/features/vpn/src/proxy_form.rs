//! The outbound proxy row of Admin Settings, its form and its test
//! (`AdminSettingsLive.ProxySettings`). It lives here rather than in
//! `settings` because the row also says why the VPN target is paused, and
//! this slice is above `settings`.
//!
//! The URL shown is the one requests use, its password always masked; saving
//! it back with the mask keeps the stored password.

use std::collections::BTreeMap;

use mydia_config::{Config, SettingDef, Source};
use mydia_net::ProxyOverview;
use mydia_settings::{Settings, SettingsError};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::form::{SaveOutcome, VpnValueSource};
use crate::status;

/// A proxy setting that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProxyConfigError {
    /// The variable or setting that names it.
    pub name: String,
    pub reason: String,
}

/// One field of the form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProxyField {
    /// `target`, `url`, `bypass`, `indexers`, `metadata` or `other`.
    pub name: String,
    /// The effective value; a URL's password is masked.
    pub value: String,
    pub source: VpnValueSource,
}

/// The row and its form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProxySettingsView {
    /// Whether requests go through a proxy (one that is refused included).
    pub configured: bool,
    pub config_error: Option<ProxyConfigError>,
    /// Why requests that use the built-in VPN are paused.
    pub vpn_paused: Option<String>,
    /// Whether the form offers the built-in VPN as the target.
    pub vpn_offered: bool,
    pub fields: Vec<ProxyField>,
}

/// The answer to a proxy test: a status and time, or an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProxyTestResult {
    /// The metadata relay's HTTP status.
    pub status: Option<u16>,
    /// How long it took, in milliseconds.
    pub ms: Option<u64>,
    pub error: Option<String>,
}

fn field_name(def: &SettingDef) -> &'static str {
    def.key.rsplit('.').next().unwrap_or(def.key)
}

fn value(overview: &ProxyOverview, field: &str) -> String {
    match field {
        "target" => if overview.vpn_target { "vpn" } else { "url" }.to_owned(),
        "url" => overview.url.clone().unwrap_or_default(),
        "bypass" => overview.bypass.clone().unwrap_or_default(),
        "indexers" => overview.indexers.to_string(),
        "metadata" => overview.metadata.to_string(),
        "other" => overview.other.to_string(),
        _ => String::new(),
    }
}

fn source(config: &Config, overview: &ProxyOverview, def: &SettingDef) -> VpnValueSource {
    let source = config.resolve_def(def).source;
    let fallback = match def.key {
        "proxy.url" => overview.url_from_standard_env,
        "proxy.bypass" => overview.bypass_from_standard_env,
        _ => false,
    };
    // Before the database: a blank row still exists, but the value comes from
    // the standard variable.
    if fallback && source != Source::Env {
        VpnValueSource::StandardEnv
    } else {
        source.into()
    }
}

fn vpn_paused(overview: &ProxyOverview) -> Option<String> {
    if !overview.vpn_target || !overview.vpn_enabled {
        return None;
    }
    let status = status::current();
    if status.proxy_ready() {
        return None;
    }
    let reason = status
        .proxy_blocking_reason()
        .unwrap_or_else(|| status::Reason::new("vpn_down"));
    Some(
        status::describe_reason(&reason.code, reason.detail.as_deref())
            .unwrap_or_else(|| "the built-in VPN is not ready".to_owned()),
    )
}

/// The row and form as they are now.
#[must_use]
pub fn view(config: &Config) -> ProxySettingsView {
    let overview = mydia_net::proxy_overview(config);
    ProxySettingsView {
        configured: overview.configured,
        config_error: overview
            .config_error
            .clone()
            .map(|(name, reason)| ProxyConfigError { name, reason }),
        vpn_paused: vpn_paused(&overview),
        // A saved VPN target stays selected, with the row's error.
        vpn_offered: overview.vpn_enabled || overview.vpn_target,
        fields: mydia_net::proxy_settings()
            .iter()
            .map(|def| ProxyField {
                name: field_name(def).to_owned(),
                value: value(&overview, field_name(def)),
                source: source(config, &overview, def),
            })
            .collect(),
    }
}

/// Saves the submitted fields that changed, together
/// (`ProxySettings.save/3`). A field equal to what the row shows is skipped,
/// so a fallback value is never pinned into the database.
///
/// # Errors
///
/// The database's or the reload's error; nothing was changed then.
pub async fn save(
    settings: &Settings,
    config: &Config,
    values: &BTreeMap<String, String>,
    actor: Option<Uuid>,
) -> Result<SaveOutcome, SettingsError> {
    let overview = mydia_net::proxy_overview(config);
    let defs = mydia_net::proxy_settings();
    let mut changes = Vec::new();
    let mut errors = BTreeMap::new();
    for def in &defs {
        let field = field_name(def);
        let Some(raw) = values.get(field).map(|raw| raw.trim()) else {
            continue;
        };
        if config.resolve_def(def).source == Source::Env || raw == value(&overview, field) {
            continue;
        }
        let checked = mydia_config::parse_value(&def.kind, raw)
            .map(drop)
            .map_err(|_| "is invalid".to_owned())
            .and_then(|()| def.check_change(config, raw));
        if let Err(message) = checked {
            errors.insert(field.to_owned(), message);
            continue;
        }
        let stored = if def.key == "proxy.url" {
            mydia_net::unmask_proxy_url(config, raw)
        } else {
            Some(raw.to_owned())
        };
        match stored {
            Some(stored) => changes.push((def.key, Some(stored))),
            None => {
                errors.insert(
                    field.to_owned(),
                    "enter the password for the new user".to_owned(),
                );
            }
        }
    }
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    settings.save_many(&changes, actor).await?;
    Ok(SaveOutcome::Saved)
}

/// Asks the metadata relay for its health through the proxy.
pub async fn test(config: &Config) -> ProxyTestResult {
    let url = format!(
        "{}/health",
        mydia_system::relay::metadata_relay_url(config).trim_end_matches('/')
    );
    match mydia_net::test_proxy(config, &url).await {
        Ok(answer) => ProxyTestResult {
            status: Some(answer.status),
            ms: Some(answer.ms),
            error: None,
        },
        Err(error) => ProxyTestResult {
            status: None,
            ms: None,
            error: Some(error),
        },
    }
}
