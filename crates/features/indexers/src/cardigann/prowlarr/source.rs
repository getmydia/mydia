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

use super::delivery::{AnnounceChange, STOPPED};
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

    /// Runs `load`, which is [`Guest::load`] outside of tests, on a thread of
    /// its own, and removes the files of other versions after it.
    async fn load_guest(
        &self,
        path: &Path,
        load: impl FnOnce(&Path, &str) -> Result<Guest, LoadError> + Send + 'static,
    ) -> Result<Guest, DeliveryError> {
        let delivery = self.delivery()?;
        let artifact = self.artifact.clone()?;
        let path = path.to_owned();
        let changed = AnnounceChange(self.cache_changed.clone());
        let stopped = delivery.unreadable(STOPPED.to_owned());
        let guest = spawn_blocking(move || {
            let _changed = changed;
            let guest = load(&path, &artifact.sha256);
            if guest.is_ok() {
                delivery.prune();
            }
            guest.map_err(|error| match error {
                LoadError::Io(error) => delivery.unreadable(error.to_string()),
                LoadError::ChecksumMismatch => delivery.mismatch(&path),
                LoadError::Incompatible(reason) => DeliveryError::Incompatible(reason),
            })
        });
        guest.await.map_err(|_| stopped)?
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
        let guest = self.load_guest(path, Guest::load).await?;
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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure must fail it, and one panic is what it tests"
)]
mod tests {
    use std::collections::HashMap;

    use mydia_config::{LoadOptions, load};
    use mydia_core::clock::SystemClock;
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;

    use super::*;

    #[tokio::test]
    async fn a_load_that_dies_blames_the_file_it_loaded() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let root = tempfile::tempdir().unwrap();
        let mut texts = Vec::new();
        for own in [None, Some("by-hand.cwasm")] {
            let mut env = HashMap::from([(
                "MYDIA_DATA_DIR".to_owned(),
                root.path().to_str().unwrap().to_owned(),
            )]);
            env.extend(own.map(|path| (ENGINE_PATH_VAR.to_owned(), path.to_owned())));
            let opts = LoadOptions {
                config_file: root.path().join("config.yml"),
                env,
            };
            let config = load(&opts, test_db.db()).await.unwrap();
            let artifact = Artifact {
                file_name: String::new(),
                url: String::new(),
                sha256: String::new(),
            };
            let source = ProwlarrSource::new(
                Ok(artifact),
                test_db.db().clone(),
                ConfigHandle::new(config, opts),
                Arc::new(SystemClock),
            );
            let died = source.load_guest(Path::new("engine"), |_, _| panic!("secret detail"));
            texts.push(died.await.err().unwrap().to_string());
        }
        assert_eq!(
            texts,
            [
                "The file of the Prowlarr-based engine could not be read: it stopped unexpectedly.",
                "The file set in CARDIGANN_ENGINE_PATH could not be read: it stopped unexpectedly.",
            ]
        );
    }
}
