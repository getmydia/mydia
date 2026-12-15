//! Settings the `accounts` slice owns (`auth.*`), registered through
//! `AccountsFeature::settings()`. Read them per request from the config
//! handle; never cache them (ruling R6).
//!
//! `SettingDef` carries no default, and `Config::resolve` knows only the
//! kernel sections' defaults, so a reader falls back to the constants below
//! when a key resolves to nothing. They are Elixir's
//! (`Mydia.Config.Schema`, `auth` embed, at commit 870a9ecb0).

use mydia_config::{SettingDef, SettingKind};

pub const LOCAL_ENABLED: &str = "auth.local_enabled";
pub const OIDC_ENABLED: &str = "auth.oidc_enabled";
pub const OIDC_LINK_BY_EMAIL: &str = "auth.oidc_link_by_email";
pub const OIDC_DEFAULT_ROLE: &str = "auth.oidc_default_role";

/// Elixir default of `auth.local_enabled`.
pub const DEFAULT_LOCAL_ENABLED: bool = true;
/// Elixir default of `auth.oidc_enabled`.
pub const DEFAULT_OIDC_ENABLED: bool = false;
/// Elixir default of `auth.oidc_link_by_email`.
pub const DEFAULT_OIDC_LINK_BY_EMAIL: bool = false;
/// Elixir default of `auth.oidc_default_role`.
pub const DEFAULT_OIDC_DEFAULT_ROLE: &str = "guest";

/// `AuthChangeset.oidc_default_roles/0`: admin is deliberately absent.
pub const OIDC_DEFAULT_ROLES: &[&str] = &["guest", "readonly", "user"];

fn def(
    key: &'static str,
    label: &'static str,
    kind: SettingKind,
    env: &'static [&'static str],
) -> SettingDef {
    SettingDef {
        key,
        category: "auth",
        label,
        kind,
        env,
        secret: false,
        editable: true,
        placeholder: None,
    }
}

/// The `auth.*` setting definitions. Labels are the Elixir msgids
/// (`AdminSettingsLive.Labels.label/1`).
pub fn defs() -> Vec<SettingDef> {
    vec![
        def(
            LOCAL_ENABLED,
            "Local Auth Enabled",
            SettingKind::Bool,
            &["LOCAL_AUTH_ENABLED"],
        ),
        def(
            OIDC_ENABLED,
            "OIDC Enabled",
            SettingKind::Bool,
            &["OIDC_ENABLED"],
        ),
        def(
            OIDC_LINK_BY_EMAIL,
            "Link SSO Accounts by Email",
            SettingKind::Bool,
            &["OIDC_LINK_BY_EMAIL"],
        ),
        def(
            OIDC_DEFAULT_ROLE,
            "Default Role for New SSO Users",
            SettingKind::Select(OIDC_DEFAULT_ROLES),
            &["OIDC_DEFAULT_ROLE"],
        ),
    ]
}
