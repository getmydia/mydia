//! A shared, swappable configuration.

use std::sync::Arc;

use arc_swap::ArcSwap;
use mydia_db::Db;

use crate::{Config, ConfigError, LoadOptions, ServerConfig, load};

/// Cheap-to-clone handle to the current [`Config`], replaced on reload.
#[derive(Clone)]
pub struct ConfigHandle {
    inner: Arc<Inner>,
}

struct Inner {
    config: ArcSwap<Config>,
    opts: LoadOptions,
    /// Serializes reloads, so a slower, older read never replaces a newer one.
    reload: tokio::sync::Mutex<()>,
}

impl ConfigHandle {
    pub fn new(config: Config, opts: LoadOptions) -> Self {
        Self {
            inner: Arc::new(Inner {
                config: ArcSwap::from_pointee(config),
                opts,
                reload: tokio::sync::Mutex::new(()),
            }),
        }
    }

    pub fn current(&self) -> Arc<Config> {
        self.inner.config.load_full()
    }

    /// Re-reads every layer and swaps the result in. The kernel `server`
    /// section must still resolve; on any error the previous config stays.
    /// Reloads run one at a time.
    pub async fn reload(&self, db: &Db) -> Result<(), ConfigError> {
        let _guard = self.inner.reload.lock().await;
        let config = load(&self.inner.opts, db).await?;
        config.section::<ServerConfig>()?;
        self.inner.config.store(Arc::new(config));
        Ok(())
    }
}
