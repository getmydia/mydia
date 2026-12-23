//! Response cache: the `Cache` facade over the Redis adapter (when `REDIS_URL`
//! is set) and the in-memory adapter, which also takes over whenever Redis
//! cannot answer.

pub mod etf;
pub mod in_memory;
pub mod layer;
pub mod redis;
pub mod settling;
pub mod ttl;

use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use serde_json::Value;

pub use in_memory::InMemory;
pub use redis::{RedisCache, RedisHandle};

/// The term `Cache.Redis` stores: `%{status, headers, body, ttl_ms, stored_at_ms}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedResponse {
    pub status: u32,
    pub headers: Vec<(Vec<u8>, Vec<u8>)>,
    pub body: Bytes,
    pub ttl_ms: u64,
    pub stored_at_ms: i64,
}

#[async_trait]
pub trait CacheAdapter: Send + Sync {
    async fn get(&self, key: &str) -> Option<CachedResponse>;
    async fn put(&self, key: &str, value: &CachedResponse, ttl: Duration);
    async fn clear(&self);
    async fn stats(&self) -> Value;
}

/// `Float.round(hits / total * 100, 1)`, or `0.0` with no requests.
#[expect(clippy::cast_precision_loss, reason = "counters far below 2^52")]
pub(crate) fn hit_rate_pct(hits: u64, misses: u64) -> f64 {
    let total = hits + misses;
    if total == 0 {
        return 0.0;
    }
    (hits as f64 / total as f64 * 1000.0).round() / 10.0
}

pub struct Cache {
    primary: Option<RedisCache>,
    memory: InMemory,
}

impl Cache {
    pub fn new(primary: Option<RedisHandle>) -> Cache {
        Self::with_memory(primary, InMemory::new())
    }

    /// As [`Cache::new`] with a chosen in-memory size limit (tests).
    pub fn with_memory(primary: Option<RedisHandle>, memory: InMemory) -> Cache {
        Cache {
            primary: primary.map(RedisCache::new),
            memory,
        }
    }

    /// `"<METHOD>:<path>:<query_string>"`.
    pub fn build_key(method: &str, path: &str, query: &str) -> String {
        format!("{method}:{path}:{query}")
    }

    pub async fn get(&self, key: &str) -> Option<CachedResponse> {
        if let Some(redis) = &self.primary {
            match redis.try_get(key).await {
                Ok(v) => return v,
                Err(e) => tracing::warn!("Redis cache unavailable, using memory: {e}"),
            }
        }
        self.memory.get_sync(key)
    }

    /// `None` stores with [`ttl::auto_ttl`] of the key.
    pub async fn put(&self, key: &str, value: &CachedResponse, ttl: Option<Duration>) {
        let ttl = ttl.unwrap_or_else(|| ttl::auto_ttl(key));
        if let Some(redis) = &self.primary {
            match redis.try_put(key, value, ttl).await {
                Ok(()) => return,
                Err(e) => tracing::warn!("Redis cache unavailable, using memory: {e}"),
            }
        }
        self.memory.put_sync(key, value, ttl);
    }

    /// Clears Redis (when configured) and the in-memory adapter.
    pub async fn clear(&self) {
        if let Some(redis) = &self.primary
            && let Err(e) = redis.try_clear().await
        {
            tracing::warn!("Redis cache clear failed: {e}");
        }
        self.memory.clear_sync();
    }

    pub async fn stats(&self) -> Value {
        match &self.primary {
            Some(redis) => redis.stats_value().await,
            None => self.memory.stats_sync(),
        }
    }

    /// The periodic sweep of the in-memory adapter (`InMemory::CLEANUP_INTERVAL`).
    pub fn cleanup_expired(&self) {
        self.memory.cleanup_expired();
    }
}
