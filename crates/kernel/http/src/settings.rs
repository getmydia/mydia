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
            .default("4000")
            .read_only(),
        // The address the listener binds (`mydia_config::listen_ip`), which
        // only the environment sets.
        SettingDef::new("server.host", "server", "Host", SettingKind::String)
            .env(&["LISTEN_ADDRESS", "PHX_IP"])
            .default("0.0.0.0")
            .read_only()
            .env_only(),
        SettingDef::new(
            "server.url_scheme",
            "server",
            "URL Scheme",
            SettingKind::Select(mydia_config::URL_SCHEMES),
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
        SettingDef::new(
            "logging.format",
            "logging",
            "logging.format",
            SettingKind::String,
        )
        .default("[$level] $message\n"),
        SettingDef::new(
            "logging.level",
            "logging",
            "logging.level",
            SettingKind::Select(&["debug", "info", "warning", "error"]),
        )
        .env(&["LOG_LEVEL"])
        .default("info"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_scheme_is_an_http_https_select() {
        let defs = kernel_settings();
        let scheme = defs.iter().find(|d| d.key == "server.url_scheme").unwrap();
        assert_eq!(scheme.category, "server");
        assert_eq!(scheme.kind, SettingKind::Select(&["http", "https"]));
        assert_eq!(scheme.env, &["URL_SCHEME"]);
        assert_eq!(scheme.default, Some("http"));
        assert_eq!(scheme.default_value(), Some(serde_json::json!("http")));
        assert!(scheme.accepts(&serde_json::json!("http")));
        assert!(scheme.accepts(&serde_json::json!("https")));
        assert!(!scheme.accepts(&serde_json::json!("ftp")));
        assert!(!scheme.accepts(&serde_json::json!("HTTPS")));
        assert!(!scheme.accepts(&serde_json::json!(" https")));
        assert!(!scheme.accepts(&serde_json::json!("https:")));
    }

    #[test]
    fn logging_settings_match_elixir_schema_and_env() {
        let defs = kernel_settings();
        let format = defs.iter().find(|d| d.key == "logging.format").unwrap();
        assert_eq!(format.category, "logging");
        assert_eq!(format.default, Some("[$level] $message\n"));
        assert!(format.env.is_empty());
        assert!(!format.direct_lookup);

        let level = defs.iter().find(|d| d.key == "logging.level").unwrap();
        assert_eq!(level.category, "logging");
        assert_eq!(
            level.kind,
            SettingKind::Select(&["debug", "info", "warning", "error"])
        );
        assert_eq!(level.env, &["LOG_LEVEL"]);
        assert_eq!(level.default, Some("info"));
        assert!(!level.direct_lookup);
    }
}
