//! Where the switcher gets Prowlarr's engine from: the published file, or one
//! the operator put in place.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mydia_cardigann_engine::{Guest, InMemory, LoadError};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_net::Client;
use mydia_net::gate::AddressPolicy;
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use tokio::time::Instant;

use super::delivery::{AnnounceChange, STOPPED};
use super::{Artifact, Delivery, DeliveryError, LoadedEngine, ProwlarrAdapter};
use crate::cardigann::engine::EngineSource;

/// A compiled engine the operator put in place, for servers that cannot reach
/// GitHub.
pub(crate) const ENGINE_PATH_VAR: &str = "CARDIGANN_ENGINE_PATH";

/// How long a loaded engine may take to answer its first call. It takes well
/// under a second, on a machine with nothing else to do.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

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
            if let Ok(guest) = &guest {
                let why = guest.in_memory().map(|why| match why {
                    InMemory::NotRunnable => "the system does not let its file run where it is",
                    InMemory::WritableByOthers => "other accounts can write to its file",
                });
                if let Some(why) = why {
                    tracing::info!(
                        "Cardigann engine: {why}, so it was loaded into memory. That takes more \
                         memory than usual"
                    );
                }
                delivery.prune();
            }
            guest.map_err(|error| match error {
                LoadError::Io(error) => delivery.unreadable(error.to_string()),
                LoadError::ChecksumMismatch => delivery.mismatch(&path),
                LoadError::Incompatible(reason) => DeliveryError::Incompatible(reason),
                LoadError::NotAllowed(reason) => delivery.not_allowed(reason),
            })
        });
        guest.await.map_err(|_| stopped)?
    }

    /// [`Self::load_guest`], for a guest that also works. Without a try, one
    /// that loads but cannot start would take over and fail every search.
    async fn load_working_guest(
        &self,
        path: &Path,
        load: impl FnOnce(&Path, &str) -> Result<Guest, LoadError> + Send + 'static,
    ) -> Result<Guest, DeliveryError> {
        let guest = self.load_guest(path, load).await?;
        let checked = guest.check(Instant::now() + CHECK_TIMEOUT).await;
        checked.map_err(|error| DeliveryError::NotStarting(error.to_string()))?;
        Ok(guest)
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
        let guest = self.load_working_guest(path, Guest::load).await?;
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
    use sha2::{Digest as _, Sha256};

    use super::*;
    use crate::cardigann::prowlarr::delivery::hex;

    /// The source of a server with this value of `CARDIGANN_ENGINE_PATH`.
    async fn source(test_db: &TestDb, root: &Path, own: Option<&str>) -> ProwlarrSource {
        let mut env = HashMap::from([(
            "MYDIA_DATA_DIR".to_owned(),
            root.to_str().unwrap().to_owned(),
        )]);
        env.extend(own.map(|path| (ENGINE_PATH_VAR.to_owned(), path.to_owned())));
        let opts = LoadOptions {
            config_file: root.join("config.yml"),
            env,
        };
        let config = load(&opts, test_db.db()).await.unwrap();
        let artifact = Artifact {
            file_name: String::new(),
            url: String::new(),
            sha256: String::new(),
        };
        ProwlarrSource::new(
            Ok(artifact),
            test_db.db().clone(),
            ConfigHandle::new(config, opts),
            Arc::new(SystemClock),
        )
    }

    #[tokio::test]
    async fn a_load_that_dies_blames_the_file_it_loaded() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let root = tempfile::tempdir().unwrap();
        let mut texts = Vec::new();
        for own in [None, Some("by-hand.cwasm")] {
            let source = source(&test_db, root.path(), own).await;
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

    /// Neither the version nor the processor is at fault, and allowing it is
    /// all that is needed.
    #[tokio::test]
    async fn a_forbidden_engine_names_where_its_file_is() {
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let root = tempfile::tempdir().unwrap();
        for (own, place) in [
            (None, "Mydia's data directory"),
            (
                Some("by-hand.cwasm"),
                "the file set in CARDIGANN_ENGINE_PATH",
            ),
        ] {
            let source = source(&test_db, root.path(), own).await;
            let refused = source.load_guest(Path::new("engine"), |_, _| {
                Err(LoadError::NotAllowed("Permission denied".to_owned()))
            });
            let error = refused.await.err().unwrap();
            let text = error.to_string();
            assert!(text.contains(place), "{text}");
            assert!(!text.contains("version"), "{text}");
            assert!(!text.contains("processor"), "{text}");
            assert_eq!(error.cause(), Some("Permission denied"));
            assert!(!error.permanent());
        }
    }

    /// The file the engine's own tests load, and its checksum.
    fn compiled_engine() -> Option<(PathBuf, Artifact)> {
        let given = std::env::var_os("MYDIA_CARDIGANN_CWASM").map(PathBuf::from);
        let found = compiled_engine_of(Artifact::pinned(), given);
        let required = std::env::var("MYDIA_REQUIRE_CARDIGANN");
        assert!(
            found.is_some() || required.as_deref() != Ok("1"),
            "the compiled engine is required"
        );
        found
    }

    fn compiled_engine_of(
        pinned: Result<Artifact, DeliveryError>,
        given: Option<PathBuf>,
    ) -> Option<(PathBuf, Artifact)> {
        let file = given.or_else(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
            Some(root.join("target/cardigann").join(pinned.ok()?.file_name))
        })?;
        let sha256 = hex(&Sha256::digest(std::fs::read(&file).ok()?));
        // Where it is published plays no part in loading it.
        let artifact = Artifact {
            file_name: String::new(),
            url: String::new(),
            sha256,
        };
        Some((file, artifact))
    }

    /// These tests are skipped there, like on a machine without the file.
    #[test]
    fn a_platform_without_a_pin_has_no_compiled_engine() {
        let unpinned = || Err(DeliveryError::UnsupportedPlatform("plan9-mips".to_owned()));
        assert!(compiled_engine_of(unpinned(), None).is_none());
        // One built by hand does without the pin.
        let built = tempfile::NamedTempFile::new().unwrap();
        let found = compiled_engine_of(unpinned(), Some(built.path().to_owned()));
        assert_eq!(found.unwrap().0, built.path());
    }

    #[tokio::test]
    async fn an_engine_that_does_not_start_is_not_handed_out() {
        let Some((file, artifact)) = compiled_engine() else {
            return;
        };
        let test_db = TestDb::migrated(Backend::Sqlite).await;
        let root = tempfile::tempdir().unwrap();
        let mut source = source(&test_db, root.path(), None).await;
        source.artifact = Ok(artifact);
        source.load_working_guest(&file, Guest::load).await.unwrap();

        // Too little memory for .NET to start in.
        let starved = |path: &Path, sha256: &str| {
            Guest::load(path, sha256).map(|guest| guest.with_memory_limit(1024 * 1024))
        };
        let error = source.load_working_guest(&file, starved).await;
        let error = error.err().unwrap();
        assert_eq!(
            error.to_string(),
            "The Prowlarr-based engine was loaded, but it did not start."
        );
        assert!(!error.permanent());
        assert_eq!(
            error.cause(),
            Some("the engine needed more memory than it is allowed")
        );
    }
}
