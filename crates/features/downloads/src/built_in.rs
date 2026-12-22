//! The built-in torrent client's panel state on the clients page
//! (`MydiaWeb.AdminDownloadClientsLive.BuiltInEvents.refresh/2`,
//! `Mydia.Downloads.BuiltIn.Settings.off_reason/2`).
//!
//! `SIMPLIFIED(built_in)`: the managed rqbit engine is not ported, so the
//! client never runs here and the panel only ever answers "off" with the
//! reason Elixir would give. A client that Elixir would start (explicitly
//! enabled, or an automatic new install) is reported as `unavailable`.

use std::path::Path;

use mydia_config::{Config, Source};
use serde::Serialize;
use utoipa::ToSchema;

use crate::model::ClientConfig;
use crate::settings::{BUILT_IN_ENABLED, BUILT_IN_STATE_PATH, reserved_built_in_name};

/// Why the built-in client is off (`Settings.off_reason/2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OffReason {
    /// Turned off by `MYDIA_TORRENT_ENABLED`.
    Env,
    /// Turned off in the saved settings.
    Ui,
    /// The default rule with another download client configured.
    Automatic,
    /// The default rule with no other client but no `rqbit` on the `PATH`.
    RqbitMissing,
    /// Another configured client holds the reserved name.
    NameTaken,
    /// It should run, but this build cannot start the managed engine.
    Unavailable,
}

/// The panel's state.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BuiltInPanel {
    /// Whether the managed client runs. Always false in this port.
    pub running: bool,
    /// Why it is off; set whenever `running` is false.
    pub off_reason: Option<OffReason>,
    /// The panel offers no Enable button: this build cannot start the managed
    /// engine (Elixir locks Enable only when the environment sets `enabled`).
    pub enable_locked: bool,
}

/// Whether `name` is on the `PATH` as an executable file (`System.find_executable/1`).
fn on_path(name: &str, path: Option<&std::ffi::OsStr>) -> bool {
    path.is_some_and(|path| {
        std::env::split_paths(path).any(|dir| {
            let candidate = dir.join(name);
            candidate.is_file()
        })
    })
}

/// What the panel needs from the layered config.
#[derive(Debug, Clone)]
pub struct PanelInputs {
    /// `built_in_torrent.enabled` when some layer sets it.
    pub explicit: Option<bool>,
    /// The layer `enabled` came from.
    pub source: Source,
    /// The directory holding the "this install runs it" marker.
    pub state_dir: String,
}

impl PanelInputs {
    /// Reads the inputs from the current config.
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        let state_dir = config
            .typed(&BUILT_IN_STATE_PATH)
            .and_then(|v| v.as_str().map(str::to_owned))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/config/rqbit".to_owned());
        Self {
            explicit: config
                .typed(&BUILT_IN_ENABLED)
                .and_then(|value| value.as_bool()),
            source: config.resolve_def(&BUILT_IN_ENABLED).source,
            state_dir,
        }
    }
}

/// The panel state for the configured `clients` (`Config.from_runtime/4`'s
/// wanted rule, then `Settings.off_reason/2`). `path` is the `PATH` searched
/// for `rqbit`.
#[must_use]
pub fn panel(
    inputs: &PanelInputs,
    clients: &[ClientConfig],
    path: Option<&std::ffi::OsStr>,
) -> BuiltInPanel {
    let name_taken = clients.iter().any(|c| reserved_built_in_name(&c.name));
    let marker = Path::new(&inputs.state_dir).join("enabled");
    let new_install = clients.is_empty() && on_path("rqbit", path);
    let wanted = match inputs.explicit {
        Some(value) => value,
        None => marker.is_file() || new_install,
    };

    let off_reason = if wanted && name_taken {
        OffReason::NameTaken
    } else if inputs.explicit.is_none() && !wanted && clients.is_empty() {
        OffReason::RqbitMissing
    } else if wanted {
        OffReason::Unavailable
    } else {
        match inputs.source {
            Source::Env => OffReason::Env,
            Source::Database => OffReason::Ui,
            Source::Yaml | Source::Default => OffReason::Automatic,
        }
    };

    BuiltInPanel {
        running: false,
        off_reason: Some(off_reason),
        // Elixir enables the button only when a click can start the managed
        // engine; this port does not run rqbit, so enabling could never take
        // effect and the button must not look like it works.
        enable_locked: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ClientType;
    use serde_json::json;

    fn client(name: &str) -> ClientConfig {
        ClientConfig {
            id: "c1".to_owned(),
            name: name.to_owned(),
            client_type: ClientType::Qbittorrent,
            enabled: true,
            priority: 1,
            host: None,
            port: None,
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: None,
            password: None,
            api_key: None,
            category: None,
            categories: json!({}),
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: None,
            connection_settings: json!({}),
            remove_completed: false,
            external_torrents: "auto".to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: false,
        }
    }

    fn inputs(explicit: Option<bool>, source: Source) -> PanelInputs {
        PanelInputs {
            explicit,
            source,
            state_dir: "/nonexistent/mydia-built-in".to_owned(),
        }
    }

    #[test]
    fn another_client_keeps_the_default_off() {
        let panel = panel(&inputs(None, Source::Default), &[client("seedbox")], None);
        assert!(!panel.running);
        assert_eq!(panel.off_reason, Some(OffReason::Automatic));
        assert!(panel.enable_locked);
    }

    #[test]
    fn no_client_and_no_rqbit_reports_it_missing() {
        let panel = panel(&inputs(None, Source::Default), &[], None);
        assert_eq!(panel.off_reason, Some(OffReason::RqbitMissing));
    }

    #[test]
    fn environment_and_saved_choices_are_named() {
        let env = panel(
            &inputs(Some(false), Source::Env),
            &[client("seedbox")],
            None,
        );
        assert_eq!(env.off_reason, Some(OffReason::Env));
        assert!(env.enable_locked);
        let ui = panel(
            &inputs(Some(false), Source::Database),
            &[client("seedbox")],
            None,
        );
        assert_eq!(ui.off_reason, Some(OffReason::Ui));
        assert!(ui.enable_locked);
    }

    #[test]
    fn enabled_with_a_taken_name_is_name_taken_and_otherwise_unavailable() {
        let wanted = inputs(Some(true), Source::Database);
        let taken = panel(&wanted, &[client("Built-in")], None);
        assert_eq!(taken.off_reason, Some(OffReason::NameTaken));
        let free = panel(&wanted, &[client("seedbox")], None);
        assert_eq!(free.off_reason, Some(OffReason::Unavailable));
    }

    #[test]
    fn a_new_install_with_rqbit_on_the_path_would_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rqbit"), "").unwrap();
        let path = std::env::join_paths([dir.path()]).unwrap();
        let panel = panel(&inputs(None, Source::Default), &[], Some(path.as_os_str()));
        assert_eq!(panel.off_reason, Some(OffReason::Unavailable));
    }
}
