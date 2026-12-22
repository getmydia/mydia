//! Where the switcher gets Prowlarr's engine from: the published file, or one
//! the operator put in place.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use mydia_cardigann_engine::{Guest, LoadError};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_net::Client;
use mydia_net::gate::AddressPolicy;
use tokio::sync::watch;
use tokio::task::spawn_blocking;

use super::delivery::AnnounceChange;
use super::{Artifact, Delivery, DeliveryError, LoadedEngine, ProwlarrAdapter};
use crate::cardigann::engine::EngineSource;

/// A compiled engine the operator put in place, for servers that cannot reach
/// GitHub.
pub(crate) const ENGINE_PATH_VAR: &str = "CARDIGANN_ENGINE_PATH";

/// The published engine this build is pinned to.
pub struct ProwlarrSource {
    artifact: Result<Artifact, DeliveryError>,
    db: Db,
    config: ConfigHandle,
    clock: Arc<dyn Clock>,
    policy: AddressPolicy,
    cache_changed: watch::Sender<()>,
}

impl ProwlarrSource {
    pub fn new(
        artifact: Result<Artifact, DeliveryError>,
        db: Db,
        config: ConfigHandle,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            artifact,
            db,
            config,
            clock,
            policy: AddressPolicy::PublicOnly,
            cache_changed: watch::Sender::new(()),
        }
    }

    /// Lets tests reach a tracker on this machine.
    #[doc(hidden)]
    #[must_use]
    pub fn with_address_policy(mut self, policy: AddressPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Built per use, so a changed proxy applies to the next download.
    fn delivery(&self) -> Result<Delivery, DeliveryError> {
        let artifact = self.artifact.clone()?;
        let config = self.config.current();
        let offline = config.env_value(ENGINE_PATH_VAR);
        let offline = offline.filter(|path| !path.is_empty()).map(PathBuf::from);
        let dir = config.data_root().join("cardigann");
        let delivery = Delivery::new(Client::new(&config), artifact, dir, offline);
        Ok(delivery.announcing(self.cache_changed.clone()))
    }
}

#[async_trait]
impl EngineSource for ProwlarrSource {
    async fn deliver(
        &self,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError> {
        self.delivery()?.ensure(progress).await
    }

    async fn load(&self, path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError> {
        let delivery = self.delivery()?;
        let artifact = self.artifact.clone()?;
        let path = path.to_owned();
        let changed = AnnounceChange(self.cache_changed.clone());
        let guest = spawn_blocking(move || {
            let _changed = changed;
            let guest = Guest::load(&path, &artifact.sha256);
            if guest.is_ok() {
                delivery.prune();
            }
            guest.map_err(|error| match error {
                LoadError::Io(error) => DeliveryError::Read(error.to_string()),
                LoadError::ChecksumMismatch => DeliveryError::ChecksumMismatch(artifact.file_name),
                LoadError::Incompatible(reason) => DeliveryError::Incompatible(reason),
            })
        });
        let guest = guest
            .await
            .map_err(|_| DeliveryError::Read("it stopped unexpectedly".to_owned()))??;
        Ok(Arc::new(
            ProwlarrAdapter::new(
                guest,
                self.db.clone(),
                self.config.clone(),
                self.clock.clone(),
            )
            .with_address_policy(self.policy),
        ))
    }

    fn cache_bytes(&self) -> io::Result<Option<u64>> {
        // Without a pin for this platform there never was a download.
        self.delivery()
            .map_or(Ok(None), |delivery| delivery.cache_bytes())
    }

    fn cache_changes(&self) -> watch::Receiver<()> {
        self.cache_changed.subscribe()
    }

    fn delete_cache(&self) -> io::Result<()> {
        self.delivery()
            .map_or(Ok(()), |delivery| delivery.delete_cache())
    }
}
