//! The `RemoteAccess` service: the instance config row (`remote_access_config`,
//! `Mydia.RemoteAccess` and `Provision`), the remote-access switch, and the
//! p2p host's lifecycle (`Mydia.Player.RemoteAccess.Supervisor`).

use std::sync::{Arc, Mutex, PoisonError};

use mydia_accounts::crypto::limiter::RateLimiter;
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::{DbUuid, TextArray, UtcSeconds};
use mydia_events::EventBus;
use mydia_net::Client;
use mydia_settings::ConfigReloaded;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, QueryOrder as _, QuerySelect as _, Set};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::direct_urls::{self, DirectUrlSettings};
use crate::entities::remote_access_config;
use crate::host::{HostSettings, P2pHost, host_config};
use crate::{relays, settings};

/// A `remote_access` failure.
#[derive(Debug, thiserror::Error)]
pub enum RemoteAccessError {
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}

impl Classify for RemoteAccessError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::Db(_) => ErrorKind::Internal,
        }
    }
}

/// This instance's remote access identity (`Mydia.RemoteAccess.Config`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceConfig {
    pub id: Uuid,
    /// A UUID v4 string; what pairing QR codes carry.
    pub instance_id: String,
    pub direct_urls: Vec<String>,
    pub cert_fingerprint: Option<String>,
}

impl From<remote_access_config::Model> for InstanceConfig {
    fn from(m: remote_access_config::Model) -> Self {
        Self {
            id: m.id.0,
            instance_id: m.instance_id,
            direct_urls: m.direct_urls.map(TextArray::into_items).unwrap_or_default(),
            cert_fingerprint: m.cert_fingerprint,
        }
    }
}

/// The GraphQL `remoteAccessStatus` (`RemoteAccessResolver.status/3`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteAccessStatus {
    /// Remote access is on and the host is running.
    pub enabled: bool,
    /// The node address (iroh `EndpointAddr` JSON) once the host is ready.
    pub endpoint_addr: Option<String>,
    pub connected_peers: usize,
    /// The host is connected to an iroh relay (pairing needs it).
    pub relay_connected: bool,
}

/// The remote access service. Register one per server (`Services`).
pub struct RemoteAccess {
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    host: Arc<P2pHost>,
    /// Serializes start/stop, so the host always ends up matching the last
    /// setting seen.
    sync: tokio::sync::Mutex<()>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
    /// Counts p2p pairing guesses (`ClaimRateLimiter`, its own table):
    /// shared by claim generation, which resets it, and pairing.
    guesses: Arc<RateLimiter>,
}

impl RemoteAccess {
    pub fn new(db: Db, config: ConfigHandle, clock: Arc<dyn Clock>) -> Self {
        Self {
            db,
            config,
            host: Arc::new(P2pHost::new()),
            sync: tokio::sync::Mutex::new(()),
            supervisor: Mutex::new(None),
            guesses: Arc::new(RateLimiter::new(clock.clone())),
            clock,
        }
    }

    /// The p2p pairing guess counter.
    pub fn guesses(&self) -> &Arc<RateLimiter> {
        &self.guesses
    }

    /// The clock this service reads.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    /// The p2p host.
    pub fn host(&self) -> &Arc<P2pHost> {
        &self.host
    }

    /// Whether remote access is on: the player is on and
    /// `remote_access.enabled` is set (`Mydia.Player.RemoteAccess.enabled?/0`).
    /// Read per call.
    pub fn enabled(&self) -> bool {
        mydia_streaming::player_switch::enabled() && settings::enabled(&self.config.current())
    }

    /// The config row, or `None` before remote access was ever enabled
    /// (`get_config/0`). The oldest row wins, as the one devices know.
    pub async fn existing_config(&self) -> Result<Option<InstanceConfig>, RemoteAccessError> {
        Ok(remote_access_config::Entity::find()
            .order_by_asc(remote_access_config::Column::InsertedAt)
            .order_by_asc(remote_access_config::Column::Id)
            .limit(1)
            .one(self.db.conn())
            .await?
            .map(InstanceConfig::from))
    }

    /// The config row, created with a fresh `instance_id` when absent
    /// (`Provision.run/0`). Two first calls racing may each insert a row;
    /// both then return the oldest, which is the one kept answering.
    pub async fn config(&self) -> Result<InstanceConfig, RemoteAccessError> {
        if let Some(config) = self.existing_config().await? {
            return Ok(config);
        }
        let now = UtcSeconds::new(self.clock.now());
        remote_access_config::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            instance_id: Set(Uuid::new_v4().to_string()),
            inserted_at: Set(now),
            updated_at: Set(now),
            cert_fingerprint: Set(None),
            direct_urls: Set(Some(TextArray::new(Vec::new()))),
        }
        .insert(self.db.conn())
        .await?;
        let config = self
            .existing_config()
            .await?
            .ok_or(sea_orm::DbErr::RecordNotInserted)?;
        tracing::info!(
            "Remote access config ready, instance ID {}",
            config.instance_id
        );
        Ok(config)
    }

    /// Stores the direct URLs players may use (`update_direct_urls/3`),
    /// creating the config row when absent.
    pub async fn set_direct_urls(
        &self,
        urls: Vec<String>,
    ) -> Result<InstanceConfig, RemoteAccessError> {
        let config = self.config().await?;
        remote_access_config::ActiveModel {
            id: Set(DbUuid(config.id)),
            direct_urls: Set(Some(TextArray::new(urls))),
            updated_at: Set(UtcSeconds::new(self.clock.now())),
            ..Default::default()
        }
        .update(self.db.conn())
        .await?;
        Ok(self
            .existing_config()
            .await?
            .ok_or(sea_orm::DbErr::RecordNotFound(
                "remote_access_config".to_owned(),
            ))?)
    }

    /// The direct URLs this instance can be reached at right now
    /// (`DirectUrls.detect_all/0`). Looks up the public IP unless
    /// `PUBLIC_IP_ENABLED` is off.
    pub async fn detected_direct_urls(&self) -> Vec<String> {
        let settings = DirectUrlSettings::from_config(&self.config.current());
        direct_urls::detect_all(&Client::direct(), &settings).await
    }

    /// Remote access status: enabled only while the host runs.
    pub fn status(&self) -> RemoteAccessStatus {
        let host = self.host.snapshot();
        if self.enabled() && host.running {
            RemoteAccessStatus {
                enabled: true,
                endpoint_addr: host.node_addr,
                connected_peers: host.connected_peers,
                relay_connected: host.relay_connected,
            }
        } else {
            RemoteAccessStatus::default()
        }
    }

    /// Brings the host in line with the settings: stops it, then starts it
    /// again when remote access is on. Provisions the config row first and
    /// resolves the relay list (a network fetch, up to 3 s).
    pub async fn sync_host(&self) {
        let _guard = self.sync.lock().await;
        self.host.stop().await;
        if !self.enabled() {
            return;
        }
        if let Err(error) = self.config().await {
            // Every pairing depends on the row: no node without it.
            tracing::error!("Remote access provisioning failed: {error}");
            return;
        }
        let config = self.config.current();
        if let Err(error) = settings::relay_urls(&config) {
            tracing::error!("{error}; the p2p node is not started");
            return;
        }
        let host_settings = HostSettings::from_config(&config);
        let net = Client::direct();
        let (relay_urls, source) =
            relays::resolve_with_source(&config, &net, host_settings.data_dir()).await;
        tracing::info!(
            "P2P relay list ({}): {}",
            source.as_str(),
            relay_urls.join(", ")
        );
        match host_config(&host_settings, relay_urls) {
            Ok(host_config) => {
                self.host
                    .start(host_config, DirectUrlSettings::from_config(&config))
                    .await;
            }
            Err(error) => tracing::error!(
                "P2P keypair at {} unusable: {error}; the p2p node is not started",
                host_settings.keypair_path.display()
            ),
        }
    }

    /// Starts the host when remote access is on, and keeps it in line with
    /// later `remote_access.*` setting changes. Off the boot path.
    pub fn spawn_supervisor(self: &Arc<Self>, events: &EventBus) {
        let mut reloads = events.subscribe::<ConfigReloaded>();
        let this = self.clone();
        let task = tokio::spawn(async move {
            this.sync_host().await;
            loop {
                match reloads.recv().await {
                    Ok(reload) if reload.key.starts_with("remote_access.") => {
                        this.sync_host().await;
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(_)) => this.sync_host().await,
                    Err(RecvError::Closed) => break,
                }
            }
        });
        let previous = self
            .supervisor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(task);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// Stops following settings and shuts the host down.
    pub async fn shutdown(&self) {
        let task = self
            .supervisor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            task.abort();
        }
        let _guard = self.sync.lock().await;
        self.host.stop().await;
    }
}
