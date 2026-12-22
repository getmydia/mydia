//! `Mydia.Metadata.Cache`: an in-memory TTL cache of successful relay
//! answers. Only `Ok` values are stored, so a failure is retried on the next
//! call. Expired entries are dropped when read, and swept whenever the
//! table grows past [`SWEEP_AT`] entries (Elixir sweeps every 10 minutes).

use std::any::Any;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::clock::Clock;

const SWEEP_AT: usize = 4096;

type Entry = (Arc<dyn Any + Send + Sync>, DateTime<Utc>);

/// A shared TTL cache keyed by Elixir's cache key strings.
#[derive(Clone)]
pub struct Cache {
    clock: Arc<dyn Clock>,
    entries: Arc<Mutex<HashMap<String, Entry>>>,
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache").finish_non_exhaustive()
    }
}

impl Cache {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            entries: Arc::default(),
        }
    }

    /// The live value under `key`, when it holds a `T`.
    pub fn get<T: Clone + Send + Sync + 'static>(&self, key: &str) -> Option<T> {
        let now = self.clock.now();
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        match entries.get(key) {
            Some((value, expires)) if now < *expires => value.downcast_ref::<T>().cloned(),
            Some(_) => {
                entries.remove(key);
                None
            }
            None => None,
        }
    }

    pub fn put<T: Send + Sync + 'static>(&self, key: String, value: T, ttl: TimeDelta) {
        let now = self.clock.now();
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        if entries.len() >= SWEEP_AT {
            entries.retain(|_, (_, expires)| now < *expires);
        }
        entries.insert(key, (Arc::new(value), now + ttl));
    }

    /// `Cache.fetch/3`: the cached value, else `compute`'s, stored when `Ok`.
    pub async fn fetch<T, E, F>(&self, key: String, ttl: TimeDelta, compute: F) -> Result<T, E>
    where
        T: Clone + Send + Sync + 'static,
        F: Future<Output = Result<T, E>>,
    {
        if let Some(hit) = self.get::<T>(&key) {
            return Ok(hit);
        }
        let value = compute.await?;
        self.put(key, value.clone(), ttl);
        Ok(value)
    }

    /// `Cache.delete/1`.
    pub fn delete(&self, key: &str) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(key);
    }

    /// `Cache.clear/0`.
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// `Mydia.Metadata.ProviderIDRegistry`: the media type each provider id was
/// last fetched or listed as, so a TMDB fetch that guesses "movie" for a
/// known show is refused instead of sent.
#[derive(Debug, Clone, Default)]
pub struct IdRegistry(Arc<Mutex<HashMap<(crate::Provider, i64), crate::MediaKind>>>);

impl IdRegistry {
    pub fn record(&self, provider: crate::Provider, id: i64, kind: crate::MediaKind) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((provider, id), kind);
    }

    /// The known type when it differs from `kind`.
    pub fn mismatch(
        &self,
        provider: crate::Provider,
        id: i64,
        kind: crate::MediaKind,
    ) -> Option<crate::MediaKind> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(provider, id))
            .copied()
            .filter(|known| *known != kind)
    }
}
