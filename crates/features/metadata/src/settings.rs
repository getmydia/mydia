//! Settings the `metadata` slice owns (`Mydia.Config.Schema.Metadata`, read
//! from the environment by `Mydia.Config.Env.MetadataEnv`). The label is the
//! Elixir msgid of the settings page's language row.
//!
//! The relay URL is not a setting in Elixir either: `METADATA_RELAY_URL`
//! is read from the environment alone ([`relay_url`]).

use mydia_config::{Config, SettingDef, SettingKind};
use serde_json::Value;

/// `Mydia.Metadata`'s fallback language and the schema default.
pub const DEFAULT_LANGUAGE: &str = "en-US";

/// The self-hosted relay used when `METADATA_RELAY_URL` is unset.
pub const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";

/// Locale sent to TMDB/TVDB through the metadata relay (ISO 639-1 like
/// `de` or BCP 47 like `de-DE`).
pub const LANGUAGE: SettingDef = SettingDef::new(
    "metadata.language",
    "metadata",
    "Metadata language",
    SettingKind::String,
)
.env(&["METADATA_LANGUAGE"])
.default(DEFAULT_LANGUAGE);

/// Every setting this slice registers.
pub fn defs() -> Vec<SettingDef> {
    vec![LANGUAGE]
}

/// `Metadata.metadata_language/0`: the configured language, else `en-US`.
/// A value outside the schema's 2..16 characters (which Elixir's changeset
/// refuses to store) counts as unset.
pub fn language(config: &Config) -> String {
    match config.typed(&LANGUAGE) {
        Some(Value::String(lang))
            if (2..=16).contains(&lang.trim().chars().count()) =>
        {
            lang.trim().to_owned()
        }
        _ => DEFAULT_LANGUAGE.to_owned(),
    }
}

/// `Metadata.metadata_relay_url/0`: `METADATA_RELAY_URL`, else
/// [`DEFAULT_RELAY_URL`], without a trailing slash.
pub fn relay_url(config: &Config) -> String {
    config
        .env_with_prefix("METADATA_RELAY_URL")
        .get("METADATA_RELAY_URL")
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_URL.to_owned())
        .trim_end_matches('/')
        .to_owned()
}
