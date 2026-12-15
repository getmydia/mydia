//! Config sections owned by the kernel.

use serde::{Deserialize, Serialize};

/// One top-level section of the configuration (`server`, `database`, ...).
pub trait Section: serde::de::DeserializeOwned + Serialize + Default {
    /// The YAML key, and the prefix of dotted overlay keys.
    const KEY: &'static str;
    /// `(ENV_VAR, "dotted.key")` pairs. When several variables map to the same
    /// key, the one listed first wins.
    const ENV: &'static [(&'static str, &'static str)];

    /// A value with every field populated, whose field types guide parsing
    /// raw strings from the environment and the overlay (`"12"` becomes a
    /// number where the template holds one). Defaults to [`Default`]; a
    /// section whose default leaves a numeric or boolean `Option` empty
    /// overrides it.
    fn type_template() -> Self {
        Self::default()
    }
}

/// HTTP server settings. Defaults and variables match Elixir's `Mydia.Config.Schema.Server`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub port: u16,
    pub host: String,
    pub url_scheme: String,
    pub url_host: String,
    pub secret_key_base: Option<String>,
    pub guardian_secret_key: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: 4000,
            host: "0.0.0.0".to_owned(),
            url_scheme: "http".to_owned(),
            url_host: "localhost".to_owned(),
            secret_key_base: None,
            guardian_secret_key: None,
        }
    }
}

impl Section for ServerConfig {
    const KEY: &'static str = "server";
    // `URL_HOST` is listed before `PHX_HOST`: Elixir's loader applies PHX_HOST
    // first and URL_HOST second, so URL_HOST wins (loader.ex `load_server_env`).
    const ENV: &'static [(&'static str, &'static str)] = &[
        ("PORT", "server.port"),
        ("HOST", "server.host"),
        ("URL_SCHEME", "server.url_scheme"),
        ("URL_HOST", "server.url_host"),
        ("PHX_HOST", "server.url_host"),
        ("SECRET_KEY_BASE", "server.secret_key_base"),
        ("GUARDIAN_SECRET_KEY", "server.guardian_secret_key"),
    ];
}
