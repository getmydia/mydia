//! A shared, swappable configuration.

use std::sync::Arc;

use arc_swap::ArcSwap;
use mydia_db::Db;

use crate::{
    Config, ConfigError, ConfigValidator, LoadOptions, ServerConfig, load_with_validators,
};

/// Cheap-to-clone handle to the current [`Config`], replaced on reload.
#[derive(Clone)]
pub struct ConfigHandle {
    inner: Arc<Inner>,
}

struct Inner {
    config: ArcSwap<Config>,
    opts: LoadOptions,
    validators: Vec<ConfigValidator>,
    /// Serializes reloads, so a slower, older read never replaces a newer one.
    reload: tokio::sync::Mutex<()>,
    writes: tokio::sync::Mutex<()>,
}

impl ConfigHandle {
    pub fn new(config: Config, opts: LoadOptions) -> Self {
        Self::new_with_validators(config, opts, Vec::new())
    }

    pub fn new_with_validators(
        config: Config,
        opts: LoadOptions,
        validators: Vec<ConfigValidator>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                config: ArcSwap::from_pointee(config),
                opts,
                validators,
                reload: tokio::sync::Mutex::new(()),
                writes: tokio::sync::Mutex::new(()),
            }),
        }
    }

    pub fn current(&self) -> Arc<Config> {
        self.inner.config.load_full()
    }

    /// Held by a settings write from before it changes a stored row until the
    /// reload that follows, and the undo when that fails, are done: an undo
    /// must not erase another write. [`reload`](Self::reload) does not take it.
    pub async fn lock_writes(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.inner.writes.lock().await
    }

    /// Re-reads every layer and swaps the result in. The kernel `server`
    /// section and every slice validator must still pass; on any error the
    /// previous config stays. The port stays the one bound at boot, which a
    /// changed YAML file does not move. Reloads run one at a time.
    pub async fn reload(&self, db: &Db) -> Result<(), ConfigError> {
        let _guard = self.inner.reload.lock().await;
        let mut config = load_with_validators(&self.inner.opts, db, &self.inner.validators).await?;
        config.section::<ServerConfig>()?;
        config.keep_boot_keys::<ServerConfig>(&self.current());
        self.inner.config.store(Arc::new(config));
        Ok(())
    }
}
