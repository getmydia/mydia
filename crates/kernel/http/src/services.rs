//! Typed service registry: slices offer implementations of kernel-level
//! traits (`Arc<dyn Trait>`) to each other without depending on each other.

use std::any::{Any, TypeId, type_name};
use std::collections::HashMap;
use std::sync::Arc;

type Map = HashMap<TypeId, Box<dyn Any + Send + Sync>>;

/// Collects services while features run `provide`.
#[derive(Default)]
pub struct ServicesBuilder {
    map: Map,
}

impl ServicesBuilder {
    /// Registers the service for `T`. Each type may be provided once; a
    /// second registration is refused and the first one kept.
    pub fn insert<T: ?Sized + Send + Sync + 'static>(
        &mut self,
        service: Arc<T>,
    ) -> Result<(), String> {
        let key = TypeId::of::<T>();
        if self.map.contains_key(&key) {
            return Err(format!(
                "service `{}` is already provided",
                type_name::<T>()
            ));
        }
        self.map.insert(key, Box::new(service));
        Ok(())
    }

    pub fn build(self) -> Services {
        Services {
            map: Arc::new(self.map),
        }
    }
}

/// The frozen registry, shared through `AppState`.
#[derive(Clone, Default)]
pub struct Services {
    map: Arc<Map>,
}

impl Services {
    /// The service registered for `T`, if any feature provided one.
    pub fn get<T: ?Sized + Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.map
            .get(&TypeId::of::<T>())
            .and_then(|b| b.downcast_ref::<Arc<T>>())
            .cloned()
    }
}

impl std::fmt::Debug for Services {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Services")
            .field("len", &self.map.len())
            .finish()
    }
}
