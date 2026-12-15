//! Setting definitions for the kernel sections (`server`, `database`),
//! registered by the server alongside every feature's (ruling R1). Labels
//! are the Elixir msgids (`AdminSettingsLive.Labels.label/1`); defaults are
//! `Mydia.Config.Schema`'s.

use mydia_config::{SettingDef, SettingKind};

/// The kernel's settings, in the Elixir admin page's order.
pub fn kernel_settings() -> Vec<SettingDef> {
    vec![
        SettingDef::new("server.port", "server", "Port", SettingKind::Int)
            .env(&["PORT"])
            .default("4000"),
        SettingDef::new("server.host", "server", "Host", SettingKind::String)
            .env(&["HOST"])
            .default("0.0.0.0"),
        SettingDef::new(
            "server.url_scheme",
            "server",
            "URL Scheme",
            SettingKind::String,
        )
        .env(&["URL_SCHEME"])
        .default("http"),
        // URL_HOST wins over PHX_HOST, as in `ServerConfig::ENV`.
        SettingDef::new("server.url_host", "server", "URL Host", SettingKind::String)
            .env(&["URL_HOST", "PHX_HOST"])
            .default("localhost"),
        // The database section is read before the database exists, so these
        // are shown but never stored (Elixir `Schema.Paths` excludes them).
        SettingDef::new(
            "database.path",
            "general",
            "Database Path",
            SettingKind::String,
        )
        .env(&["DATABASE_PATH"])
        .default("mydia_dev.db")
        .read_only(),
        SettingDef::new(
            "database.pool_size",
            "general",
            "Pool Size",
            SettingKind::Int,
        )
        .env(&["POOL_SIZE"])
        .default("5")
        .read_only(),
    ]
}
