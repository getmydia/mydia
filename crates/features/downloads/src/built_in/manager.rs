//! Decides whether the built-in client runs and with which settings, and
//! applies changes without restarting the server
//! (`Mydia.Downloads.BuiltIn.Manager`).
//!
//! One task owns the running instance. After every config reload it builds
//! the config again and, only when its [`RestartKey`] differs, replaces the
//! instance with one that has new credentials. The client is on by default,
//! so nothing here may take the server down: an instance that dies leaves a
//! warning and is started again after 5 s, 30 s and then every minute.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use mydia_events::vpn::VpnStatusChanged;
use mydia_settings::ConfigReloaded;
use mydia_vpn::VpnConfig;
use mydia_vpn::config::ConfigOptions;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use super::config::{BuiltInConfig, OtherClients, RestartKey, Section, SystemProbe};
use super::engine::{Credentials, EngineError, EngineOptions};
use super::instance::Instance;
use super::status::Warning;
use super::{BuiltIn, Runtime};
use crate::Downloads;
use crate::model::ClientConfig;
use crate::settings::reserved_built_in_name;

/// The wait before each start again; the last one repeats.
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_mins(1),
];
/// An instance that ran this long starts the schedule over.
const STABLE: Duration = Duration::from_mins(1);

pub enum Command {
    Apply(oneshot::Sender<()>),
    Restart(oneshot::Sender<Result<(), RestartError>>),
    Stop(oneshot::Sender<()>),
}

/// Why a restart from the admin page did nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestartError {
    #[error("The built-in torrent client has not crashed, so it was not restarted")]
    NotCrashed,
    #[error("The built-in torrent client is not running")]
    NotRunning,
}

/// The wait before retry `n` (from 1).
#[must_use]
pub fn retry_delay(n: usize) -> Duration {
    RETRY_DELAYS[n.clamp(1, RETRY_DELAYS.len()) - 1]
}

/// Reduces the configured clients to what the wanted rule needs. The managed
/// client itself never counts.
#[must_use]
pub fn summarize_clients(clients: &[ClientConfig]) -> OtherClients {
    let others: Vec<_> = clients
        .iter()
        .filter(|client| !client.is_managed())
        .collect();
    OtherClients::Known {
        count: others.len(),
        name_taken: others
            .iter()
            .any(|client| reserved_built_in_name(&client.name)),
    }
}

impl Downloads {
    /// The clients configured other than the built-in one.
    pub(crate) async fn other_clients(&self) -> OtherClients {
        match self.list_client_configs().await {
            Ok(clients) => summarize_clients(&clients),
            Err(error) => {
                tracing::warn!(%error, "could not read the download clients, so this does not count as a new install for the built-in torrent client");
                OtherClients::Unknown
            }
        }
    }

    /// Starts the manager and returns once the config was applied, so the
    /// managed client is listed before the job engine first polls. A second
    /// call does nothing.
    pub async fn start_built_in(&self, options: EngineOptions) {
        if self.built_in.manager().is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel(8);
        // Subscribed before the config is first read, so no reload is lost.
        let reloads = self.events.subscribe::<ConfigReloaded>();
        let vpn_changes = self.events.subscribe::<VpnStatusChanged>();
        self.built_in.put_manager(Some(tx));
        let mut manager = Manager {
            downloads: self.clone(),
            options,
            instance: None,
            current: None,
            started_at: Instant::now(),
            failed_key: None,
            failures: 0,
            retry_at: None,
        };
        manager.apply().await;
        tokio::spawn(manager.run(rx, reloads, vpn_changes));
    }

    /// Stops the client for good and returns once rqbit is gone.
    pub async fn stop_built_in(&self) {
        let _ = self.manager_call(Command::Stop).await;
        self.built_in.put_manager(None);
    }

    /// Reads the settings again and applies them now.
    pub async fn apply_built_in(&self) {
        let _ = self.manager_call(Command::Apply).await;
    }

    /// Starts the engine again after a crash.
    ///
    /// # Errors
    ///
    /// [`RestartError`] when there is nothing to restart.
    pub async fn restart_built_in(&self) -> Result<(), RestartError> {
        self.manager_call(Command::Restart)
            .await
            .unwrap_or(Err(RestartError::NotRunning))
    }

    async fn manager_call<T>(
        &self,
        command: impl FnOnce(oneshot::Sender<T>) -> Command,
    ) -> Option<T> {
        let manager = self.built_in.manager()?;
        let (reply, answer) = oneshot::channel();
        manager.send(command(reply)).await.ok()?;
        answer.await.ok()
    }
}

struct Manager {
    downloads: Downloads,
    options: EngineOptions,
    instance: Option<Instance>,
    /// The config of the running instance.
    current: Option<Arc<BuiltInConfig>>,
    started_at: Instant,
    failed_key: Option<RestartKey>,
    failures: usize,
    retry_at: Option<Instant>,
}

enum Wake {
    Command(Option<Command>),
    Reloaded(bool),
    VpnChanged(bool),
    Failed(String),
    Retry,
}

/// Whether the channel is still open; a lagged receiver only missed repeats.
async fn next<T: Clone>(events: &mut Receiver<T>, open: bool) -> bool {
    if !open {
        std::future::pending::<()>().await;
    }
    !matches!(events.recv().await, Err(RecvError::Closed))
}

impl Manager {
    async fn run(
        mut self,
        mut commands: mpsc::Receiver<Command>,
        mut reloads: Receiver<ConfigReloaded>,
        mut vpn_changes: Receiver<VpnStatusChanged>,
    ) {
        let (mut reloads_open, mut vpn_open) = (true, true);
        loop {
            let retry_at = self.retry_at;
            let wake = tokio::select! {
                command = commands.recv() => Wake::Command(command),
                open = next(&mut reloads, reloads_open) => Wake::Reloaded(open),
                open = next(&mut vpn_changes, vpn_open) => Wake::VpnChanged(open),
                reason = failed(self.instance.as_mut()) => Wake::Failed(reason),
                () = sleep_until(retry_at) => Wake::Retry,
            };
            match wake {
                Wake::Command(Some(Command::Apply(reply))) => {
                    self.apply().await;
                    let _ = reply.send(());
                }
                Wake::Command(Some(Command::Restart(reply))) => {
                    let _ = reply.send(self.restart_engine().await);
                }
                Wake::Command(Some(Command::Stop(reply))) => {
                    self.stop_instance().await;
                    self.built_in().put_runtime(None);
                    let _ = reply.send(());
                    return;
                }
                Wake::Command(None) => {
                    self.stop_instance().await;
                    self.built_in().put_runtime(None);
                    return;
                }
                Wake::Reloaded(open) => {
                    reloads_open = open;
                    if open {
                        self.apply().await;
                    }
                }
                // The pages and the health alerts show the VPN's reason while
                // torrents are tunneled.
                Wake::VpnChanged(open) => {
                    vpn_open = open;
                    if self
                        .current
                        .as_ref()
                        .is_some_and(|config| config.tunnel.is_some())
                    {
                        self.built_in().status_cell().notify();
                    }
                }
                Wake::Failed(reason) => self.instance_failed(reason).await,
                Wake::Retry => {
                    self.retry_at = None;
                    self.apply().await;
                }
            }
        }
    }

    fn built_in(&self) -> &BuiltIn {
        &self.downloads.built_in
    }

    async fn restart_engine(&self) -> Result<(), RestartError> {
        let Some(instance) = &self.instance else {
            return Err(RestartError::NotRunning);
        };
        instance
            .engine
            .restart()
            .await
            .map_err(|error| match error {
                EngineError::NotCrashed => RestartError::NotCrashed,
                EngineError::Gone => RestartError::NotRunning,
            })
    }

    async fn build_config(&self) -> BuiltInConfig {
        let others = self.downloads.other_clients().await;
        let config = self.downloads.config.current();
        BuiltInConfig::from_section(
            &Section::from_config(&config),
            &config.env_snapshot(),
            others,
            Some(&VpnConfig::from_config(&config, ConfigOptions::default())),
            &SystemProbe {
                rqbit_path: self.options.rqbit_path.clone(),
            },
        )
    }

    async fn apply(&mut self) {
        let config = Arc::new(self.build_config().await);
        remember(&config).await;
        self.built_in().put_current(Arc::clone(&config));
        let unchanged = self.instance.is_some()
            && self
                .current
                .as_ref()
                .is_some_and(|current| current.restart_key() == config.restart_key());
        if unchanged {
            // New seeding targets, priority or reserve: published on the
            // running client, keeping its credentials.
            if let Some(runtime) = self.built_in().runtime() {
                self.built_in().put_runtime(Some(Runtime {
                    config: Arc::clone(&config),
                    ..runtime
                }));
            }
            self.current = Some(config);
            return;
        }
        self.stop_instance().await;
        // Off, the client is listed nowhere, so the log has to say why.
        for warning in &config.warnings {
            if matches!(
                warning,
                Warning::ReservedNameTaken | Warning::TunneledLowPort { .. }
            ) {
                tracing::warn!("{}", warning.describe());
            }
        }
        if config.enabled {
            self.start_instance(config);
        } else {
            self.failed_key = None;
            self.failures = 0;
            self.retry_at = None;
            self.built_in().put_runtime(None);
        }
    }

    fn start_instance(&mut self, config: Arc<BuiltInConfig>) {
        let credentials = Credentials {
            username: "mydia".to_owned(),
            password: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 24]>()),
        };
        self.built_in().put_runtime(Some(Runtime {
            credentials: credentials.clone(),
            config: Arc::clone(&config),
        }));
        self.instance = Some(Instance::start(
            self.built_in(),
            &self.downloads.events,
            &config,
            credentials,
            self.options.clone(),
        ));
        self.started_at = Instant::now();
        self.retry_at = None;
        self.current = Some(config);
    }

    async fn stop_instance(&mut self) {
        self.current = None;
        if let Some(instance) = self.instance.take() {
            instance.stop(self.built_in()).await;
        }
    }

    async fn instance_failed(&mut self, reason: String) {
        let Some(config) = self.current.clone() else {
            return;
        };
        self.stop_instance().await;
        self.built_in().put_runtime(None);
        let key = config.restart_key();
        let repeated = self.failed_key.as_ref() == Some(&key) && self.started_at.elapsed() < STABLE;
        self.failures = if repeated { self.failures + 1 } else { 1 };
        self.failed_key = Some(key);
        let delay = retry_delay(self.failures);
        tracing::error!(%reason, retry_in_seconds = delay.as_secs(), "built-in torrent client stopped");
        let mut current = (*config).clone();
        current.warnings.push(Warning::StartFailed(reason));
        self.built_in().put_current(Arc::new(current));
        self.built_in().status_cell().notify();
        self.retry_at = Some(Instant::now() + delay);
    }
}

async fn failed(instance: Option<&mut Instance>) -> String {
    match instance {
        Some(instance) => instance.failed().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Records an enabled client in its state directory, so it stays on after
/// the user adds clients of their own, and forgets it on an explicit
/// `enabled` false. A failed write only costs the stickiness.
pub async fn remember(config: &BuiltInConfig) {
    let path = config.marker_path();
    if config.enabled {
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|metadata| metadata.is_file())
        {
            return;
        }
        let written = async {
            tokio::fs::create_dir_all(&config.state_dir).await?;
            tokio::fs::write(&path, b"").await
        }
        .await;
        if let Err(error) = written {
            tracing::warn!(%error, path = %path.display(), "could not record the built-in torrent client");
        }
    } else if config.explicit == Some(false) {
        let _ = tokio::fs::remove_file(&path).await;
    }
}
