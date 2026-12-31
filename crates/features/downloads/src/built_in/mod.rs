//! The built-in torrent client: an `rqbit` this server runs and drives
//! (`Mydia.Downloads.BuiltIn`).
//!
//! [`manager`] decides whether it runs and applies setting changes without a
//! restart of the server. While it does, [`BuiltIn::client_config`] is listed
//! with the other download clients, so the rest of the slice sees an ordinary
//! rqbit client that cannot be edited; every adapter call to it passes
//! [`BuiltIn::guard`] first.
//!
//! Safety properties, each covered by tests:
//! * With torrents sent through the VPN, rqbit runs only inside the VPN's
//!   network namespace and only while the leak check passes ([`vpn_gate`]).
//! * rqbit never outlives the server ([`engine`], [`watchdog`]).
//! * Only a setting rqbit depends on restarts it ([`config::RestartKey`]).

pub mod config;
pub mod engine;
pub mod file_selection_policy;
mod instance;
pub mod manager;
pub mod panel;
pub mod policies;
pub mod process;
pub mod seeding_policy;
pub mod settings;
pub mod space_guard;
pub mod status;
pub mod vpn_gate;
mod watchdog;

use std::sync::{Arc, PoisonError, RwLock};

use mydia_events::EventBus;
use mydia_vpn::status::StatusSnapshot;
use serde_json::json;
use tokio::sync::mpsc;

use crate::client_configs::RUNTIME_CLIENT_PREFIX;
use crate::clients::ClientError;
use crate::model::{ClientConfig, ClientType};
use crate::settings::BUILT_IN_NAME;
use config::{BuiltInConfig, SeedGoalAction, SeedingTarget};
use engine::Credentials;
use status::{BlockReason, Status, StatusCell};

/// What the manager publishes about a running client.
#[derive(Debug, Clone)]
pub struct Runtime {
    pub credentials: Credentials,
    pub config: Arc<BuiltInConfig>,
}

type VpnStatusSource = Arc<dyn Fn() -> StatusSnapshot + Send + Sync>;

struct Shared {
    status: StatusCell,
    runtime: RwLock<Option<Runtime>>,
    /// The config last evaluated, whether the client is on or off, so its
    /// warnings stay visible while it is off.
    current: RwLock<Option<Arc<BuiltInConfig>>>,
    manager: RwLock<Option<mpsc::Sender<manager::Command>>>,
    vpn_status: RwLock<VpnStatusSource>,
}

/// A handle on the built-in client, shared by every clone of the service.
#[derive(Clone)]
pub struct BuiltIn {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for BuiltIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BuiltIn")
    }
}

impl PartialEq for BuiltIn {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

fn read<T: Clone>(lock: &RwLock<T>) -> T {
    lock.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn write<T>(lock: &RwLock<T>, value: T) {
    *lock.write().unwrap_or_else(PoisonError::into_inner) = value;
}

impl BuiltIn {
    #[must_use]
    pub fn new(events: EventBus) -> Self {
        Self {
            shared: Arc::new(Shared {
                status: StatusCell::new(events),
                runtime: RwLock::default(),
                current: RwLock::default(),
                manager: RwLock::default(),
                vpn_status: RwLock::new(Arc::new(mydia_vpn::status::current)),
            }),
        }
    }

    /// Reads the VPN's status from `source` instead of the VPN slice.
    #[must_use]
    pub fn with_vpn_status(
        self,
        source: impl Fn() -> StatusSnapshot + Send + Sync + 'static,
    ) -> Self {
        write(&self.shared.vpn_status, Arc::new(source));
        self
    }

    #[must_use]
    pub fn vpn_status(&self) -> StatusSnapshot {
        read(&self.shared.vpn_status)()
    }

    #[must_use]
    pub fn status_cell(&self) -> &StatusCell {
        &self.shared.status
    }

    /// The running instance's status, `None` when the client is off.
    #[must_use]
    pub fn status(&self) -> Option<Status> {
        self.shared.status.get()
    }

    #[must_use]
    pub fn runtime(&self) -> Option<Runtime> {
        read(&self.shared.runtime)
    }

    /// The config last evaluated, `None` before the first evaluation.
    #[must_use]
    pub fn current(&self) -> Option<Arc<BuiltInConfig>> {
        read(&self.shared.current)
    }

    /// Lists the client, or takes it off the list with `None`.
    pub fn put_runtime(&self, runtime: Option<Runtime>) {
        write(&self.shared.runtime, runtime);
        self.shared.status.notify();
    }

    fn put_current(&self, config: Arc<BuiltInConfig>) {
        write(&self.shared.current, Some(config));
    }

    fn put_manager(&self, manager: Option<mpsc::Sender<manager::Command>>) {
        write(&self.shared.manager, manager);
    }

    fn manager(&self) -> Option<mpsc::Sender<manager::Command>> {
        read(&self.shared.manager)
    }

    /// The operator's seeding target while the client runs.
    #[must_use]
    pub fn seeding_target(&self) -> Option<SeedingTarget> {
        self.runtime()?.config.seeding_target()
    }

    /// The managed client as the slice lists it, `None` while it is off
    /// (`BuiltIn.client_configs/0`).
    #[must_use]
    pub fn client_config(&self) -> Option<ClientConfig> {
        let Runtime {
            credentials,
            config,
        } = self.runtime()?;
        Some(ClientConfig {
            id: format!("{RUNTIME_CLIENT_PREFIX}{BUILT_IN_NAME}"),
            name: BUILT_IN_NAME.to_owned(),
            client_type: ClientType::Rqbit,
            enabled: true,
            priority: config.priority,
            host: Some("127.0.0.1".to_owned()),
            port: Some(i32::from(config.api_port)),
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: Some(credentials.username),
            password: Some(credentials.password),
            api_key: None,
            category: None,
            categories: json!({}),
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: Some(config.download_path.clone()),
            connection_settings: json!({ "managed": true }),
            // Not in Elixir: without a target it means "right after the import".
            remove_completed: config.seed_goal_action == SeedGoalAction::Remove,
            external_torrents: "auto".to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: true,
            built_in: Some(self.clone()),
        })
    }

    /// The VPN's reason torrents may not flow, `None` when they are not
    /// tunneled (`Mydia.Vpn.torrent_blocking_reason/0`).
    #[must_use]
    pub fn vpn_blocking_reason(&self) -> Option<BlockReason> {
        self.runtime()?.config.tunnel.as_ref()?;
        self.vpn_status()
            .torrent_blocking_reason()
            .map(BlockReason::Vpn)
    }

    /// Why the client cannot work now. The VPN's reason comes first: the
    /// engine may still read as running in the moment between the tunnel
    /// failing and the engine being stopped.
    #[must_use]
    pub fn blocking_reason(&self) -> Option<BlockReason> {
        self.vpn_blocking_reason().or_else(|| {
            self.status()
                .map_or(Some(BlockReason::EngineStarting), |status| {
                    status.blocking_reason()
                })
        })
    }

    /// Refuses a call to the managed client while it cannot work, with the
    /// reason (`BuiltIn.guard/3`).
    ///
    /// # Errors
    ///
    /// [`ClientError::ConnectionFailed`] describing what blocks the client.
    pub fn guard(&self) -> Result<(), ClientError> {
        match self.blocking_reason() {
            Some(reason) => Err(ClientError::connection_failed(reason.describe())),
            None => Ok(()),
        }
    }
}
