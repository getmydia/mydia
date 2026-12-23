//! Runtime registry of active plugin descriptors (`Mydia.Plugins.Registry`).

use std::collections::HashMap;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::error::PluginError;
use crate::plugin::Plugin;

#[derive(Debug, Default)]
pub struct Registry {
    plugins: RwLock<HashMap<String, Plugin>>,
}

impl Registry {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn read(&self) -> RwLockReadGuard<'_, HashMap<String, Plugin>> {
        self.plugins
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, HashMap<String, Plugin>> {
        self.plugins
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Registers (or replaces) a descriptor under `slug`.
    pub fn register(&self, slug: &str, mut plugin: Plugin) {
        plugin.slug = slug.to_owned();
        self.write().insert(slug.to_owned(), plugin);
    }

    pub fn lookup(&self, slug: &str) -> Result<Plugin, PluginError> {
        self.read()
            .get(slug)
            .cloned()
            .ok_or_else(|| PluginError::not_found(format!("no plugin registered for slug {slug}")))
    }

    pub fn list(&self) -> Vec<Plugin> {
        self.read().values().cloned().collect()
    }

    pub fn unregister(&self, slug: &str) {
        self.write().remove(slug);
    }

    pub fn registered(&self, slug: &str) -> bool {
        self.read().contains_key(slug)
    }

    pub fn clear(&self) {
        self.write().clear();
    }
}
