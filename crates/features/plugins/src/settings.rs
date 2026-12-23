//! Settings the `plugins` slice owns (`Mydia.Config.Schema.Plugins`).
//!
//! `plugin_instances.*`, `plugin_settings.*` and `plugin_sources.*` are
//! list-valued declarations (`PLUGIN_<SLUG>_<N>_*`, `PLUGIN_<N>_SLUG` +
//! `PLUGIN_<N>_SETTINGS`, `PLUGINS_SOURCE_<N>_*`, and the matching YAML
//! sections); they are parsed by [`crate::runtime_config`], as the indexed
//! `library_paths` lists are in the settings slice.

use mydia_config::{SettingDef, SettingKind};

pub const FUEL_ENABLED: SettingDef = SettingDef::new(
    "plugins.fuel_enabled",
    "plugins",
    "Enable fuel metering",
    SettingKind::Bool,
)
.default("false");

pub const FUEL_LIMIT: SettingDef = SettingDef::new(
    "plugins.fuel_limit",
    "plugins",
    "Fuel limit",
    SettingKind::Int,
)
.default("10000000000");

pub const MEMORY_LIMIT_BYTES: SettingDef = SettingDef::new(
    "plugins.memory_limit_bytes",
    "plugins",
    "Memory limit (bytes)",
    SettingKind::Int,
)
.default("67108864");

pub const INVOCATION_TIMEOUT_MS: SettingDef = SettingDef::new(
    "plugins.invocation_timeout_ms",
    "plugins",
    "Invocation timeout (ms)",
    SettingKind::Int,
)
.default("5000");

pub const SCHEDULE_TIMEOUT_MS: SettingDef = SettingDef::new(
    "plugins.schedule_timeout_ms",
    "plugins",
    "Schedule timeout (ms)",
    SettingKind::Int,
)
.default("60000");

pub const SETUP_TIMEOUT_MS: SettingDef = SettingDef::new(
    "plugins.setup_timeout_ms",
    "plugins",
    "Setup timeout (ms)",
    SettingKind::Int,
)
.default("30000");

pub const POOL_SIZE: SettingDef = SettingDef::new(
    "plugins.pool_size",
    "plugins",
    "Plugin pool size",
    SettingKind::Int,
)
.default("4");

pub const STORE_MAX_KEYS: SettingDef = SettingDef::new(
    "plugins.store_max_keys",
    "plugins",
    "Plugin store key limit",
    SettingKind::Int,
)
.default("1000000");

pub const STORE_MAX_BYTES: SettingDef = SettingDef::new(
    "plugins.store_max_bytes",
    "plugins",
    "Plugin store byte limit",
    SettingKind::Int,
)
.default("268435456");

pub const PAGE_TIMEOUT_MS: SettingDef = SettingDef::new(
    "plugins.page_timeout_ms",
    "plugins",
    "Plugin page timeout (ms)",
    SettingKind::Int,
)
.default("120000");

pub const PAGE_HTTP_TIMEOUT_MS: SettingDef = SettingDef::new(
    "plugins.page_http_timeout_ms",
    "plugins",
    "Plugin page HTTP timeout (ms)",
    SettingKind::Int,
)
.default("90000");

pub const INDEX_URL: SettingDef = SettingDef::new(
    "plugins.index_url",
    "plugins",
    "Plugin index URL",
    SettingKind::String,
)
.default("https://plugins.mydia.dev/index.json");

pub const INDEX_PUBLIC_KEY: SettingDef = SettingDef::new(
    "plugins.index_public_key",
    "plugins",
    "Plugin index public key",
    SettingKind::String,
);

pub const OVERRIDE_DIR: SettingDef = SettingDef::new(
    "plugins.override_dir",
    "plugins",
    "Plugin override directory",
    SettingKind::String,
)
.env(&["PLUGINS_OVERRIDE_DIR"]);

/// The slice's setting definitions.
pub fn defs() -> Vec<SettingDef> {
    vec![
        FUEL_ENABLED,
        FUEL_LIMIT,
        MEMORY_LIMIT_BYTES,
        INVOCATION_TIMEOUT_MS,
        SCHEDULE_TIMEOUT_MS,
        SETUP_TIMEOUT_MS,
        POOL_SIZE,
        STORE_MAX_KEYS,
        STORE_MAX_BYTES,
        PAGE_TIMEOUT_MS,
        PAGE_HTTP_TIMEOUT_MS,
        INDEX_URL,
        INDEX_PUBLIC_KEY,
        OVERRIDE_DIR,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defs_cover_elixir_plugins_settings_with_defaults_and_category() {
        let defs = defs();
        let keys: Vec<&str> = defs.iter().map(|d| d.key).collect();
        assert_eq!(
            keys,
            vec![
                "plugins.fuel_enabled",
                "plugins.fuel_limit",
                "plugins.memory_limit_bytes",
                "plugins.invocation_timeout_ms",
                "plugins.schedule_timeout_ms",
                "plugins.setup_timeout_ms",
                "plugins.pool_size",
                "plugins.store_max_keys",
                "plugins.store_max_bytes",
                "plugins.page_timeout_ms",
                "plugins.page_http_timeout_ms",
                "plugins.index_url",
                "plugins.index_public_key",
                "plugins.override_dir",
            ]
        );
        assert!(defs.iter().all(|d| d.category == "plugins"));
        assert_eq!(FUEL_ENABLED.default, Some("false"));
        assert_eq!(FUEL_LIMIT.default, Some("10000000000"));
        assert_eq!(MEMORY_LIMIT_BYTES.default, Some("67108864"));
        assert_eq!(INVOCATION_TIMEOUT_MS.default, Some("5000"));
        assert_eq!(SCHEDULE_TIMEOUT_MS.default, Some("60000"));
        assert_eq!(SETUP_TIMEOUT_MS.default, Some("30000"));
        assert_eq!(POOL_SIZE.default, Some("4"));
        assert_eq!(STORE_MAX_KEYS.default, Some("1000000"));
        assert_eq!(STORE_MAX_BYTES.default, Some("268435456"));
        assert_eq!(PAGE_TIMEOUT_MS.default, Some("120000"));
        assert_eq!(PAGE_HTTP_TIMEOUT_MS.default, Some("90000"));
        assert_eq!(
            INDEX_URL.default,
            Some("https://plugins.mydia.dev/index.json")
        );
        assert_eq!(INDEX_PUBLIC_KEY.default, None);
        assert_eq!(OVERRIDE_DIR.default, None);
        assert_eq!(OVERRIDE_DIR.env, &["PLUGINS_OVERRIDE_DIR"]);
        assert_eq!(FUEL_ENABLED.kind, SettingKind::Bool);
        assert_eq!(FUEL_LIMIT.kind, SettingKind::Int);
        assert_eq!(INDEX_URL.kind, SettingKind::String);
    }
}
