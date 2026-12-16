//! Environment-driven settings for `import_lists`.
//!
//! Neither `ENABLE_IMPORT_LISTS` nor `IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS`
//! is stored in `config_settings` in Elixir (`config/runtime.exs`), so they are
//! read directly from the layered [`Config`] environment map like
//! `METADATA_RELAY_URL` and `ENABLE_PLAYER`.

use mydia_config::Config;

/// Whether Import Lists is enabled (`ENABLE_IMPORT_LISTS`, default `true`).
pub fn import_lists_enabled(config: &Config) -> bool {
    let env = config.env_with_prefix("ENABLE_IMPORT_LISTS");
    match env.get("ENABLE_IMPORT_LISTS").map(|v| v.trim()) {
        Some("false" | "0") => false,
        None | Some("true" | "1" | "") => true,
        Some(other) => {
            tracing::warn!(
                value = other,
                "Unrecognized ENABLE_IMPORT_LISTS value; defaulting to true"
            );
            true
        }
    }
}

/// Whether `custom_url` lists may resolve to loopback/private/link-local IPs
/// (`IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS`, default `false`).
pub fn allow_private_destinations(config: &Config) -> bool {
    let env = config.env_with_prefix("IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS");
    env.get("IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS")
        .is_some_and(|v| v.trim() == "true")
}

/// Metadata relay base URL (`METADATA_RELAY_URL`, via `mydia-metadata`).
pub fn relay_url(config: &Config) -> String {
    mydia_metadata::settings::relay_url(config)
}
