//! Settings the `accounts` slice owns (`auth.*`), registered through
//! `AccountsFeature::settings()`. Read them per request from the config
//! handle with `Config::typed`; never cache them (ruling R6). Defaults are
//! Elixir's (`Mydia.Config.Schema`, `auth` embed, at commit 870a9ecb0);
//! labels are the Elixir msgids (`AdminSettingsLive.Labels.label/1`).

use mydia_config::{SettingDef, SettingKind};

/// `AuthChangeset.oidc_default_roles/0`: admin is deliberately absent.
pub const OIDC_DEFAULT_ROLES: &[&str] = &["guest", "readonly", "user"];

pub const LOCAL_ENABLED: SettingDef = SettingDef::new(
    "auth.local_enabled",
    "auth",
    "Local Auth Enabled",
    SettingKind::Bool,
)
.env(&["LOCAL_AUTH_ENABLED"])
.default("true");

pub const OIDC_ENABLED: SettingDef = SettingDef::new(
    "auth.oidc_enabled",
    "auth",
    "OIDC Enabled",
    SettingKind::Bool,
)
.env(&["OIDC_ENABLED"])
.default("false");

pub const OIDC_ISSUER: SettingDef = SettingDef::new(
    "auth.oidc_issuer",
    "auth",
    "auth.oidc_issuer",
    SettingKind::String,
)
.env(&["OIDC_ISSUER"]);

pub const OIDC_DISCOVERY_DOCUMENT_URI: SettingDef = SettingDef::new(
    "auth.oidc_discovery_document_uri",
    "auth",
    "auth.oidc_discovery_document_uri",
    SettingKind::String,
)
.env(&["OIDC_DISCOVERY_DOCUMENT_URI"]);

pub const OIDC_CLIENT_ID: SettingDef = SettingDef::new(
    "auth.oidc_client_id",
    "auth",
    "auth.oidc_client_id",
    SettingKind::String,
)
.env(&["OIDC_CLIENT_ID"]);

pub const OIDC_CLIENT_SECRET: SettingDef = SettingDef::new(
    "auth.oidc_client_secret",
    "auth",
    "auth.oidc_client_secret",
    SettingKind::String,
)
.env(&["OIDC_CLIENT_SECRET"])
.secret();

pub const OIDC_REDIRECT_URI: SettingDef = SettingDef::new(
    "auth.oidc_redirect_uri",
    "auth",
    "auth.oidc_redirect_uri",
    SettingKind::String,
)
.env(&["OIDC_REDIRECT_URI"]);

pub const OIDC_SCOPES: SettingDef = SettingDef::new(
    "auth.oidc_scopes",
    "auth",
    "auth.oidc_scopes",
    SettingKind::String,
)
.env(&["OIDC_SCOPES"])
.default("openid profile email");

pub const OIDC_LINK_BY_EMAIL: SettingDef = SettingDef::new(
    "auth.oidc_link_by_email",
    "auth",
    "Link SSO Accounts by Email",
    SettingKind::Bool,
)
.env(&["OIDC_LINK_BY_EMAIL"])
.default("false");

pub const OIDC_DEFAULT_ROLE: SettingDef = SettingDef::new(
    "auth.oidc_default_role",
    "auth",
    "Default Role for New SSO Users",
    SettingKind::Select(OIDC_DEFAULT_ROLES),
)
.env(&["OIDC_DEFAULT_ROLE"])
.default("guest");

/// The `auth.*` setting definitions, in the Elixir admin page's order.
pub fn defs() -> Vec<SettingDef> {
    vec![
        LOCAL_ENABLED,
        OIDC_ENABLED,
        OIDC_ISSUER,
        OIDC_DISCOVERY_DOCUMENT_URI,
        OIDC_CLIENT_ID,
        OIDC_CLIENT_SECRET,
        OIDC_REDIRECT_URI,
        OIDC_SCOPES,
        OIDC_LINK_BY_EMAIL,
        OIDC_DEFAULT_ROLE,
    ]
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn defaults_are_elixirs() {
        let defaults: Vec<_> = defs().iter().map(SettingDef::default_value).collect();
        assert_eq!(
            defaults,
            [
                Some(json!(true)),
                Some(json!(false)),
                None,
                None,
                None,
                None,
                None,
                Some(json!("openid profile email")),
                Some(json!(false)),
                Some(json!("guest"))
            ]
        );
    }
}
