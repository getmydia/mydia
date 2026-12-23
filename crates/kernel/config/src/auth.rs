//! Cross-key `auth` section rules, ported from `Mydia.Config.Schema`'s
//! `validate_configuration/1` and `Mydia.Config.Schema.AuthChangeset`.

use figment::value::Value as FigmentValue;
use serde_json::Value;

use super::Layers;
use crate::{ConfigError, SettingKind, parse_value};

const OIDC_DEFAULT_ROLES: &[&str] = &["guest", "readonly", "user"];

fn auth_error(message: impl Into<String>) -> ConfigError {
    ConfigError::Section {
        section: "auth".to_owned(),
        message: message.into(),
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    parse_value(&SettingKind::Bool, raw)
        .ok()
        .and_then(|value| value.as_bool())
}

impl Layers {
    fn auth_env(&self, var: &str) -> Option<String> {
        self.env.get(var).filter(|value| !value.is_empty()).cloned()
    }

    fn auth_yaml(&self, key: &str) -> Option<String> {
        let Some(FigmentValue::Dict(_, auth)) = self.yaml.get("auth") else {
            return None;
        };
        let field = key.strip_prefix("auth.")?;
        let value = serde_json::to_value(auth.get(field)?).ok()?;
        match value {
            Value::String(value) => Some(value),
            Value::Bool(value) => Some(value.to_string()),
            Value::Number(value) => Some(value.to_string()),
            Value::Null => Some(String::new()),
            _ => None,
        }
    }

    /// An `auth.*` boolean: env, then a usable overlay row, then YAML, then
    /// the default. An unusable stored row is skipped (as Elixir's config
    /// merge does); an invalid env or YAML value fails.
    fn auth_bool(&self, key: &str, env_var: &str, default: bool) -> Result<bool, ConfigError> {
        if let Some(raw) = self.auth_env(env_var) {
            let value = parse_bool(&raw).ok_or_else(|| ConfigError::InvalidValue {
                key: key.to_owned(),
                origin: format!("environment variable {env_var}"),
                expected: "a boolean (true/false)".to_owned(),
            })?;
            return Ok(value);
        }
        if let Some(raw) = self.overlay.get(key) {
            if let Some(value) = parse_bool(raw) {
                return Ok(value);
            }
            tracing::warn!(
                "Ignoring unusable config_settings row: `{key}`: expected a boolean (true/false)"
            );
        }
        if let Some(raw) = self.auth_yaml(key) {
            if let Some(value) = parse_bool(&raw) {
                return Ok(value);
            }
            return Err(auth_error(format!(
                "`{key}` must be a boolean (true/false)"
            )));
        }
        Ok(default)
    }

    /// An `auth.*` string setting. Blank means unset, and an explicit blank
    /// overlay row clears a YAML value like Elixir's overlay cast.
    fn auth_string(&self, key: &str, env_var: &str) -> Option<String> {
        let present = |raw: String| {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        if let Some(raw) = self.auth_env(env_var) {
            return present(raw);
        }
        if let Some(raw) = self.overlay.get(key) {
            return present(raw.clone());
        }
        self.auth_yaml(key).and_then(present)
    }

    fn auth_role(&self) -> Result<String, ConfigError> {
        let check = |raw: &str| -> Result<String, ConfigError> {
            let value = raw.trim();
            if OIDC_DEFAULT_ROLES.contains(&value) {
                Ok(value.to_owned())
            } else {
                Err(auth_error(format!(
                    "auth.oidc_default_role: {value:?} is not one of {}",
                    OIDC_DEFAULT_ROLES.join(", ")
                )))
            }
        };
        if let Some(raw) = self.auth_env("OIDC_DEFAULT_ROLE") {
            return check(&raw);
        }
        if let Some(raw) = self.overlay.get("auth.oidc_default_role") {
            if let Ok(value) = check(raw) {
                return Ok(value);
            }
            tracing::warn!(
                "Ignoring unusable config_settings row: `auth.oidc_default_role`: expected one of guest, readonly, user"
            );
        }
        if let Some(raw) = self.auth_yaml("auth.oidc_default_role") {
            return check(&raw);
        }
        Ok("guest".to_owned())
    }

    /// Enforces the `auth` rules that span keys: at least one sign-in method
    /// enabled, OIDC credentials when OIDC is enabled, and a valid default
    /// role.
    pub(crate) fn validate_auth(&self) -> Result<(), ConfigError> {
        let local_enabled = self.auth_bool("auth.local_enabled", "LOCAL_AUTH_ENABLED", true)?;
        let oidc_enabled = self.auth_bool("auth.oidc_enabled", "OIDC_ENABLED", false)?;
        let issuer = self.auth_string("auth.oidc_issuer", "OIDC_ISSUER");
        let discovery = self.auth_string(
            "auth.oidc_discovery_document_uri",
            "OIDC_DISCOVERY_DOCUMENT_URI",
        );
        let client_id = self.auth_string("auth.oidc_client_id", "OIDC_CLIENT_ID");
        let client_secret = self.auth_string("auth.oidc_client_secret", "OIDC_CLIENT_SECRET");
        self.auth_role()?;

        if oidc_enabled {
            let mut problems = Vec::new();
            if client_id.is_none() {
                problems.push("`auth.oidc_client_id` can't be blank".to_owned());
            }
            if client_secret.is_none() {
                problems.push("`auth.oidc_client_secret` can't be blank".to_owned());
            }
            if issuer.is_none() && discovery.is_none() {
                problems.push(
                    "either oidc_issuer or oidc_discovery_document_uri must be provided when OIDC is enabled"
                        .to_owned(),
                );
            }
            if !problems.is_empty() {
                return Err(auth_error(problems.join("; ")));
            }
        }
        if !local_enabled && !oidc_enabled {
            return Err(auth_error(
                "at least one authentication method (local or OIDC) must be enabled",
            ));
        }
        Ok(())
    }
}
