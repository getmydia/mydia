//! Layered configuration: defaults < YAML file < `config_settings` overlay < environment.
//!
//! Keys, defaults and environment variables follow the Elixir server so existing
//! `config.yml` files and deployments keep working. The `database` section is
//! never read from the overlay.

mod auth;
mod data_root;
mod database;
mod env_names;
mod handle;
mod overlay;
mod registry;
mod sections;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::BuildHasher;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use figment::providers::{Format, Serialized, Yaml};
use figment::value::{Dict, Num, Value};
use figment::{Figment, Metadata, Profile, Provider};
use mydia_db::{Db, DbConfig};

pub use data_root::{
    GeneratedMediaBase, data_root, ensure_data_root, generated_media_base, set_boot_data_root,
};
pub use database::{DatabaseConfig, POSTGRES_POOL_SIZE, SQLITE_POOL_SIZE};
pub use env_names::{add_current_names, prefixed_env_in_use, supplied_name};
pub use handle::ConfigHandle;
pub use registry::{Resolved, SettingDef, SettingKind, SettingsRegistry, Source, parse_value};
pub use sections::{
    Section, ServerConfig, URL_SCHEMES, deprecated_env_in_use, is_url_scheme, listen_ip,
};

/// Errors from loading configuration. Messages name the key and where its
/// value came from, and never echo values (they may be secrets).
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read config file {path}: {message}")]
    File { path: PathBuf, message: String },
    #[error("invalid YAML in config file {path}: {message}")]
    Yaml { path: PathBuf, message: String },
    #[error("invalid value for `{key}` from {origin}: expected {expected}")]
    InvalidValue {
        key: String,
        origin: String,
        expected: String,
    },
    #[error("invalid configuration for section `{section}`: {message}")]
    Section { section: String, message: String },
    #[error("cannot read the config_settings overlay: {0}")]
    Overlay(String),
}

/// Where to read configuration from.
#[derive(Debug, Clone)]
pub struct LoadOptions {
    pub config_file: PathBuf,
    /// Variables by their current name. [`Default`] also resolves the
    /// deprecated `MYDIA_` names ([`add_current_names`]).
    pub env: HashMap<String, String>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        let mut env: HashMap<String, String> = std::env::vars().collect();
        add_current_names(&mut env);
        Self {
            config_file: default_config_file(&env),
            env,
        }
    }
}

/// The config file read when no `--config` names one: `CONFIG_FILE`
/// (the Docker image sets `/config/config.yml`), else `config/config.yml` in
/// the working directory. The latter is also read while the former does not
/// exist, for containers that mount their file at `/app/config/config.yml`.
pub fn default_config_file<S: BuildHasher>(env: &HashMap<String, String, S>) -> PathBuf {
    let named = env.get("CONFIG_FILE").filter(|path| !path.is_empty());
    select_config_file(named.map(Path::new), Path::new("config/config.yml"))
}

/// A named file gives way to `fallback` only when it is known to be missing
/// and the fallback is not: a file that cannot be checked is still selected,
/// so reading it reports why.
fn select_config_file(named: Option<&Path>, fallback: &Path) -> PathBuf {
    let missing = |path: &Path| matches!(path.try_exists(), Ok(false));
    match named {
        Some(path) if !missing(path) || missing(fallback) => path,
        _ => fallback,
    }
    .to_owned()
}

/// What is needed before a database connection exists.
#[derive(Debug, Clone)]
pub struct Bootstrap {
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    pub db: DbConfig,
}

/// Full configuration, including the database overlay.
#[derive(Debug, Clone)]
pub struct Config {
    layers: Layers,
    /// Sections whose skipped overlay rows were already logged: once per
    /// loaded config, not once per request.
    warned: Arc<Mutex<BTreeSet<&'static str>>>,
}

#[derive(Debug, Clone)]
struct Layers {
    file: PathBuf,
    yaml: Dict,
    overlay: BTreeMap<String, String>,
    env: HashMap<String, String>,
}

/// Defaults < YAML < env, without touching a database.
pub fn load_bootstrap(opts: &LoadOptions) -> Result<Bootstrap, ConfigError> {
    let layers = Layers {
        file: opts.config_file.clone(),
        yaml: read_yaml(&opts.config_file)?,
        overlay: BTreeMap::new(),
        env: opts.env.clone(),
    };
    let server = layers.section::<ServerConfig>()?;
    let database = layers.section::<DatabaseConfig>()?;
    let db = database.resolve(&opts.env)?;
    Ok(Bootstrap {
        server,
        database,
        db,
    })
}

/// Defaults < YAML < env, without the settings saved in the database, for a
/// command that must not open it (`mydia update` runs beside the server).
pub fn load_without_database(opts: &LoadOptions) -> Result<Config, ConfigError> {
    Ok(Config {
        layers: Layers {
            file: opts.config_file.clone(),
            yaml: read_yaml(&opts.config_file)?,
            overlay: BTreeMap::new(),
            env: opts.env.clone(),
        },
        warned: Arc::default(),
    })
}

/// A whole-configuration check a slice owns for a declared list no
/// [`Section`] models (Elixir's schema changeset validations for YAML/env
/// lists such as `indexers`). Run by config load and reload; a failure aborts
/// boot with a [`ConfigError`] naming the key and its source.
pub type ConfigValidator = fn(&Config) -> Result<(), ConfigError>;

/// Defaults < YAML < `config_settings` overlay < env.
pub async fn load(opts: &LoadOptions, db: &Db) -> Result<Config, ConfigError> {
    load_with_validators(opts, db, &[]).await
}

/// [`load`], then each slice's [`ConfigValidator`] in order.
pub async fn load_with_validators(
    opts: &LoadOptions,
    db: &Db,
    validators: &[ConfigValidator],
) -> Result<Config, ConfigError> {
    let config = Config {
        layers: Layers {
            file: opts.config_file.clone(),
            yaml: read_yaml(&opts.config_file)?,
            overlay: overlay::read(db).await?,
            env: opts.env.clone(),
        },
        warned: Arc::default(),
    };
    config.validate_auth()?;
    for validate in validators {
        validate(&config)?;
    }
    Ok(config)
}

impl Config {
    /// The YAML config file this configuration was read from.
    pub fn config_file(&self) -> &Path {
        &self.layers.file
    }

    /// Resolves one section across all layers. Unusable overlay rows are
    /// logged the first time this config resolves the section.
    pub fn section<S: Section>(&self) -> Result<S, ConfigError> {
        let (section, skipped) = self.layers.section_and_skipped::<S>();
        if !skipped.is_empty() && self.first_warning(S::KEY) {
            log_skipped(&skipped);
        }
        section
    }

    /// Puts the YAML values of the section's [`Section::BOOT_KEYS`] back to
    /// those of `running`, the config being replaced.
    fn keep_boot_keys<S: Section>(&mut self, running: &Config) {
        let field = |key: &'static str| key.split_once('.').map_or(key, |(_, field)| field);
        let table = |yaml: &Dict| yaml.get(S::KEY).and_then(Value::as_dict).cloned();
        let before = table(&running.layers.yaml).unwrap_or_default();
        let mut now = table(&self.layers.yaml).unwrap_or_default();
        for key in S::BOOT_KEYS {
            match before.get(field(key)) {
                Some(value) => now.insert(field(key).to_owned(), value.clone()),
                None => now.remove(field(key)),
            };
        }
        self.layers.yaml.insert(S::KEY.to_owned(), Value::from(now));
    }

    /// Whether skipped rows of section `key` are not logged yet; marks them.
    fn first_warning(&self, key: &'static str) -> bool {
        self.warned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key)
    }

    /// The database connection this configuration names, resolved as at
    /// boot ([`DatabaseConfig::resolve`]). The URL can carry credentials:
    /// show it only through [`mydia_db::location`] or
    /// [`mydia_db::redact_url`].
    pub fn db_config(&self) -> Result<DbConfig, ConfigError> {
        self.layers
            .section::<DatabaseConfig>()?
            .resolve(&self.layers.env)
    }

    /// The instance time zone from the `TZ` variable
    /// (`TimeDisplay.instance_time_zone/0`), or `Etc/UTC`. A non-blank `TZ`
    /// that is not a zone name logs a warning. Elixir reads it once; read it
    /// at boot and keep it.
    pub fn instance_time_zone(&self) -> String {
        let tz = self.layers.env.get("TZ").map(String::as_str);
        let zone = mydia_core::time_zone::instance(tz);
        if let Some(value) = tz
            && !value.trim().is_empty()
            && mydia_core::time_zone::parse(value).is_none()
        {
            tracing::warn!("TZ={value:?} is not an IANA time zone name; showing times in UTC");
        }
        zone
    }

    /// The server data root for this configuration's environment
    /// ([`data_root`]): `DATA_DIR`, else the per-OS default.
    pub fn data_root(&self) -> PathBuf {
        data_root(&self.layers.env)
    }

    /// The environment map this configuration was loaded with (a snapshot).
    pub fn env_snapshot(&self) -> HashMap<String, String> {
        self.layers.env.clone()
    }

    /// A single environment variable from the snapshot this configuration was
    /// loaded with, if set (empty values included).
    pub fn env_value(&self, name: &str) -> Option<&str> {
        self.layers.env.get(name).map(String::as_str)
    }

    /// The name the user set `name` under: its deprecated `MYDIA_` name when
    /// that one supplies the value, else `name`.
    pub fn env_name_in_use(&self, name: &'static str) -> &'static str {
        env_names::name_in_use(&self.layers.env, name)
    }

    /// Stored `config_settings` rows whose key starts with `prefix`, sorted by
    /// key. For settings a slice cannot name by owner const (such as
    /// `built_in_torrent.*` read by the VPN manager).
    pub fn stored_rows_with_prefix(&self, prefix: &str) -> BTreeMap<String, String> {
        if prefix.is_empty() {
            return BTreeMap::new();
        }
        self.layers
            .overlay
            .iter()
            .filter(|(key, _)| key.starts_with(prefix))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }

    /// The environment variables whose name starts with `prefix` (a
    /// non-empty, specific prefix such as `"LIBRARY_PATH_"`), sorted by name,
    /// for settings that are not a single key, such as Elixir's indexed
    /// `LIBRARY_PATH_<N>_*` variables. Registered keys resolve through
    /// [`resolve_def`](Self::resolve_def) instead.
    pub fn env_with_prefix(&self, prefix: &str) -> BTreeMap<String, String> {
        if prefix.is_empty() {
            return BTreeMap::new();
        }
        self.layers
            .env
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// A top-level key of the YAML file as JSON (keys lowercased, as Elixir
    /// reads them), for list-valued settings such as `library_paths` that no
    /// [`Section`] models. `None` when the file does not set it. Not for
    /// secrets: the value is returned as written, never masked, so callers
    /// must not log or serve keys that can hold credentials.
    pub fn yaml_raw(&self, key: &str) -> Option<serde_json::Value> {
        self.layers
            .yaml
            .get(key)
            .and_then(|v| serde_json::to_value(v).ok())
    }

    /// This configuration as it would be after storing `value` for `key` (or
    /// removing its stored row when `None`), without writing anything.
    #[must_use]
    pub fn with_overlay_change(&self, key: &str, value: Option<&str>) -> Config {
        let mut layers = self.layers.clone();
        match value {
            Some(value) => {
                layers.overlay.insert(key.to_owned(), value.to_owned());
            }
            None => {
                layers.overlay.remove(key);
            }
        }
        Config {
            layers,
            warned: Arc::clone(&self.warned),
        }
    }

    /// Validates the cross-key `auth` rules (at least one sign-in method,
    /// OIDC credentials when enabled, valid default role).
    pub fn validate_auth(&self) -> Result<(), ConfigError> {
        self.layers.validate_auth()
    }

    /// Validates the `auth` rules as they would be after setting `key` to
    /// `value` (or removing its stored row when `None`), without writing.
    pub fn validate_auth_with_overlay_change(
        &self,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), ConfigError> {
        let mut layers = self.layers.clone();
        if key.starts_with("auth.") {
            match value {
                Some(value) => {
                    layers.overlay.insert(key.to_owned(), value.to_owned());
                }
                None => {
                    layers.overlay.remove(key);
                }
            }
        }
        layers.validate_auth()
    }
}

fn log_skipped(skipped: &[String]) {
    for message in skipped {
        tracing::warn!("Ignoring unusable config_settings row: {message}");
    }
}

impl Layers {
    /// Resolves one section, logging any skipped overlay rows.
    fn section<S: Section>(&self) -> Result<S, ConfigError> {
        let (section, skipped) = self.section_and_skipped::<S>();
        log_skipped(&skipped);
        section
    }

    /// Resolves one section, and the messages of the overlay rows skipped.
    fn section_and_skipped<S: Section>(&self) -> (Result<S, ConfigError>, Vec<String>) {
        let section = |message: String| ConfigError::Section {
            section: S::KEY.to_owned(),
            message,
        };
        let template = match Value::serialize(S::type_template()) {
            Ok(template) => template,
            Err(e) => return (Err(section(e.to_string())), Vec::new()),
        };
        let base = Figment::new()
            .merge(Serialized::default(S::KEY, S::default()))
            .merge(Fixed::new(
                format!("YAML file {}", self.file.display()),
                self.yaml.clone(),
            ));
        let env = match self.env_dict::<S>(&template) {
            Ok(env) => env,
            Err(e) => return (Err(e), Vec::new()),
        };

        let mut fig = base.clone();
        let mut skipped = Vec::new();
        if S::KEY != "database" {
            let (overlay, rows) = self.overlay_dict::<S>(&template, &base, &env);
            skipped = rows;
            let overlay = match overlay {
                Ok(overlay) => overlay,
                Err(err) => return (Err(err), skipped),
            };
            fig = fig.merge(Fixed::new("config_settings overlay", overlay));
        }
        let result = fig
            .merge(Fixed::new("environment", env))
            .focus(S::KEY)
            .extract::<S>()
            .map_err(|e| section(describe(S::KEY, &e)))
            .and_then(|value| S::validate(&value).map(|()| value).map_err(section));
        (result, skipped)
    }

    /// The section's environment variables; an invalid value fails.
    fn env_dict<S: Section>(&self, template: &Value) -> Result<Dict, ConfigError> {
        let prefix = format!("{}.", S::KEY);
        let mut dict = Dict::new();
        let mut seen = Vec::new();
        for (var, key) in S::ENV {
            let Some(raw) = self.env.get(*var).filter(|v| !v.is_empty()) else {
                continue;
            };
            if seen.contains(key) {
                continue;
            }
            seen.push(key);
            let rest = key.strip_prefix(&prefix).unwrap_or(key);
            let value =
                coerce(template, rest, raw).map_err(|expected| ConfigError::InvalidValue {
                    key: (*key).to_owned(),
                    origin: format!("environment variable {var}"),
                    expected,
                })?;
            S::validate_field(rest, raw).map_err(|expected| ConfigError::InvalidValue {
                key: (*key).to_owned(),
                origin: format!("environment variable {var}"),
                expected,
            })?;
            insert_dotted(&mut dict, key, value);
        }
        Ok(dict)
    }

    /// The section's usable `config_settings` rows, and one message per row
    /// skipped. Like Elixir's `RuntimeConfig.build_config_map/1`, a row that
    /// does not cast, or does not fit its field, is skipped instead of
    /// failing the section. Messages name the key and the expected type,
    /// never the stored value (it may be a secret). A value that fails the
    /// section's own field checks (an inclusion set, as some of Elixir's
    /// schema validators reach the merge) is an error, not a skip. When the
    /// other layers already fail (a bad env value, say), no row is tried or
    /// reported: the section fails on its own.
    fn overlay_dict<S: Section>(
        &self,
        template: &Value,
        base: &Figment,
        env: &Dict,
    ) -> (Result<Dict, ConfigError>, Vec<String>) {
        let prefix = format!("{}.", S::KEY);
        let with = |overlay: &Dict| {
            base.clone()
                .merge(Fixed::new("config_settings overlay", overlay.clone()))
                .merge(Fixed::new("environment", env.clone()))
                .focus(S::KEY)
                .extract::<S>()
                .is_ok()
        };
        let mut dict = Dict::new();
        let mut skipped = Vec::new();
        if !with(&dict) {
            return (Ok(dict), skipped);
        }
        for (key, raw) in &self.overlay {
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            if S::BOOT_KEYS.contains(&key.as_str()) {
                skipped.push(format!("`{key}`: fixed at startup, never read from here"));
                continue;
            }
            let value = match coerce(template, rest, raw) {
                Ok(value) => value,
                Err(expected) => {
                    skipped.push(format!("`{key}`: expected {expected}"));
                    continue;
                }
            };
            if let Err(expected) = S::validate_field(rest, raw) {
                return (
                    Err(ConfigError::Section {
                        section: S::KEY.to_owned(),
                        message: format!("`{key}`: expected {expected}"),
                    }),
                    skipped,
                );
            }
            let mut candidate = dict.clone();
            insert_dotted(&mut candidate, key, value);
            if with(&candidate) {
                dict = candidate;
            } else {
                skipped.push(format!(
                    "`{key}`: expected {}",
                    expected_kind(template, rest)
                ));
            }
        }
        (Ok(dict), skipped)
    }
}

/// The template field's type name at `path`, for messages.
fn expected_kind(template: &Value, path: &str) -> &'static str {
    let mut cur = template;
    for part in path.split('.') {
        match cur {
            Value::Dict(_, d) => match d.get(part) {
                Some(v) => cur = v,
                None => return "a supported value",
            },
            _ => return "a supported value",
        }
    }
    match cur {
        Value::Num(_, Num::F32(_) | Num::F64(_)) => "a number",
        Value::Num(..) => "an integer in the field's range",
        Value::Bool(..) => "a boolean (true/false)",
        Value::String(..) => "a string",
        _ => "a supported value",
    }
}

/// A provider serving a fixed dictionary under a readable source name.
struct Fixed {
    name: String,
    dict: Dict,
}

impl Fixed {
    fn new(name: impl Into<String>, dict: Dict) -> Self {
        Self {
            name: name.into(),
            dict,
        }
    }
}

impl Provider for Fixed {
    fn metadata(&self) -> Metadata {
        Metadata::named(self.name.clone())
    }

    fn data(&self) -> Result<figment::value::Map<Profile, Dict>, figment::Error> {
        Ok(Profile::Default.collect(self.dict.clone()))
    }
}

fn read_yaml(path: &Path) -> Result<Dict, ConfigError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Dict::new()),
        Err(e) => {
            return Err(ConfigError::File {
                path: path.to_owned(),
                message: e.to_string(),
            });
        }
    };
    if text.trim().is_empty() {
        return Ok(Dict::new());
    }
    let yaml_err = |message: String| ConfigError::Yaml {
        path: path.to_owned(),
        message,
    };
    let mut map = Yaml::string(&text)
        .data()
        .map_err(|e| yaml_err(e.to_string()))?;
    let dict = map.remove(&Profile::Default).unwrap_or_default();
    Ok(lowercase_keys(dict))
}

/// Elixir downcases every YAML key before using it.
fn lowercase_keys(dict: Dict) -> Dict {
    dict.into_iter()
        .map(|(k, v)| {
            let v = match v {
                Value::Dict(tag, d) => Value::Dict(tag, lowercase_keys(d)),
                other => other,
            };
            (k.to_lowercase(), v)
        })
        .collect()
}

/// Inserts `value` at a dotted path, creating intermediate tables.
fn insert_dotted(dict: &mut Dict, key: &str, value: Value) {
    let mut parts = key.split('.').peekable();
    let mut cur = dict;
    while let Some(part) = parts.next() {
        if parts.peek().is_none() {
            cur.insert(part.to_owned(), value);
            return;
        }
        let entry = cur
            .entry(part.to_owned())
            .or_insert_with(|| Value::from(Dict::new()));
        match entry {
            Value::Dict(_, d) => cur = d,
            _ => return,
        }
    }
}

/// Turns a raw string into the type the field's default has: numbers and
/// booleans are parsed, everything else (including options, whose default is
/// empty) stays a string. Returns the expected type's name on failure.
fn coerce(template: &Value, path: &str, raw: &str) -> Result<Value, String> {
    let mut cur = template;
    for part in path.split('.') {
        match cur {
            Value::Dict(_, d) => match d.get(part) {
                Some(v) => cur = v,
                None => return Ok(Value::from(raw.to_owned())),
            },
            _ => return Ok(Value::from(raw.to_owned())),
        }
    }
    let raw = raw.trim();
    match cur {
        Value::Num(_, Num::F32(_) | Num::F64(_)) => raw
            .parse::<f64>()
            .map(Value::from)
            .map_err(|_| "a number".to_owned()),
        Value::Num(..) => raw
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| raw.parse::<u64>().map(Value::from))
            .map_err(|_| "an integer".to_owned()),
        Value::Bool(..) => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(Value::from(true)),
            "false" | "0" | "no" | "off" => Ok(Value::from(false)),
            _ => Err("a boolean (true/false)".to_owned()),
        },
        _ => Ok(Value::from(raw.to_owned())),
    }
}

/// Renders a figment error as `<problem> for key "section.field" in <source>`.
fn describe(section: &str, err: &figment::Error) -> String {
    let mut path = vec![section.to_owned()];
    path.extend(err.path.iter().filter(|p| *p != "default").cloned());
    let mut out = format!("{} for key \"{}\"", err.kind, path.join("."));
    if let Some(meta) = &err.metadata {
        out.push_str(" in ");
        out.push_str(&meta.name);
    }
    out
}

#[cfg(test)]
mod overlay_tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    fn layers(overlay: &[(&str, &str)], env: &[(&str, &str)]) -> Layers {
        Layers {
            file: PathBuf::from("/nonexistent.yml"),
            yaml: Dict::new(),
            overlay: overlay
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    /// A section with an integer a stored row may set.
    #[derive(Default, serde::Serialize, serde::Deserialize)]
    struct Sample {
        count: u16,
    }

    impl Section for Sample {
        const KEY: &'static str = "sample";
        const ENV: &'static [(&'static str, &'static str)] = &[];
    }

    fn skipped<S: Section>(l: &Layers) -> (Dict, Vec<String>) {
        let template = Value::serialize(S::type_template()).unwrap();
        let base = Figment::new().merge(Serialized::default(S::KEY, S::default()));
        let env = l.env_dict::<S>(&template).unwrap_or_default();
        let (overlay, messages) = l.overlay_dict::<S>(&template, &base, &env);
        (overlay.unwrap_or_default(), messages)
    }

    #[test]
    fn unusable_row_messages_never_contain_the_value() {
        let l = layers(
            &[
                ("sample.count", "SECRET-not-a-number"),
                ("sample.other", "ok"),
            ],
            &[],
        );
        let (dict, messages) = skipped::<Sample>(&l);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(messages[0].contains("sample.count"), "{messages:?}");
        assert!(!messages[0].contains("SECRET"), "{messages:?}");
        assert!(dict.contains_key("sample"));

        // Casts as an integer but does not fit a u16: the figment error would
        // quote the value; the message must not.
        let l = layers(&[("sample.count", "987654")], &[]);
        let (_, messages) = skipped::<Sample>(&l);
        assert_eq!(messages.len(), 1, "{messages:?}");
        assert!(!messages[0].contains("987654"), "{messages:?}");
        assert!(messages[0].contains("integer"), "{messages:?}");
    }

    #[test]
    fn no_row_warnings_when_the_other_layers_already_fail() {
        // PORT casts to an integer but is out of range, so the base fails.
        let l = layers(&[("server.url_host", "ok.example")], &[("PORT", "70000")]);
        let (dict, messages) = skipped::<ServerConfig>(&l);
        assert!(messages.is_empty(), "{messages:?}");
        assert!(dict.is_empty());
        assert!(l.section::<ServerConfig>().is_err());
    }

    #[test]
    fn data_root_reads_the_loaded_environment() {
        let config = Config {
            layers: layers(&[], &[("DATA_DIR", "/srv/mydia")]),
            warned: Arc::default(),
        };
        assert_eq!(config.data_root(), PathBuf::from("/srv/mydia"));
        let empty = Config {
            layers: layers(&[], &[]),
            warned: Arc::default(),
        };
        assert_eq!(empty.data_root(), data_root(&HashMap::new()));
    }

    #[test]
    fn skipped_rows_are_logged_once_per_loaded_config() {
        let config = Config {
            layers: layers(&[("server.port", "not-a-port")], &[]),
            warned: Arc::default(),
        };
        let (_, messages) = config.layers.section_and_skipped::<ServerConfig>();
        assert_eq!(messages.len(), 1, "{messages:?}");
        for _ in 0..3 {
            assert_eq!(config.section::<ServerConfig>().unwrap().port, 4000);
        }
        // The first call logged and marked the section; no later call logs.
        assert!(!config.first_warning(ServerConfig::KEY));
        assert!(config.warned.lock().unwrap().contains("server"));
        // A reload builds a new config, which logs again.
        let reloaded = Config {
            layers: config.layers,
            warned: Arc::default(),
        };
        assert!(reloaded.first_warning(ServerConfig::KEY));
    }
}

#[cfg(test)]
mod tests {
    use super::select_config_file;

    #[test]
    fn a_missing_named_config_file_gives_way_to_an_existing_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("named.yml");
        let fallback = dir.path().join("fallback.yml");
        // Neither exists: the named one, so the boot log says where to put it.
        assert_eq!(select_config_file(Some(&named), &fallback), named);
        assert_eq!(select_config_file(None, &fallback), fallback);
        std::fs::write(&fallback, "").unwrap();
        assert_eq!(select_config_file(Some(&named), &fallback), fallback);
        std::fs::write(&named, "").unwrap();
        assert_eq!(select_config_file(Some(&named), &fallback), named);
    }

    /// A path below a regular file cannot be checked (`ENOTDIR`), as one in a
    /// directory without search permission cannot.
    #[cfg(unix)]
    #[test]
    fn a_config_file_that_cannot_be_checked_is_still_selected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.yml");
        std::fs::write(&file, "").unwrap();
        let unreadable = file.join("config.yml");
        assert!(unreadable.try_exists().is_err());
        assert_eq!(select_config_file(Some(&unreadable), &file), unreadable);
        let missing = dir.path().join("missing.yml");
        assert_eq!(select_config_file(Some(&missing), &unreadable), unreadable);
    }
}
