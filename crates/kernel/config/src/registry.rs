//! Setting descriptions and per-key resolution with provenance.

use std::collections::{BTreeMap, HashSet};

use figment::value::Value;
use serde::Serialize;
use serde_json::Value as Json;

use crate::{Config, ConfigError, DatabaseConfig, Section, ServerConfig};

/// How a setting's raw string is parsed and edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Int,
    String,
    List,
    Select(&'static [&'static str]),
}

/// Describes one setting for the admin UI.
#[derive(Debug, Clone)]
pub struct SettingDef {
    pub key: &'static str,
    /// The stored `config_settings.category` (`"server"`, `"auth"`, ...).
    pub category: &'static str,
    pub label: &'static str,
    pub kind: SettingKind,
    pub env: &'static [&'static str],
    pub secret: bool,
    pub editable: bool,
    pub placeholder: Option<&'static str>,
}

/// All known settings, unique by key.
#[derive(Debug, Clone, Default)]
pub struct SettingsRegistry {
    defs: Vec<SettingDef>,
}

impl SettingsRegistry {
    pub fn new(defs: Vec<SettingDef>) -> Result<Self, ConfigError> {
        let mut seen = HashSet::new();
        for def in &defs {
            if !seen.insert(def.key) {
                return Err(ConfigError::Section {
                    section: "settings".to_owned(),
                    message: format!("duplicate setting key `{}`", def.key),
                });
            }
        }
        Ok(Self { defs })
    }

    pub fn get(&self, key: &str) -> Option<&SettingDef> {
        self.defs.iter().find(|d| d.key == key)
    }

    pub fn all(&self) -> &[SettingDef] {
        &self.defs
    }
}

/// The layer a resolved value came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Source {
    #[serde(rename = "environment_variable")]
    Env,
    #[serde(rename = "database")]
    Database,
    #[serde(rename = "yaml")]
    Yaml,
    #[serde(rename = "default")]
    Default,
}

/// A setting's effective value and where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub value: Option<Json>,
    pub source: Source,
    /// The environment variable that supplied the value, when `source` is `Env`.
    pub env_var: Option<&'static str>,
}

/// Parses a raw string the way Elixir casts settings.
pub fn parse_value(kind: &SettingKind, raw: &str) -> Result<Json, String> {
    let raw = raw.trim();
    match kind {
        SettingKind::Bool => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Json::Bool(true)),
            "false" | "0" => Ok(Json::Bool(false)),
            _ => Err("expected a boolean (true/false)".to_owned()),
        },
        SettingKind::Int => raw
            .parse::<i64>()
            .map(Json::from)
            .map_err(|_| "expected an integer".to_owned()),
        SettingKind::String => Ok(Json::String(raw.to_owned())),
        SettingKind::List => Ok(Json::Array(
            raw.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| Json::String(p.to_owned()))
                .collect(),
        )),
        SettingKind::Select(options) => {
            if options.contains(&raw) {
                Ok(Json::String(raw.to_owned()))
            } else {
                Err(format!("expected one of: {}", options.join(", ")))
            }
        }
    }
}

/// A raw layer value as JSON; unparseable text stays a string so the admin
/// UI can still show what is stored.
fn raw_json(kind: &SettingKind, raw: &str) -> Json {
    parse_value(kind, raw).unwrap_or_else(|_| Json::String(raw.to_owned()))
}

fn json_at(mut cur: &Json, key: &str) -> Option<Json> {
    for part in key.split('.') {
        cur = cur.get(part)?;
    }
    (!cur.is_null()).then(|| cur.clone())
}

fn kernel_default(key: &str) -> Option<Json> {
    let (section, rest) = key.split_once('.')?;
    let default = match section {
        ServerConfig::KEY => serde_json::to_value(ServerConfig::default()),
        DatabaseConfig::KEY => serde_json::to_value(DatabaseConfig::default()),
        _ => return None,
    }
    .ok()?;
    json_at(&default, rest)
}

fn yaml_at(yaml: &figment::value::Dict, key: &str) -> Option<Json> {
    let mut parts = key.split('.');
    let mut cur = yaml.get(parts.next()?)?;
    for part in parts {
        match cur {
            Value::Dict(_, d) => cur = d.get(part)?,
            _ => return None,
        }
    }
    let json = serde_json::to_value(cur).ok()?;
    (!json.is_null()).then_some(json)
}

impl Config {
    /// Resolves one key across the layers: env (first listed variable that is
    /// set), the overlay, YAML, then the kernel section default.
    pub fn resolve(&self, key: &str, kind: &SettingKind, env: &[&'static str]) -> Resolved {
        let layers = &self.layers;
        let found = |value, source, env_var| Resolved {
            value: Some(value),
            source,
            env_var,
        };
        for var in env {
            if let Some(raw) = layers.env.get(*var).filter(|v| !v.is_empty()) {
                return found(raw_json(kind, raw), Source::Env, Some(var));
            }
        }
        if key.split('.').next() != Some(DatabaseConfig::KEY)
            && let Some(raw) = layers.overlay.get(key)
        {
            return found(raw_json(kind, raw), Source::Database, None);
        }
        if let Some(value) = yaml_at(&layers.yaml, key) {
            return found(value, Source::Yaml, None);
        }
        Resolved {
            value: kernel_default(key),
            source: Source::Default,
            env_var: None,
        }
    }

    /// The raw `config_settings` rows, key to value.
    pub fn overlay_rows(&self) -> &BTreeMap<String, String> {
        &self.layers.overlay
    }
}
