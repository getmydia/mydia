//! The slices this binary serves.

use std::sync::Arc;

use mydia_http::Feature;

/// All 18 slices, in a stable order.
pub fn features() -> Vec<Arc<dyn Feature>> {
    vec![
        Arc::new(mydia_accounts::AccountsFeature),
        Arc::new(mydia_settings::SettingsFeature),
        Arc::new(mydia_library::LibraryFeature),
        Arc::new(mydia_system::SystemFeature),
        Arc::new(mydia_streaming::StreamingFeature),
        Arc::new(mydia_subtitles::SubtitlesFeature),
        Arc::new(mydia_remote_access::RemoteAccessFeature),
        Arc::new(mydia_library_api::LibraryApiFeature),
        Arc::new(mydia_metadata::MetadataFeature),
        Arc::new(mydia_collections::CollectionsFeature),
        Arc::new(mydia_quality::QualityFeature),
        Arc::new(mydia_indexers::IndexersFeature),
        Arc::new(mydia_downloads::DownloadsFeature),
        Arc::new(mydia_import_lists::ImportListsFeature),
        Arc::new(mydia_requests::RequestsFeature),
        Arc::new(mydia_vpn::VpnFeature),
        Arc::new(mydia_plugins::PluginsFeature),
        Arc::new(mydia_media_servers::MediaServersFeature),
    ]
}

#[cfg(test)]
mod tests {
    use mydia_config::SettingKind;

    use super::features;

    #[test]
    fn lists_all_eighteen_slices_once() {
        let mut names: Vec<_> = features().iter().map(|f| f.name()).collect();
        assert_eq!(names.len(), 18);
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 18);
    }

    /// The Phase 1 settings table: key, owning crate's variables, kind,
    /// Elixir default, stored category.
    /// Key, variables, kind, default, stored category.
    type Expected = (
        &'static str,
        &'static [&'static str],
        &'static str,
        Option<&'static str>,
        &'static str,
    );

    #[test]
    #[allow(
        clippy::too_many_lines,
        clippy::panic,
        reason = "test: one table of every setting"
    )]
    fn registers_every_phase_1_setting() {
        let registry = crate::settings_registry(&features()).unwrap();
        let expected: &[Expected] = &[
            ("server.port", &["PORT"], "int", Some("4000"), "server"),
            (
                "server.host",
                &["HOST"],
                "string",
                Some("0.0.0.0"),
                "server",
            ),
            (
                "server.url_scheme",
                &["URL_SCHEME"],
                "string",
                Some("http"),
                "server",
            ),
            (
                "server.url_host",
                &["URL_HOST", "PHX_HOST"],
                "string",
                Some("localhost"),
                "server",
            ),
            (
                "database.path",
                &["DATABASE_PATH"],
                "string",
                Some("mydia_dev.db"),
                "general",
            ),
            (
                "database.pool_size",
                &["POOL_SIZE"],
                "int",
                Some("5"),
                "general",
            ),
            (
                "oban.poll_interval",
                &["OBAN_POLL_INTERVAL"],
                "int",
                Some("1000"),
                "oban",
            ),
            (
                "oban.max_age_days",
                &["OBAN_MAX_AGE_DAYS"],
                "int",
                Some("7"),
                "oban",
            ),
            (
                "auth.local_enabled",
                &["LOCAL_AUTH_ENABLED"],
                "bool",
                Some("true"),
                "auth",
            ),
            (
                "auth.oidc_enabled",
                &["OIDC_ENABLED"],
                "bool",
                Some("false"),
                "auth",
            ),
            (
                "auth.oidc_link_by_email",
                &["OIDC_LINK_BY_EMAIL"],
                "bool",
                Some("false"),
                "auth",
            ),
            (
                "auth.oidc_default_role",
                &["OIDC_DEFAULT_ROLE"],
                "select",
                Some("guest"),
                "auth",
            ),
            (
                "media.movies_path",
                &["MOVIES_PATH"],
                "string",
                None,
                "media",
            ),
            ("media.tv_path", &["TV_PATH"], "string", None, "media"),
            (
                "media.movies_auto_organize",
                &["MOVIES_AUTO_ORGANIZE"],
                "bool",
                Some("false"),
                "media",
            ),
            (
                "media.tv_auto_organize",
                &["TV_AUTO_ORGANIZE"],
                "bool",
                Some("false"),
                "media",
            ),
            (
                "media.auto_search_on_add",
                &["AUTO_SEARCH_ON_ADD"],
                "bool",
                Some("true"),
                "media",
            ),
            (
                "media.default_season_monitoring",
                &["DEFAULT_SEASON_MONITORING"],
                "select",
                Some("all"),
                "media",
            ),
            (
                "media.monitor_by_default",
                &["MONITOR_BY_DEFAULT"],
                "bool",
                Some("true"),
                "media",
            ),
            (
                "media.trash_retention_days",
                &["TRASH_RETENTION_DAYS"],
                "int",
                Some("30"),
                "media",
            ),
            (
                "media.minimum_availability",
                &["MINIMUM_AVAILABILITY"],
                "select",
                Some("released"),
                "media",
            ),
            (
                "media.season_refresh_threshold_hours",
                &[],
                "int",
                Some("24"),
                "media",
            ),
            (
                "media.completed_show_refresh_threshold_hours",
                &[],
                "int",
                Some("168"),
                "media",
            ),
            (
                "library.auto_repair_enabled",
                &["DATABASE_AUTO_REPAIR"],
                "bool",
                Some("true"),
                "general",
            ),
            (
                "library.auto_repair_threshold",
                &["DATABASE_AUTO_REPAIR_THRESHOLD"],
                "int",
                Some("10"),
                "general",
            ),
            (
                "downloads.monitor_interval_minutes",
                &["DOWNLOAD_MONITOR_INTERVAL_MINUTES"],
                "int",
                Some("2"),
                "downloads",
            ),
            (
                "downloads.min_seeders",
                &["AUTO_SEARCH_MIN_SEEDERS"],
                "int",
                Some("0"),
                "downloads",
            ),
            (
                "streaming.max_transcode_height",
                &["MAX_TRANSCODE_HEIGHT"],
                "int",
                None,
                "streaming",
            ),
            (
                "streaming.audio_language",
                &["AUDIO_LANGUAGE"],
                "list",
                Some("original,en"),
                "streaming",
            ),
            (
                "streaming.prefer_default_audio_track",
                &["PREFER_DEFAULT_AUDIO_TRACK"],
                "bool",
                Some("false"),
                "streaming",
            ),
            (
                "streaming.subtitle_language",
                &["SUBTITLE_PLAYBACK_LANGUAGE"],
                "list",
                Some(""),
                "streaming",
            ),
            (
                "streaming.hwaccel",
                &["HWACCEL"],
                "select",
                Some("auto"),
                "streaming",
            ),
            (
                "streaming.hwaccel_device",
                &["HWACCEL_DEVICE"],
                "string",
                None,
                "streaming",
            ),
            (
                "crash_reporting.enabled",
                &["CRASH_REPORTING_ENABLED"],
                "bool",
                Some("false"),
                "crash_reporting",
            ),
            ("feedback.enabled", &[], "bool", Some("true"), "feedback"),
            (
                "update_check.enabled",
                &["UPDATE_CHECK_ENABLED"],
                "bool",
                Some("true"),
                "general",
            ),
            (
                "remote_access.enabled",
                &["ENABLE_REMOTE_ACCESS"],
                "bool",
                Some("true"),
                "remote_access",
            ),
            (
                "remote_access.relay_urls",
                &["IROH_RELAY_URL"],
                "list",
                Some(""),
                "remote_access",
            ),
            (
                "metadata.language",
                &["METADATA_LANGUAGE"],
                "string",
                Some("en-US"),
                "metadata",
            ),
            (
                "ui.default_locale",
                &["DEFAULT_UI_LANGUAGE"],
                "select",
                Some("en"),
                "ui",
            ),
            (
                "smart_space.enabled",
                &["SMART_SPACE_ENABLED"],
                "bool",
                Some("false"),
                "general",
            ),
            (
                "smart_space.unit",
                &["SMART_SPACE_UNIT"],
                "select",
                Some("season"),
                "general",
            ),
            (
                "smart_space.grace_days",
                &["SMART_SPACE_GRACE_DAYS"],
                "int",
                Some("7"),
                "general",
            ),
            (
                "smart_space.watched_by",
                &["SMART_SPACE_WATCHED_BY"],
                "select",
                Some("all_started"),
                "general",
            ),
            (
                "smart_space.selected_users",
                &["SMART_SPACE_SELECTED_USERS"],
                "list",
                Some(""),
                "general",
            ),
            (
                "media.default_quality_profile_id",
                &[],
                "string",
                None,
                "media",
            ),
            (
                "vpn.enabled",
                &["MYDIA_VPN_SERVICE_PROVIDER"],
                "bool",
                Some("false"),
                "vpn",
            ),
            (
                "vpn.provider",
                &["MYDIA_VPN_SERVICE_PROVIDER"],
                "string",
                None,
                "vpn",
            ),
            ("vpn.type", &["MYDIA_VPN_VPN_TYPE"], "string", None, "vpn"),
            (
                "vpn.openvpn_user",
                &["MYDIA_VPN_OPENVPN_USER"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.openvpn_password",
                &["MYDIA_VPN_OPENVPN_PASSWORD"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.wireguard_private_key",
                &["MYDIA_VPN_WIREGUARD_PRIVATE_KEY"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.wireguard_addresses",
                &["MYDIA_VPN_WIREGUARD_ADDRESSES"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.server_countries",
                &["MYDIA_VPN_SERVER_COUNTRIES"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.server_cities",
                &["MYDIA_VPN_SERVER_CITIES"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.server_regions",
                &["MYDIA_VPN_SERVER_REGIONS"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.server_hostnames",
                &["MYDIA_VPN_SERVER_HOSTNAMES"],
                "string",
                None,
                "vpn",
            ),
            (
                "vpn.port_forwarding",
                &["MYDIA_VPN_VPN_PORT_FORWARDING"],
                "bool",
                Some("false"),
                "vpn",
            ),
            (
                "vpn.proxy_port",
                &["MYDIA_VPN_PROXY_PORT"],
                "int",
                Some("47801"),
                "vpn",
            ),
            (
                "vpn.control_port",
                &["MYDIA_VPN_CONTROL_PORT"],
                "int",
                Some("47800"),
                "vpn",
            ),
        ];
        assert_eq!(registry.all().len(), expected.len());
        for (key, env, kind, default, category) in expected {
            let def = registry.get(key).unwrap_or_else(|| panic!("{key} missing"));
            let actual_kind = match def.kind {
                SettingKind::Bool => "bool",
                SettingKind::Int => "int",
                SettingKind::String => "string",
                SettingKind::List => "list",
                SettingKind::Select(_) => "select",
            };
            assert_eq!(
                (def.env, actual_kind, def.default, def.category),
                (*env, *kind, *default, *category),
                "{key}"
            );
            assert_eq!(def.editable, !key.starts_with("database."), "{key}");
            assert_eq!(def.db_over_env, *key == "crash_reporting.enabled", "{key}");
            if let Some(raw) = def.default {
                assert!(def.default_value().is_some(), "{key}: default {raw} parses");
            }
        }
        let options = |key| match registry.get(key).unwrap().kind {
            SettingKind::Select(o) => o.to_vec(),
            _ => vec![],
        };
        assert_eq!(
            options("media.minimum_availability"),
            ["announced", "in_cinemas", "released"]
        );
        assert_eq!(
            options("media.default_season_monitoring"),
            ["all", "first", "future", "none"]
        );
        assert_eq!(
            options("auth.oidc_default_role"),
            ["guest", "readonly", "user"]
        );
        assert_eq!(
            options("ui.default_locale"),
            ["en", "es", "pt_BR", "sr", "cnr"]
        );
        let placeholder = |key| registry.get(key).unwrap().placeholder;
        assert_eq!(placeholder("downloads.min_seeders"), Some("0"));
        assert_eq!(
            placeholder("streaming.max_transcode_height"),
            Some("no limit")
        );
    }
}
