//! The built-in VPN row of Admin Settings and its form
//! (`AdminSettingsLive.VpnSettings`, `Mydia.Vpn.Settings`).
//!
//! An environment variable wins over a saved row, which wins over the
//! default. A field whose variable is set is read-only: it is skipped, never
//! written. A blank text field deletes its row and a blank secret keeps the
//! stored value. Saving reloads the config; the manager applies it.

use std::collections::BTreeMap;
use std::path::Path;

use mydia_config::{Config, SettingDef, SettingKind, Source};
use mydia_settings::{Settings, SettingsError};
use serde::Serialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::config::{ConfigOptions, VpnConfig};
use crate::settings::{
    self, ENABLED, OPENVPN_PASSWORD, OPENVPN_USER, PORT_FORWARDING, PROVIDER, SERVER_CITIES,
    SERVER_COUNTRIES, SERVER_HOSTNAMES, SERVER_REGIONS, TYPE, WIREGUARD_ADDRESSES,
    WIREGUARD_PRIVATE_KEY,
};
use crate::status::{self, VpnState};
use crate::tile::{self, VpnLeak, VpnTile};
use crate::{manager, preflight, providers, validation};

/// The form's fields (`Mydia.Vpn.Settings.fields/0`).
const FIELDS: [&SettingDef; 12] = [
    &ENABLED,
    &PROVIDER,
    &TYPE,
    &OPENVPN_USER,
    &OPENVPN_PASSWORD,
    &WIREGUARD_PRIVATE_KEY,
    &WIREGUARD_ADDRESSES,
    &SERVER_COUNTRIES,
    &SERVER_REGIONS,
    &SERVER_CITIES,
    &SERVER_HOSTNAMES,
    &PORT_FORWARDING,
];

/// The layer a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VpnValueSource {
    /// Its own variable, which makes the field read-only.
    EnvironmentVariable,
    Database,
    Yaml,
    Default,
    /// `HTTPS_PROXY`, `HTTP_PROXY` or `NO_PROXY` (the proxy row only).
    StandardEnv,
}

impl From<Source> for VpnValueSource {
    fn from(source: Source) -> Self {
        match source {
            Source::Env => Self::EnvironmentVariable,
            Source::Database => Self::Database,
            Source::Yaml => Self::Yaml,
            Source::Default => Self::Default,
        }
    }
}

/// One field of the form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnField {
    pub name: String,
    /// The effective value; empty for a secret.
    pub value: String,
    pub source: VpnValueSource,
    /// The variable that sets it, which makes it read-only.
    pub env_var: String,
    /// Whether a secret has a value.
    pub saved: bool,
}

/// A provider the form offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnProvider {
    pub name: String,
    pub label: String,
    /// Its VPN types, the default first.
    pub types: Vec<String>,
    pub port_forwarding: bool,
    /// The variables it also needs in the container environment, by VPN type.
    pub extra_env: BTreeMap<String, Vec<String>>,
}

/// The row and its form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct VpnSettingsView {
    pub enabled: bool,
    /// `None` while off, or while a VPN that is on has no status yet.
    pub status: Option<VpnTile>,
    pub torrent_leak: Option<VpnLeak>,
    pub proxy_leak: Option<VpnLeak>,
    /// Configuration problems, shown even while off.
    pub warnings: Vec<String>,
    pub fields: Vec<VpnField>,
    pub providers: Vec<VpnProvider>,
    /// What the container still has to grant before the VPN can be turned on
    /// (`net_admin`, `tun`, `sys_admin`, `pasta`, `vpn_exec`, `mydia_uid`).
    pub missing: Vec<String>,
    /// Other `VPN_*` variables passed to the VPN.
    pub env_names: Vec<String>,
}

/// What a save did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    /// Nothing was written: messages by field.
    Invalid(BTreeMap<String, String>),
    /// Nothing was written: turning the VPN off has to be confirmed.
    ConfirmOff,
}

fn field_name(def: &SettingDef) -> &'static str {
    def.key.rsplit('.').next().unwrap_or(def.key)
}

fn value(config: &Config, def: &SettingDef) -> String {
    match def.key {
        "vpn.enabled" => settings::is_enabled(config).to_string(),
        "vpn.port_forwarding" => settings::port_forwarding(config).to_string(),
        "vpn.provider" => settings::provider(config).map_or_else(String::new, |name| {
            // An alias (`pia`) selects its provider.
            providers::get(&name).map_or(name, |provider| provider.name.to_owned())
        }),
        "vpn.type" => settings::vpn_type(config).unwrap_or_default(),
        _ => settings::string_setting(config, def).unwrap_or_default(),
    }
}

/// The row and form as they are now. `gluetun_dir` holds the container's
/// capability check.
#[must_use]
pub fn view(config: &Config, gluetun_dir: &Path) -> VpnSettingsView {
    let vpn = VpnConfig::from_config(config, ConfigOptions::default());
    let current = status::current();
    // The gate publishes a status as soon as it runs.
    let status = (vpn.enabled && current.vpn != VpnState::Off).then_some(&current);
    let missing = preflight::read(gluetun_dir)
        .ok()
        .filter(|preflight| preflight.blocking_reason().is_some())
        .map(|preflight| preflight.missing_keys())
        .unwrap_or_default();
    VpnSettingsView {
        enabled: vpn.enabled,
        status: status.map(tile::tile),
        torrent_leak: status.map(|status| tile::leak(&status.leak.torrent)),
        proxy_leak: status.map(|status| tile::leak(&status.leak.proxy)),
        warnings: manager::current()
            .map(|config| config.warnings)
            .unwrap_or_default()
            .iter()
            .map(status::describe_warning)
            .collect(),
        fields: FIELDS
            .into_iter()
            .map(|def| {
                let value = value(config, def);
                VpnField {
                    name: field_name(def).to_owned(),
                    source: config.resolve_def(def).source.into(),
                    env_var: def
                        .env
                        .first()
                        .map(|name| config.env_name_in_use(name).to_owned())
                        .unwrap_or_default(),
                    saved: def.secret && !value.is_empty(),
                    value: if def.secret { String::new() } else { value },
                }
            })
            .collect(),
        providers: providers::ALL
            .iter()
            .map(|provider| VpnProvider {
                name: provider.name.to_owned(),
                label: provider.label.to_owned(),
                types: provider.types.iter().map(|&t| t.to_owned()).collect(),
                port_forwarding: provider.port_forwarding,
                extra_env: provider
                    .types
                    .iter()
                    .filter_map(|&t| {
                        let names = providers::extra_env(provider.name, t);
                        let names: Vec<String> =
                            names.iter().map(|name| format!("VPN_{name}")).collect();
                        (!names.is_empty()).then(|| (t.to_owned(), names))
                    })
                    .collect(),
            })
            .collect(),
        missing,
        env_names: vpn.env_vpn_names,
    }
}

/// Validates and saves the submitted fields together (`Settings.save/2`).
/// Turning a running VPN off is only saved once `confirm_off`.
///
/// # Errors
///
/// The database's or the reload's error; nothing was changed then.
pub async fn save(
    settings: &Settings,
    config: &Config,
    values: &BTreeMap<String, String>,
    confirm_off: bool,
    actor: Option<Uuid>,
) -> Result<SaveOutcome, SettingsError> {
    let mut candidate = config.clone();
    let mut changes = Vec::new();
    let mut errors = BTreeMap::new();
    for def in FIELDS {
        let field = field_name(def);
        let Some(raw) = values.get(field) else {
            continue;
        };
        if config.resolve_def(def).source == Source::Env {
            continue;
        }
        let raw = def_normalized(def, raw);
        let blank = raw.trim().is_empty();
        let shown = value(config, def);
        // A blank secret keeps the stored one; an unchanged value is not
        // pinned into the database.
        if raw == shown || (blank && (def.secret || shown.is_empty())) {
            continue;
        }
        if def.kind == SettingKind::Bool && raw != "true" && raw != "false" {
            errors.insert(field.to_owned(), "is invalid".to_owned());
            continue;
        }
        if let Err(message) = validation::text_error(field, &raw) {
            errors.insert(field.to_owned(), message);
        }
        let stored = (!blank).then_some(raw);
        candidate = candidate.with_overlay_change(def.key, stored.as_deref());
        changes.push((def.key, stored));
    }
    for (field, message) in validation::form_errors(&candidate) {
        if !validation::locked(&candidate, field) {
            errors.entry(field.to_owned()).or_insert(message);
        }
    }
    let turns_off = settings::is_enabled(config) && !settings::is_enabled(&candidate);
    if turns_off && !confirm_off {
        return Ok(SaveOutcome::ConfirmOff);
    }
    if !errors.is_empty() {
        return Ok(SaveOutcome::Invalid(errors));
    }
    settings.save_many(&changes, actor).await?;
    Ok(SaveOutcome::Saved)
}

fn def_normalized(def: &SettingDef, raw: &str) -> String {
    match def.key {
        "vpn.provider" | "vpn.type" => validation::normalize_identifier(raw),
        "vpn.enabled" | "vpn.port_forwarding" => raw.trim().to_owned(),
        _ => raw.to_owned(),
    }
}
