//! Decides whether the built-in VPN runs, and with which settings, and applies
//! changes without restarting Mydia (`Mydia.Vpn.Manager`).
//!
//! It builds `VpnConfig` from the layered runtime config, writes the settings
//! file for the root-side gluetun loop and, while the VPN is enabled, runs one
//! gate task. After every config reload it rebuilds the config and, only when
//! the restart key differs, replaces the gate. A fresh gate means a new
//! setting always waits for the root loop to apply it before the VPN reads as
//! up again. Proxy readiness is cleared whenever a gate is removed.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use mydia_config::{Config, ConfigHandle};
use mydia_events::EventBus;
use mydia_net::vpn;
use mydia_settings::ConfigReloaded;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::config::{ConfigOptions, RestartKey, VpnConfig, VpnWarning};
use crate::gate::{Gate, GateOptions};
use crate::settings_file::{self, SettingsWriteError};
use crate::status;

const DEFAULT_RELAY_URL: &str = "https://relay.mydia.dev";

/// Options tests override (`:gluetun_dir`, `:retry_delays`, ... in Elixir).
#[derive(Debug, Clone)]
pub struct ManagerOptions {
    pub gluetun_dir: Option<PathBuf>,
    pub poll_interval: Option<Duration>,
    pub reverify: Option<Duration>,
    pub apply_timeout: Option<Duration>,
    pub metadata_relay_url: Option<String>,
    pub base_url: Option<String>,
    /// False in tests that do not want a gate task spawned.
    pub start_gate: bool,
}

impl Default for ManagerOptions {
    fn default() -> Self {
        Self {
            gluetun_dir: None,
            poll_interval: None,
            reverify: None,
            apply_timeout: None,
            metadata_relay_url: None,
            base_url: None,
            start_gate: true,
        }
    }
}

/// The `built_in_torrent.vpn_<field>` YAML keys that moved to `vpn.<field>`
/// and are ignored, as sorted `(old, new)` names
/// (`YamlMigrations.moved_vpn_keys/0`).
fn moved_yaml_keys(config: &Config) -> Vec<(String, String)> {
    let Some(serde_json::Value::Object(section)) = config.yaml_raw("built_in_torrent") else {
        return Vec::new();
    };
    let mut keys: Vec<(String, String)> = section
        .keys()
        .filter_map(|old| Some((old.clone(), old.strip_prefix("vpn_")?.to_owned())))
        .collect();
    keys.sort();
    keys
}

static CURRENT: OnceLock<Mutex<Option<VpnConfig>>> = OnceLock::new();

fn current_slot() -> &'static Mutex<Option<VpnConfig>> {
    CURRENT.get_or_init(|| Mutex::new(None))
}

/// The config last evaluated by the manager (`Mydia.Vpn.config/0`).
pub fn current() -> Option<VpnConfig> {
    current_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// Clears the last evaluated config (tests and shutdown).
#[doc(hidden)]
pub fn reset_current() {
    *current_slot()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

/// The manager holding the running gate.
pub struct Manager {
    config: ConfigHandle,
    events: EventBus,
    options: ManagerOptions,
    running_key: Option<RestartKey>,
    gate_started: bool,
    gate_task: Option<JoinHandle<()>>,
    gate_stop: Option<watch::Sender<bool>>,
}

impl Manager {
    pub fn new(config: ConfigHandle, events: EventBus, options: ManagerOptions) -> Self {
        Self {
            config,
            events,
            options,
            running_key: None,
            gate_started: false,
            gate_task: None,
            gate_stop: None,
        }
    }

    /// The event bus the manager listens on.
    pub fn events(&self) -> &EventBus {
        &self.events
    }

    /// Builds the VPN config and the settings file hash it will gate on
    /// (`Manager.apply_config/1` up to the write).
    pub fn evaluate(&self, config: &Config) -> Result<(VpnConfig, String), String> {
        let options = ConfigOptions {
            gluetun_dir: self.options.gluetun_dir.clone(),
            moved_keys: moved_yaml_keys(config),
            ..ConfigOptions::default()
        };
        let vpn_config = VpnConfig::from_config(config, options);
        let env = config.env_snapshot();
        let content = settings_file::render(&vpn_config, &env).map_err(|e| e.to_string())?;
        Ok((vpn_config, settings_file::hash(&content)))
    }

    /// Re-reads the runtime config and applies it now (`apply_now/1`).
    pub fn apply(&mut self) {
        let config = self.config.current();
        match self.evaluate(&config) {
            Ok((mut vpn_config, expected_hash)) => {
                let mut warnings = vpn_config.warnings.clone();
                let env = config.env_snapshot();
                // SIMPLIFIED(vpn): gluetun runs only in the Linux container, so
                // off Linux the settings file is never written (Elixir has no
                // native builds). A native VPN needs its own runtime.
                let written = if cfg!(target_os = "linux") {
                    settings_file::write(&vpn_config, &env).map(drop)
                } else {
                    Ok(())
                };
                if let Err(error) = written {
                    let posix = match &error {
                        SettingsWriteError::Write { posix } => posix.clone(),
                        SettingsWriteError::Render(render) => render.to_string(),
                    };
                    if vpn_config.enabled {
                        tracing::error!("{}", error);
                        warnings.push(VpnWarning::SettingsWriteFailed(posix));
                    } else {
                        tracing::debug!("{}", error);
                    }
                }
                vpn_config.warnings = warnings;
                *current_slot()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(vpn_config.clone());
                status::set_warnings(vpn_config.warnings.clone());
                self.apply_runtime(vpn_config, expected_hash);
            }
            Err(message) => {
                tracing::error!("built-in VPN config not applied: {message}");
            }
        }
    }

    fn apply_runtime(&mut self, vpn_config: VpnConfig, expected_hash: String) {
        let key = vpn_config.restart_key();
        if self.unchanged(&key, vpn_config.enabled) {
            return;
        }
        self.stop_gate();
        vpn::put_proxy_ready(false);
        if vpn_config.enabled {
            let options = self.gate_options(vpn_config, expected_hash);
            let gate = Gate::new(options);
            let gate_started = spawn_gate(
                gate,
                self.options.start_gate,
                &mut self.gate_task,
                &mut self.gate_stop,
            );
            self.gate_started = gate_started;
            self.running_key = Some(key);
        } else {
            self.gate_started = false;
            self.running_key = None;
            status::reset();
        }
    }

    fn unchanged(&self, key: &RestartKey, enabled: bool) -> bool {
        if !enabled {
            return !self.gate_started && *key == RestartKey::Off;
        }
        self.gate_started && self.running_key.as_ref() == Some(key)
    }

    fn gate_options(&self, vpn_config: VpnConfig, expected_hash: String) -> GateOptions {
        let relay_url = self
            .options
            .metadata_relay_url
            .clone()
            .or_else(|| {
                self.config
                    .current()
                    .env_value("METADATA_RELAY_URL")
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| DEFAULT_RELAY_URL.to_owned());
        let mut options = GateOptions::new(vpn_config, Some(expected_hash));
        options.base_url.clone_from(&self.options.base_url);
        if let Some(interval) = self.options.poll_interval {
            options.interval = interval;
        }
        if let Some(reverify) = self.options.reverify {
            options.reverify = reverify;
        }
        if let Some(apply_timeout) = self.options.apply_timeout {
            options.apply_timeout = apply_timeout;
        }
        options.metadata_relay_url = relay_url;
        options
    }

    fn stop_gate(&mut self) {
        if let Some(stop) = self.gate_stop.take() {
            let _ = stop.send(true);
        }
        if let Some(task) = self.gate_task.take() {
            task.abort();
        }
        self.gate_started = false;
    }

    /// Runs until stopped or the event bus closes, applying config reloads
    /// (`Mydia.Vpn.Manager` `GenServer`). The initial apply runs before the
    /// first reload is handled.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let mut reloads = self.events.subscribe::<ConfigReloaded>();
        self.apply();
        loop {
            if *stop.borrow() {
                break;
            }
            tokio::select! {
                _ = stop.changed() => break,
                result = reloads.recv() => match result {
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.apply();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
        self.stop_gate();
        vpn::put_proxy_ready(false);
        vpn::put_blocking_message(None);
        status::reset();
    }

    /// Stops the manager's gate immediately (`Mydia.Vpn.Manager` stopping).
    pub fn shutdown(&mut self) {
        self.stop_gate();
        vpn::put_proxy_ready(false);
        vpn::put_blocking_message(None);
        status::reset();
    }
}

fn spawn_gate(
    gate: Gate,
    start: bool,
    task_slot: &mut Option<JoinHandle<()>>,
    stop_slot: &mut Option<watch::Sender<bool>>,
) -> bool {
    let (stop_tx, stop_rx) = watch::channel(false);
    if start {
        *task_slot = Some(tokio::spawn(gate.run(stop_rx)));
    }
    *stop_slot = Some(stop_tx);
    true
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    #[cfg(target_os = "linux")]
    use crate::settings_file;
    use mydia_config::{LoadOptions, load};
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;
    use std::collections::HashMap;

    async fn handle(env: &[(&str, &str)]) -> (ConfigHandle, TestDb) {
        let db = TestDb::migrated(Backend::Sqlite).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent.yml"),
            env: env
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<HashMap<_, _>>(),
        };
        let cfg = load(&opts, db.db()).await.unwrap();
        (ConfigHandle::new(cfg, opts), db)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn disabled_vpn_writes_the_off_settings_file_and_does_not_start_a_gate() {
        reset_current();
        vpn::reset();
        status::reset();
        let dir = tempfile::tempdir().unwrap();
        let (handle, _db) = handle(&[]).await;
        let events = EventBus::new(16);
        let mut manager = Manager::new(
            handle,
            events,
            ManagerOptions {
                gluetun_dir: Some(dir.path().join("gluetun")),
                ..ManagerOptions::default()
            },
        );
        manager.apply();
        let current = current().unwrap();
        assert!(!current.enabled);
        assert!(!manager.gate_started);
        let file = dir.path().join("gluetun/settings/settings.env");
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            "VPN_ENABLED=false\n"
        );
        manager.shutdown();
        reset_current();
    }

    // Off Linux there is no gluetun: apply() leaves the filesystem alone.
    #[cfg(not(target_os = "linux"))]
    #[tokio::test]
    async fn off_linux_apply_writes_no_gluetun_settings_file() {
        reset_current();
        vpn::reset();
        status::reset();
        let dir = tempfile::tempdir().unwrap();
        let (handle, _db) = handle(&[]).await;
        let mut manager = Manager::new(
            handle,
            EventBus::new(16),
            ManagerOptions {
                gluetun_dir: Some(dir.path().join("gluetun")),
                ..ManagerOptions::default()
            },
        );
        manager.apply();
        assert!(!current().unwrap().enabled);
        assert!(!dir.path().join("gluetun").exists());
        manager.shutdown();
        reset_current();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn enabled_vpn_writes_settings_expected_hash_and_restart_key() {
        reset_current();
        vpn::reset();
        status::reset();
        let dir = tempfile::tempdir().unwrap();
        let db = TestDb::migrated(Backend::Sqlite).await;
        let yaml = dir.path().join("config.yml");
        std::fs::write(
            &yaml,
            "vpn:\n  enabled: true\n  provider: mullvad\n  type: wireguard\n  wireguard_private_key: secret-key\n  server_cities: Oslo\nbuilt_in_torrent:\n  api_port: 4000\n",
        )
        .unwrap();
        let opts = LoadOptions {
            config_file: yaml.clone(),
            env: HashMap::new(),
        };
        let cfg = load(&opts, db.db()).await.unwrap();
        let cfg_handle = ConfigHandle::new(cfg, opts);
        let events = EventBus::new(16);
        let mut manager = Manager::new(
            cfg_handle.clone(),
            events.clone(),
            ManagerOptions {
                gluetun_dir: Some(dir.path().join("gluetun")),
                start_gate: false,
                ..ManagerOptions::default()
            },
        );
        let config = cfg_handle.current();
        let (vpn_config, expected_hash) = manager.evaluate(&config).unwrap();
        let env = config.env_snapshot();
        let content = settings_file::render(&vpn_config, &env).unwrap();
        assert_eq!(expected_hash, settings_file::hash(&content));
        assert!(
            content.contains("VPN_SERVICE_PROVIDER=mullvad\n"),
            "{content}"
        );
        assert!(
            content.contains("WIREGUARD_PRIVATE_KEY=secret-key\n"),
            "{content}"
        );
        assert!(content.contains("SERVER_CITIES=Oslo\n"), "{content}");
        assert!(content.contains("API_PORT=4000\n"), "{content}");
        assert!(content.contains("TUNNEL_TORRENTS=1\n"), "{content}");

        manager.apply();
        let file = dir.path().join("gluetun/settings/settings.env");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
        assert!(current().unwrap().enabled);
        assert!(manager.gate_started);
        assert_eq!(manager.running_key, Some(vpn_config.restart_key()));

        // A second apply with the same config is unchanged.
        manager.apply();
        assert_eq!(manager.running_key, Some(vpn_config.restart_key()));

        // Changing a VPN field changes the restart key.
        std::fs::write(
            &yaml,
            "vpn:\n  enabled: true\n  provider: mullvad\n  type: wireguard\n  wireguard_private_key: secret-key\n  server_cities: Stockholm\nbuilt_in_torrent:\n  api_port: 4000\n",
        )
        .unwrap();
        let changed_cfg = load(
            &LoadOptions {
                config_file: yaml,
                env: HashMap::new(),
            },
            db.db(),
        )
        .await
        .unwrap();
        let changed_handle = ConfigHandle::new(
            changed_cfg,
            LoadOptions {
                config_file: dir.path().join("config.yml"),
                env: HashMap::new(),
            },
        );
        let (new_config, _) = manager.evaluate(&changed_handle.current()).unwrap();
        assert_ne!(new_config.restart_key(), vpn_config.restart_key());

        manager.shutdown();
        reset_current();
        let _ = cfg_handle;
        let _ = events;
    }

    #[tokio::test]
    async fn evaluation_failure_keeps_the_previous_state() {
        reset_current();
        let dir = tempfile::tempdir().unwrap();
        let db = TestDb::migrated(Backend::Sqlite).await;
        let yaml = dir.path().join("config.yml");
        std::fs::write(&yaml, "vpn:\n  openvpn_password: \"line1\\nINJECT=1\"\n").unwrap();
        let opts = LoadOptions {
            config_file: yaml,
            env: HashMap::from([(
                "MYDIA_VPN_SERVICE_PROVIDER".to_owned(),
                "mullvad".to_owned(),
            )]),
        };
        let cfg = load(&opts, db.db()).await.unwrap();
        let cfg_handle = ConfigHandle::new(cfg, opts);
        let mut manager = Manager::new(
            cfg_handle.clone(),
            EventBus::new(16),
            ManagerOptions {
                gluetun_dir: Some(dir.path().to_path_buf()),
                start_gate: false,
                ..ManagerOptions::default()
            },
        );
        let error = manager.evaluate(&cfg_handle.current()).unwrap_err();
        assert!(error.contains("contains a line break"), "{error}");
        assert!(!error.contains("line1"));
        manager.apply();
        assert!(current().is_none());
        reset_current();
    }
}
