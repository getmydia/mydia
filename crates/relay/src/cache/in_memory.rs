//! `MetadataRelay.Cache.InMemory`: TTL plus an oldest-first size limit.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{CacheAdapter, CachedResponse, hit_rate_pct};

pub const DEFAULT_MAX_ENTRIES: usize = 20_000;
/// How often the Elixir adapter sweeps expired entries.
pub const CLEANUP_INTERVAL: Duration = Duration::from_mins(15);

struct Entry {
    value: CachedResponse,
    expires_at: Instant,
    seq: u64,
}

#[derive(Default)]
struct Inner {
    entries: HashMap<String, Entry>,
    /// Insertion order: the first key is the oldest live entry.
    order: BTreeMap<u64, String>,
    next_seq: u64,
}

impl Inner {
    fn remove(&mut self, key: &str) {
        if let Some(e) = self.entries.remove(key) {
            self.order.remove(&e.seq);
        }
    }

    fn evict_oldest(&mut self) {
        if let Some((_, key)) = self.order.pop_first() {
            self.entries.remove(&key);
        }
    }
}

pub struct InMemory {
    inner: Mutex<Inner>,
    max_entries: usize,
    hits: AtomicU64,
    misses: AtomicU64,
}

impl Default for InMemory {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemory {
    pub fn new() -> Self {
        Self::with_max_entries(DEFAULT_MAX_ENTRIES)
    }

    /// The Elixir `:cache_max_entries` override, for tests.
    pub fn with_max_entries(max_entries: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            max_entries,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get_sync(&self, key: &str) -> Option<CachedResponse> {
        let mut inner = self.lock();
        match inner.entries.get(key) {
            Some(e) if Instant::now() < e.expires_at => {
                let v = e.value.clone();
                drop(inner);
                self.hits.fetch_add(1, Ordering::Relaxed);
                Some(v)
            }
            Some(_) => {
                inner.remove(key);
                drop(inner);
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
            None => {
                drop(inner);
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    pub fn put_sync(&self, key: &str, value: &CachedResponse, ttl: Duration) {
        let mut inner = self.lock();
        // An update drops its old place in the order first. Only a new key
        // grows the table, so only a new key can push it over the limit.
        let replacing = inner.entries.contains_key(key);
        inner.remove(key);
        if !replacing && inner.entries.len() >= self.max_entries {
            inner.evict_oldest();
        }
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.order.insert(seq, key.to_owned());
        inner.entries.insert(
            key.to_owned(),
            Entry {
                value: value.clone(),
                expires_at: Instant::now() + ttl,
                seq,
            },
        );
    }

    /// The periodic sweep (every [`CLEANUP_INTERVAL`] in Elixir).
    pub fn cleanup_expired(&self) {
        let now = Instant::now();
        let mut inner = self.lock();
        let expired: Vec<String> = inner
            .entries
            .iter()
            .filter(|(_, e)| e.expires_at < now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in expired {
            inner.remove(&k);
        }
    }

    pub fn clear_sync(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.order.clear();
        drop(inner);
        self.hits.store(0, Ordering::Relaxed);
        self.misses.store(0, Ordering::Relaxed);
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "sizes and counters far below 2^52"
    )]
    pub fn stats_sync(&self) -> Value {
        let (size, memory_bytes) = {
            let inner = self.lock();
            let bytes: usize = inner
                .entries
                .iter()
                .map(|(k, e)| {
                    k.len()
                        + e.value.body.len()
                        + e.value
                            .headers
                            .iter()
                            .map(|(a, b)| a.len() + b.len())
                            .sum::<usize>()
                })
                .sum();
            (inner.entries.len(), bytes)
        };
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let round = |x: f64, places: i32| {
            let m = 10f64.powi(places);
            (x * m).round() / m
        };
        json!({
            "adapter": "in_memory",
            "size": size,
            "max_entries": self.max_entries,
            "memory_mb": round(memory_bytes as f64 / 1_024_000.0, 2),
            "memory_bytes": memory_bytes,
            "utilization_pct": round(size as f64 / self.max_entries as f64 * 100.0, 1),
            "hits": hits,
            "misses": misses,
            "total_requests": hits + misses,
            "hit_rate_pct": hit_rate_pct(hits, misses),
        })
    }
}

#[async_trait]
impl CacheAdapter for InMemory {
    async fn get(&self, key: &str) -> Option<CachedResponse> {
        self.get_sync(key)
    }

    async fn put(&self, key: &str, value: &CachedResponse, ttl: Duration) {
        self.put_sync(key, value, ttl);
    }

    async fn clear(&self) {
        self.clear_sync();
    }

    async fn stats(&self) -> Value {
        self.stats_sync()
    }
}
