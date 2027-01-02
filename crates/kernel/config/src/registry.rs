//! Setting descriptions and per-key resolution with provenance.

use std::collections::{BTreeMap, HashSet};

use figment::value::Value;
use serde::Serialize;
use serde_json::Value as Json;

use crate::{Config, ConfigError, DatabaseConfig, Section, ServerConfig};

/// How a setting's raw string is parsed and edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    /// Elixir's lenient boolean forms (`true`/`1`/`yes`/`on`,
    /// `false`/`0`/`no`/`off`, trimmed and case-insensitive).
    Bool,
    /// `Mydia.Config.Loader.parse_boolean/1`: trimmed, case-insensitive
    /// `true`/`1` and `false`/`0` only (`yes`/`on` are not accepted).
    StrictBool,
    Int,
    String,
    List,
    /// Matches an option exactly, as Elixir's schema inclusion validations do.
    Select(&'static [&'static str]),
    /// Trims and case-folds before matching an option, returning the option as
    /// listed (Elixir's env enum parsers: `String.trim() |> String.downcase()`).
    CaseFoldingSelect(&'static [&'static str]),
}

/// Describes one setting for the admin UI. Build with [`SettingDef::new`]
/// and the chained setters, usually in a `const`.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent per-key properties, each set by its own const builder"
)]
pub struct SettingDef {
    pub key: &'static str,
    /// The stored `config_settings.category` (`"server"`, `"auth"`, ...).
    pub category: &'static str,
    /// The English label, an Elixir msgid.
    pub label: &'static str,
    pub kind: SettingKind,
    /// Environment variables that set the key; the first one set wins.
    pub env: &'static [&'static str],
    pub secret: bool,
    /// Whether the admin UI and the API may store the key. A stored row of a
    /// key they may not is ignored.
    pub editable: bool,
    /// Only the environment sets the key: the YAML file is not read for it.
    pub env_only: bool,
    pub placeholder: Option<&'static str>,
    /// The Elixir schema default as a raw string, parsed with `kind`. `None`
    /// means unset. A kernel section's own default takes precedence.
    pub default: Option<&'static str>,
    /// A stored row wins over the environment (Elixir's crash reporting
    /// toggle); such a setting stays editable while its variable is set.
    pub db_over_env: bool,
    /// An Elixir `Schema.Paths` direct-lookup key: read by key from its
    /// `config_settings` row, never part of Elixir's runtime config, so the
    /// legacy `/api/v1/config` API reports no value for it.
    pub direct_lookup: bool,
    /// Why nothing in the port reads this setting yet, when nothing does.
    /// `parity check` fails on a `SettingDef` const no code reads unless it
    /// carries this, and on a `verified` ledger entry for a key that does.
    pub unconsumed: Option<&'static str>,
    /// A rule over the whole configuration as it would be once the value is
    /// saved: `validate(candidate, key, raw)` gets the config with `raw`
    /// already overlaid on `key`, so it can check the value against its
    /// sibling settings (Elixir's changeset validations, such as a VPN type
    /// the provider does not offer). Run by the settings API before a write
    /// and before a delete (with no value).
    pub validate: Option<ValidateRule>,
    /// Rewrites a value before it is validated and stored (Elixir's
    /// `update_change` in a settings changeset, such as a VPN provider
    /// trimmed and lowercased).
    pub normalize: Option<NormalizeRule>,
    /// A setting whose value in the environment or the YAML file turns this
    /// boolean on while no layer sets it (`FLARESOLVERR_URL` alone enables
    /// `FlareSolverr`). A value saved in the database does not: there the admin
    /// UI shows both settings and saves what was chosen.
    pub on_when_declared: Option<&'static SettingDef>,
}

/// See [`SettingDef::validate`].
pub type ValidateRule = fn(&Config, &str, &str) -> Result<(), String>;

/// See [`SettingDef::normalize`].
pub type NormalizeRule = fn(&str) -> String;

impl SettingDef {
    /// An editable, non-secret setting with no variables and no default.
    pub const fn new(
        key: &'static str,
        category: &'static str,
        label: &'static str,
        kind: SettingKind,
    ) -> Self {
        Self {
            key,
            category,
            label,
            kind,
            env: &[],
            secret: false,
            editable: true,
            env_only: false,
            placeholder: None,
            default: None,
            db_over_env: false,
            direct_lookup: false,
            unconsumed: None,
            validate: None,
            normalize: None,
            on_when_declared: None,
        }
    }

    #[must_use]
    pub const fn env(mut self, env: &'static [&'static str]) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub const fn default(mut self, raw: &'static str) -> Self {
        self.default = Some(raw);
        self
    }

    #[must_use]
    pub const fn placeholder(mut self, text: &'static str) -> Self {
        self.placeholder = Some(text);
        self
    }

    #[must_use]
    pub const fn secret(mut self) -> Self {
        self.secret = true;
        self
    }

    /// Shown but never written from the admin UI or the API; a row stored
    /// anyway (by an older release, say) is ignored.
    #[must_use]
    pub const fn read_only(mut self) -> Self {
        self.editable = false;
        self
    }

    /// See [`SettingDef::env_only`]. Use with [`read_only`](Self::read_only).
    #[must_use]
    pub const fn env_only(mut self) -> Self {
        self.env_only = true;
        self
    }

    #[must_use]
    pub const fn db_over_env(mut self) -> Self {
        self.db_over_env = true;
        self
    }

    #[must_use]
    pub const fn direct_lookup(mut self) -> Self {
        self.direct_lookup = true;
        self
    }

    /// Registered and shown, but no code reads it yet; `reason` says what is
    /// missing. Checked by `parity check` (see [`SettingDef::unconsumed`]).
    #[must_use]
    pub const fn unconsumed(mut self, reason: &'static str) -> Self {
        self.unconsumed = Some(reason);
        self
    }

    /// Checks every write of this key against the configuration it would
    /// produce (see [`SettingDef::validate`]).
    #[must_use]
    pub const fn validate_with(
        mut self,
        rule: fn(&Config, &str, &str) -> Result<(), String>,
    ) -> Self {
        self.validate = Some(rule);
        self
    }

    /// Rewrites each value before it is validated and stored (see
    /// [`SettingDef::normalize`]).
    #[must_use]
    pub const fn normalize_with(mut self, rule: fn(&str) -> String) -> Self {
        self.normalize = Some(rule);
        self
    }

    /// See [`SettingDef::on_when_declared`].
    #[must_use]
    pub const fn on_when_declared(mut self, other: &'static SettingDef) -> Self {
        self.on_when_declared = Some(other);
        self
    }

    /// [`normalize`](Self::normalize) applied to `raw`, or `raw` unchanged.
    pub fn normalized(&self, raw: &str) -> String {
        match self.normalize {
            Some(rule) => rule(raw),
            None => raw.to_owned(),
        }
    }

    /// Runs [`validate`](Self::validate) for saving `raw` over `config`.
    pub fn check_change(&self, config: &Config, raw: &str) -> Result<(), String> {
        let raw = self.normalized(raw);
        self.check_overlay(config, Some(&raw))
    }

    /// Runs [`validate`](Self::validate) for removing this key's stored row:
    /// the configuration without it, with no value.
    pub fn check_removal(&self, config: &Config) -> Result<(), String> {
        self.check_overlay(config, None)
    }

    fn check_overlay(&self, config: &Config, raw: Option<&str>) -> Result<(), String> {
        match self.validate {
            Some(rule) => rule(
                &config.with_overlay_change(self.key, raw),
                self.key,
                raw.unwrap_or(""),
            ),
            None => Ok(()),
        }
    }

    /// [`default`](Self::default) parsed with `kind`.
    pub fn default_value(&self) -> Option<Json> {
        self.default
            .and_then(|raw| parse_value(&self.kind, raw).ok())
    }

    /// Whether `value` has the shape `kind` parses to.
    pub fn accepts(&self, value: &Json) -> bool {
        match self.kind {
            SettingKind::Bool | SettingKind::StrictBool => value.is_boolean(),
            SettingKind::Int => value.is_i64(),
            SettingKind::String => value.is_string(),
            SettingKind::List => value.is_array(),
            SettingKind::Select(options) | SettingKind::CaseFoldingSelect(options) => {
                value.as_str().is_some_and(|v| options.contains(&v))
            }
        }
    }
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
    match kind {
        SettingKind::Select(options) => {
            // Elixir compares the stored string against the allowed set
            // exactly: no trimming or case folding.
            if options.contains(&raw) {
                Ok(Json::String(raw.to_owned()))
            } else {
                Err(format!("expected one of: {}", options.join(", ")))
            }
        }
        SettingKind::CaseFoldingSelect(options) => {
            let normalized = raw.trim();
            options
                .iter()
                .find(|option| option.eq_ignore_ascii_case(normalized))
                .map_or_else(
                    || Err(format!("expected one of: {}", options.join(", "))),
                    |option| Ok(Json::String((*option).to_owned())),
                )
        }
        SettingKind::StrictBool => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Ok(Json::Bool(true)),
            "false" | "0" => Ok(Json::Bool(false)),
            _ => Err("expected a boolean (true/false)".to_owned()),
        },
        SettingKind::Bool => match raw.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Json::Bool(true)),
            "false" | "0" | "no" | "off" => Ok(Json::Bool(false)),
            _ => Err("expected a boolean (true/false)".to_owned()),
        },
        SettingKind::Int => raw
            .trim()
            .parse::<i64>()
            .map(Json::from)
            .map_err(|_| "expected an integer".to_owned()),
        SettingKind::String => Ok(Json::String(raw.trim().to_owned())),
        SettingKind::List => Ok(Json::Array(
            raw.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| Json::String(p.to_owned()))
                .collect(),
        )),
    }
}

/// A raw layer value as JSON; unparseable text stays a string so the admin
/// UI can still show what is stored.
fn raw_json(kind: &SettingKind, raw: &str) -> Json {
    parse_value(kind, raw).unwrap_or_else(|_| Json::String(raw.to_owned()))
}

/// A stored row as JSON. A blank row of a non-string setting is Elixir's
/// cleared value (`Schema.Paths.cast_value/2` casts `""` to nil).
fn overlay_json(kind: &SettingKind, raw: &str) -> Option<Json> {
    (*kind == SettingKind::String || !raw.trim().is_empty()).then(|| raw_json(kind, raw))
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
        let stored = key.split('.').next() != Some(DatabaseConfig::KEY);
        self.resolve_in(key, kind, env, stored, true)
    }

    /// [`resolve`](Self::resolve), reading stored rows only when `stored` and
    /// the YAML file only when `yaml`.
    fn resolve_in(
        &self,
        key: &str,
        kind: &SettingKind,
        env: &[&'static str],
        stored: bool,
        yaml: bool,
    ) -> Resolved {
        let layers = &self.layers;
        let found = |value, source, env_var| Resolved {
            value: Some(value),
            source,
            env_var,
        };
        for var in env {
            if let Some(raw) = layers.env.get(*var).filter(|v| !v.is_empty()) {
                let var = self.env_name_in_use(var);
                return found(raw_json(kind, raw), Source::Env, Some(var));
            }
        }
        if stored && let Some(raw) = layers.overlay.get(key) {
            return Resolved {
                value: overlay_json(kind, raw),
                source: Source::Database,
                env_var: None,
            };
        }
        if yaml && let Some(value) = yaml_at(&layers.yaml, key) {
            return found(value, Source::Yaml, None);
        }
        Resolved {
            value: kernel_default(key),
            source: Source::Default,
            env_var: None,
        }
    }

    /// [`resolve`](Self::resolve) for a registered setting: a stored row first
    /// when the def says the database wins over the environment, and the
    /// def's default when no layer (nor a kernel section default) has one.
    pub fn resolve_def(&self, def: &SettingDef) -> Resolved {
        if def.db_over_env
            && let Some(raw) = self.layers.overlay.get(def.key)
        {
            return Resolved {
                value: overlay_json(&def.kind, raw),
                source: Source::Database,
                env_var: None,
            };
        }
        let mut resolved =
            self.resolve_in(def.key, &def.kind, def.env, def.editable, !def.env_only);
        if resolved.source == Source::Default
            && def
                .on_when_declared
                .is_some_and(|other| self.declared(other))
        {
            resolved.value = Some(Json::Bool(true));
        }
        if resolved.source == Source::Default && resolved.value.is_none() {
            resolved.value = def.default_value();
        }
        resolved
    }

    /// Whether the environment or the YAML file gives `def` a non-empty value.
    fn declared(&self, def: &SettingDef) -> bool {
        let resolved = self.resolve_def(def);
        matches!(resolved.source, Source::Env | Source::Yaml)
            && resolved
                .value
                .is_some_and(|value| value.as_str().is_none_or(|text| !text.trim().is_empty()))
    }

    /// The effective value of a registered setting with its kind's shape: an
    /// unparseable layer value (a bad row, say) gives the def's default, as
    /// Elixir skips unusable rows.
    pub fn typed(&self, def: &SettingDef) -> Option<Json> {
        self.resolve_def(def)
            .value
            .filter(|v| def.accepts(v))
            .or_else(|| def.default_value())
    }

    /// The raw `config_settings` rows, key to value.
    pub fn overlay_rows(&self) -> &BTreeMap<String, String> {
        &self.layers.overlay
    }
}
