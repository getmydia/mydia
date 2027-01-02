//! The built-in client's settings: the automatic rule, its blockers, value
//! layering and which changes restart rqbit. Ports Elixir's `ConfigTest` and
//! the `built_in_torrent` loader tests.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::common::{ctx_with_env, ctx_with_yaml_env};
use mydia_db::Backend;
use mydia_downloads::built_in::config::{
    BuiltInConfig, OtherClients, Probe, Section, SeedGoalAction, SeedingTarget, secret_name,
};
use mydia_downloads::built_in::status::{SetVariable, Warning};
use mydia_vpn::VpnConfig;
use mydia_vpn::config::ConfigOptions;

/// rqbit is installed and nothing recorded unless a test says otherwise.
#[derive(Clone)]
struct Machine {
    rqbit: bool,
    marker: Option<PathBuf>,
}

const NEW: Machine = Machine {
    rqbit: true,
    marker: None,
};

impl Machine {
    fn remembered() -> Self {
        Self {
            marker: Some("/config/rqbit/enabled".into()),
            ..NEW
        }
    }

    fn without_rqbit(self) -> Self {
        Self {
            rqbit: false,
            ..self
        }
    }
}

impl Probe for Machine {
    fn rqbit_on_path(&self) -> bool {
        self.rqbit
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.marker.as_deref() == Some(path)
    }
}

fn clients(count: usize) -> OtherClients {
    OtherClients::Known {
        count,
        name_taken: false,
    }
}

fn name_taken() -> OtherClients {
    OtherClients::Known {
        count: 1,
        name_taken: true,
    }
}

fn load(section: &Section, others: OtherClients, machine: &Machine) -> BuiltInConfig {
    BuiltInConfig::from_section(section, &HashMap::new(), others, None, machine)
}

fn set(enabled: Option<bool>) -> Section {
    Section {
        enabled,
        ..Section::default()
    }
}

/// The config a server with these variables gets.
async fn with_env(env: &[(&str, &str)]) -> BuiltInConfig {
    let ctx = ctx_with_env(Backend::Sqlite, env).await;
    let config = ctx.config.current();
    BuiltInConfig::from_section(
        &Section::from_config(&config),
        &config.env_snapshot(),
        OtherClients::NONE,
        Some(&VpnConfig::from_config(&config, ConfigOptions::default())),
        &NEW,
    )
}

#[test]
fn automatic_is_on_only_for_a_new_install_or_a_recorded_one() {
    let auto = set(None);
    let on = |others, machine: &Machine| load(&auto, others, machine).enabled;
    assert!(on(clients(0), &NEW));
    assert!(!on(clients(1), &NEW));
    assert!(!on(OtherClients::Unknown, &NEW));
    assert!(!on(clients(0), &NEW.without_rqbit()));

    let recorded = Machine::remembered();
    assert!(on(clients(2), &recorded));
    assert!(on(OtherClients::Unknown, &recorded));
    assert!(on(clients(1), &recorded.clone().without_rqbit()));

    // The record is looked for under the configured state directory.
    let elsewhere = Section {
        state_path: Some("/state".to_owned()),
        ..Section::default()
    };
    assert!(!load(&elsewhere, clients(1), &recorded).enabled);
    let moved = Machine {
        marker: Some("/state/enabled".into()),
        ..NEW
    };
    let config = load(&elsewhere, clients(1), &moved);
    assert!(config.enabled);
    assert_eq!(config.marker_path(), Path::new("/state/enabled"));
}

#[test]
fn an_explicit_value_wins_over_everything_the_rule_looks_at() {
    let off = load(&set(Some(false)), clients(0), &Machine::remembered());
    assert_eq!((off.enabled, off.explicit), (false, Some(false)));
    for others in [clients(0), clients(1), OtherClients::Unknown] {
        let on = load(&set(Some(true)), others, &NEW.without_rqbit());
        assert_eq!((on.enabled, on.explicit), (true, Some(true)));
    }
}

#[test]
fn a_missing_rqbit_is_named_only_when_it_is_what_keeps_a_new_install_off() {
    let missing =
        |section: &Section, others, machine: &Machine| load(section, others, machine).rqbit_missing;
    let gone = NEW.without_rqbit();
    assert!(missing(&set(None), clients(0), &gone));
    assert!(!missing(&set(None), clients(0), &NEW));
    assert!(!missing(&set(None), clients(1), &gone));
    assert!(!missing(&set(None), OtherClients::Unknown, &gone));
    assert!(!missing(&set(Some(false)), clients(0), &gone));
    assert!(!missing(
        &set(None),
        clients(0),
        &Machine::remembered().without_rqbit()
    ));
}

#[test]
fn a_taken_name_keeps_a_wanted_client_off_with_a_warning() {
    for (enabled, machine) in [(Some(true), NEW), (None, Machine::remembered())] {
        let config = load(&set(enabled), name_taken(), &machine);
        assert!(!config.enabled);
        assert_eq!(config.warnings, [Warning::ReservedNameTaken]);
    }
    for enabled in [None, Some(false)] {
        assert!(load(&set(enabled), name_taken(), &NEW).warnings.is_empty());
    }
}

#[tokio::test]
async fn a_tunneled_client_needs_unprivileged_ports() {
    let vpn = ("VPN_SERVICE_PROVIDER", "mullvad");
    let on = ("TORRENT_ENABLED", "true");
    let low = |port, api_port| Warning::TunneledLowPort { port, api_port };

    let config = with_env(&[vpn, on, ("TORRENT_PORT", "443")]).await;
    assert!(!config.enabled);
    assert_eq!(config.warnings, [low(443, 3030)]);
    let config = with_env(&[vpn, on, ("TORRENT_API_PORT", "80")]).await;
    assert_eq!(config.warnings, [low(51413, 80)]);

    let edge = [
        vpn,
        on,
        ("TORRENT_PORT", "1024"),
        ("TORRENT_API_PORT", "1024"),
    ];
    assert!(with_env(&edge).await.enabled);
    let direct = [
        vpn,
        on,
        ("TORRENT_PORT", "443"),
        ("TORRENT_THROUGH_VPN", "false"),
    ];
    let config = with_env(&direct).await;
    assert!(config.enabled && config.warnings.is_empty());
    assert_eq!((config.port, config.tunnel), (443, None));
    let off = [vpn, ("TORRENT_ENABLED", "false"), ("TORRENT_PORT", "443")];
    assert!(with_env(&off).await.warnings.is_empty());
}

#[tokio::test]
async fn defaults_match_elixir_so_an_install_carries_over() {
    let config = with_env(&[]).await;
    // Not Elixir's `/data/downloads`: the media volume, where imports can hardlink.
    assert_eq!(config.download_path, "/media/downloads");
    assert_eq!(config.state_dir, "/config/rqbit");
    assert_eq!((config.port, config.api_port), (51413, 3030));
    assert_eq!(config.min_free_space_bytes, 5_000_000_000);
    assert_eq!(config.priority, 10);
    assert_eq!(config.download_limit_bps, None);
    assert_eq!(config.upload_limit_bps, None);
    assert_eq!(config.tunnel, None);
    assert_eq!(config.seeding_target(), None);
    assert_eq!(config.seed_goal_action, SeedGoalAction::Pause);
    assert!(config.warnings.is_empty());
}

#[tokio::test]
async fn torrents_go_through_an_enabled_vpn_unless_turned_off() {
    let vpn = ("VPN_SERVICE_PROVIDER", "mullvad");
    assert_eq!(with_env(&[vpn]).await.tunnel.as_deref(), Some("tun0"));
    let wireguard = [vpn, ("VPN_TYPE", "wireguard")];
    assert_eq!(with_env(&wireguard).await.tunnel.as_deref(), Some("wg0"));
    let named = [vpn, ("VPN_INTERFACE", "tun5")];
    assert_eq!(with_env(&named).await.tunnel.as_deref(), Some("tun5"));
    // A value that is not a boolean must not turn the tunnel off.
    let junk = [vpn, ("TORRENT_THROUGH_VPN", "maybe")];
    assert_eq!(with_env(&junk).await.tunnel.as_deref(), Some("tun0"));
    let off = [vpn, ("TORRENT_THROUGH_VPN", "false")];
    assert_eq!(with_env(&off).await.tunnel, None);
}

fn given(name: &str, value: &str) -> SetVariable {
    SetVariable {
        name: name.to_owned(),
        value: value.to_owned(),
    }
}

#[tokio::test]
async fn a_warning_names_the_deprecated_variable_that_is_set() {
    let config = with_env(&[("MYDIA_TORRENT_PORT", "nope"), ("TORRENT_PORT", "nope")]).await;
    assert_eq!(
        config.warnings,
        [Warning::InvalidPort(given("MYDIA_TORRENT_PORT", "nope"))]
    );
}

#[tokio::test]
async fn unusable_variables_warn_and_fall_through() {
    let config = with_env(&[
        ("TORRENT_ENABLED", "maybe"),
        ("TORRENT_PORT", "nope"),
        ("TORRENT_API_PORT", "70000"),
        ("TORRENT_MIN_FREE_SPACE_GB", "-1"),
        ("TORRENT_PRIORITY", "0"),
        ("TORRENT_DOWNLOAD_LIMIT", "fast"),
        ("TORRENT_UPLOAD_LIMIT", "15"),
    ])
    .await;
    assert!(config.enabled, "decided automatically");
    assert_eq!(
        config.warnings,
        [
            Warning::InvalidEnabled(given("TORRENT_ENABLED", "maybe")),
            Warning::InvalidPort(given("TORRENT_PORT", "nope")),
            Warning::InvalidApiPort(given("TORRENT_API_PORT", "70000")),
            Warning::InvalidMinFreeSpace(given("TORRENT_MIN_FREE_SPACE_GB", "-1")),
            Warning::InvalidPriority(given("TORRENT_PRIORITY", "0")),
            Warning::InvalidDownloadLimit(given("TORRENT_DOWNLOAD_LIMIT", "fast")),
            Warning::InvalidUploadLimit(given("TORRENT_UPLOAD_LIMIT", "15")),
        ]
    );
    assert_eq!((config.port, config.api_port), (51413, 3030));
    assert_eq!(config.min_free_space_bytes, 5_000_000_000);
    assert_eq!(config.priority, 10);
    assert_eq!(config.download_limit_bps, None);

    let good = with_env(&[
        ("TORRENT_ENABLED", " OFF "),
        ("TORRENT_PORT", " 6881 "),
        ("TORRENT_API_PORT", "65535"),
        ("TORRENT_MIN_FREE_SPACE_GB", "0"),
        ("TORRENT_PRIORITY", " 7 "),
        ("TORRENT_DOWNLOAD_LIMIT", " 2048 "),
        ("TORRENT_UPLOAD_LIMIT", "4194303"),
    ])
    .await;
    assert!(good.warnings.is_empty());
    assert_eq!(good.explicit, Some(false));
    assert_eq!((good.port, good.api_port), (6881, 65535));
    assert_eq!((good.min_free_space_bytes, good.priority), (0, 7));
    assert_eq!(good.download_limit_bps, Some(2_097_152));
    assert_eq!(good.upload_limit_bps, Some(4_194_303 * 1024));
}

#[tokio::test]
async fn an_unusable_value_falls_through_to_the_yaml_file() {
    let yaml = "built_in_torrent:\n  listen_port: 6999\n  priority: 3\n  seed_ratio: 1.5\n";
    let env = [("TORRENT_PORT", "nope")];
    let ctx = ctx_with_yaml_env(Backend::Sqlite, Some(yaml), &env).await;
    let section = Section::from_config(&ctx.config.current());
    assert_eq!(section.listen_port, Some(6999));
    assert_eq!(section.priority, Some(3));
    assert_eq!(section.seed_ratio, Some(1.5));
}

#[test]
fn only_what_rqbit_depends_on_changes_the_restart_key() {
    type Change = fn(&mut Section);
    let key = |change: Change| {
        let mut section = Section::default();
        change(&mut section);
        load(&section, clients(0), &NEW).restart_key()
    };
    let base = key(|_| {});
    let live: [Change; 5] = [
        |s| s.seed_ratio = Some(2.0),
        |s| s.seed_time = Some(60),
        |s| s.seed_goal_action = Some(SeedGoalAction::Remove),
        |s| s.priority = Some(2),
        |s| s.min_free_space_gb = Some(20),
    ];
    for change in live {
        assert_eq!(key(change), base);
    }
    let restarting: [Change; 7] = [
        |s| s.enabled = Some(true),
        |s| s.listen_port = Some(6881),
        |s| s.api_port = Some(4036),
        |s| s.download_path = Some("/elsewhere".to_owned()),
        |s| s.state_path = Some("/elsewhere".to_owned()),
        |s| s.download_limit_kib = Some(100),
        |s| s.upload_limit_kib = Some(50),
    ];
    for change in restarting {
        assert_ne!(key(change), base);
    }

    // Warnings are not part of it, the tunnel is.
    let mut config = load(&set(None), clients(0), &NEW);
    config
        .warnings
        .push(Warning::InvalidPort(given("TORRENT_PORT", "x")));
    assert_eq!(config.restart_key(), base);
    config.tunnel = Some("tun0".to_owned());
    assert_ne!(config.restart_key(), base);
}

#[tokio::test]
async fn vpn_settings_restart_rqbit_only_through_the_tunnel() {
    let key = async |env: &[(&str, &str)]| with_env(env).await.restart_key();
    let off = key(&[]).await;
    assert_eq!(key(&[("VPN_TYPE", "wireguard")]).await, off);
    let mullvad = key(&[("VPN_SERVICE_PROVIDER", "mullvad")]).await;
    assert_ne!(mullvad, off);
    let pia = [("VPN_SERVICE_PROVIDER", "private internet access")];
    assert_eq!(key(&pia).await, mullvad);
    let untunneled = [
        ("VPN_SERVICE_PROVIDER", "mullvad"),
        ("TORRENT_THROUGH_VPN", "false"),
    ];
    assert_eq!(key(&untunneled).await, off);
}

#[test]
fn a_seeding_target_needs_a_ratio_or_a_time_and_zero_counts() {
    let target = |section: Section| load(&section, clients(0), &NEW).seeding_target();
    assert_eq!(
        target(Section {
            seed_time: Some(90),
            ..Section::default()
        }),
        Some(SeedingTarget {
            ratio: None,
            seed_time: Some(5400),
            action: SeedGoalAction::Pause,
        })
    );
    assert_eq!(
        target(Section {
            seed_ratio: Some(0.0),
            seed_goal_action: Some(SeedGoalAction::Remove),
            ..Section::default()
        }),
        Some(SeedingTarget {
            ratio: Some(0.0),
            seed_time: None,
            action: SeedGoalAction::Remove,
        })
    );
    assert_eq!(
        target(Section {
            seed_goal_action: Some(SeedGoalAction::Remove),
            ..Section::default()
        }),
        None
    );
}

#[test]
fn secrets_are_recognised_by_name() {
    for name in [
        "VPN_WIREGUARD_PRIVATE_KEY",
        "VPN_SERVER_REGIONS",
        "SECRET_KEY",
        "JWT_SECRET_KEY",
        "SECRET_KEY_BASE",
        "DATABASE_URL",
        "GUARDIAN_SECRET_KEY",
        "SOME_API_TOKEN",
        "SMTP_PASSWORD",
        "TMDB_KEY",
    ] {
        assert!(secret_name(name), "{name}");
    }
    for name in ["PATH", "HOME", "TORRENT_PORT"] {
        assert!(!secret_name(name), "{name}");
    }
}
