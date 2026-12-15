//! Layered configuration: defaults < YAML file < `config_settings` overlay < environment.
//!
//! Keys, defaults and environment variables follow the Elixir server so existing
//! `config.yml` files and deployments keep working. The `database` section is
//! never read from the overlay.

mod database;
mod handle;
mod overlay;
mod registry;
mod sections;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use figment::providers::{Format, Serialized, Yaml};
use figment::value::{Dict, Num, Value};
use figment::{Figment, Metadata, Profile, Provider};
use mydia_db::{Db, DbConfig};

pub use database::{DatabaseConfig, POSTGRES_POOL_SIZE, SQLITE_POOL_SIZE};
pub use handle::ConfigHandle;
pub use registry::{Resolved, SettingDef, SettingKind, SettingsRegistry, Source, parse_value};
pub use sections::{Section, ServerConfig};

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
    pub env: HashMap<String, String>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            config_file: PathBuf::from("config/config.yml"),
            env: std::env::vars().collect(),
        }
    }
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

/// Defaults < YAML < `config_settings` overlay < env.
pub async fn load(opts: &LoadOptions, db: &Db) -> Result<Config, ConfigError> {
    Ok(Config {
        layers: Layers {
            file: opts.config_file.clone(),
            yaml: read_yaml(&opts.config_file)?,
            overlay: overlay::read(db).await?,
            env: opts.env.clone(),
        },
    })
}

impl Config {
    /// Resolves one section across all layers.
    pub fn section<S: Section>(&self) -> Result<S, ConfigError> {
        self.layers.section()
    }
}

impl Layers {
    fn section<S: Section>(&self) -> Result<S, ConfigError> {
        let section = |message: String| ConfigError::Section {
            section: S::KEY.to_owned(),
            message,
        };
        let template = Value::serialize(S::type_template()).map_err(|e| section(e.to_string()))?;
        let mut fig = Figment::new()
            .merge(Serialized::default(S::KEY, S::default()))
            .merge(Fixed::new(
                format!("YAML file {}", self.file.display()),
                self.yaml.clone(),
            ));

        let prefix = format!("{}.", S::KEY);
        if S::KEY != "database" {
            // Like Elixir's `RuntimeConfig.build_config_map/1`, a row that
            // does not cast (or does not fit the field) is skipped with a
            // warning instead of failing the section: one bad row must not
            // block boot or every other stored setting.
            let mut dict = Dict::new();
            for (key, raw) in &self.overlay {
                let Some(rest) = key.strip_prefix(&prefix) else {
                    continue;
                };
                let value = match coerce(&template, rest, raw) {
                    Ok(value) => value,
                    Err(expected) => {
                        tracing::warn!(
                            %key,
                            "Ignoring unusable config_settings row: expected {expected}"
                        );
                        continue;
                    }
                };
                let mut candidate = dict.clone();
                insert_dotted(&mut candidate, key, value);
                let fits = fig
                    .clone()
                    .merge(Fixed::new("config_settings overlay", candidate.clone()))
                    .focus(S::KEY)
                    .extract::<S>();
                match fits {
                    Ok(_) => dict = candidate,
                    Err(e) => tracing::warn!(
                        %key,
                        "Ignoring unusable config_settings row: {}",
                        describe(S::KEY, &e)
                    ),
                }
            }
            fig = fig.merge(Fixed::new("config_settings overlay", dict));
        }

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
                coerce(&template, rest, raw).map_err(|expected| ConfigError::InvalidValue {
                    key: (*key).to_owned(),
                    origin: format!("environment variable {var}"),
                    expected,
                })?;
            insert_dotted(&mut dict, key, value);
        }
        fig = fig.merge(Fixed::new("environment", dict));

        fig.focus(S::KEY)
            .extract::<S>()
            .map_err(|e| section(describe(S::KEY, &e)))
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
