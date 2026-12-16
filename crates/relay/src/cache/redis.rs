//! `MetadataRelay.Cache.Redis` and the connection handle pairing shares.
//!
//! Values are ETF (`etf.rs`) under `metadata_relay:<key>`, stored with `SETEX`
//! in whole seconds. Elixir never sends TLS (`rediss://` only changes the
//! scheme check) or a username, so neither does this.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use redis::aio::{ConnectionManager, ConnectionManagerConfig};
use redis::{AsyncCommands, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::{CacheAdapter, CachedResponse, etf, hit_rate_pct};

pub use redis::RedisError;
pub type RedisResult<T> = Result<T, RedisError>;

const KEY_PREFIX: &str = "metadata_relay:";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(2);
/// After a failed connect, later calls fail at once for this long, so a dead
/// host costs one timeout a second instead of one per request.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(1);

/// Host, port and password of `REDIS_URL` (`Application.parse_redis_url`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedisOpts {
    pub host: String,
    pub port: u16,
    pub password: Option<String>,
}

/// `redis://` or `rediss://`, host defaulting to `localhost`, port to 6379,
/// and the password from the userinfo (`:pw@` or `user:pw@`; a lone `pw@` is
/// the password too).
#[allow(
    clippy::result_unit_err,
    reason = "Elixir's only error is :invalid_redis_url"
)]
pub fn parse_url(url: &str) -> Result<RedisOpts, ()> {
    let u = url::Url::parse(url).map_err(|_| ())?;
    if !matches!(u.scheme(), "redis" | "rediss") {
        return Err(());
    }
    let host = match u.host_str() {
        Some(h) if !h.is_empty() => h.to_owned(),
        _ => "localhost".to_owned(),
    };
    let password = u
        .password()
        .or_else(|| Some(u.username()).filter(|s| !s.is_empty()))
        .map(str::to_owned);
    Ok(RedisOpts {
        host,
        port: u.port().unwrap_or(6379),
        password,
    })
}

struct Inner {
    client: redis::Client,
    conn: Mutex<Conn>,
}

#[derive(Default)]
struct Conn {
    manager: Option<ConnectionManager>,
    failed_at: Option<Instant>,
}

/// A cloneable, lazily connected Redis connection. It exists even when the
/// server is down; each command then fails with an error the caller can fall
/// back from.
#[derive(Clone)]
pub struct RedisHandle {
    inner: Arc<Inner>,
}

impl RedisHandle {
    pub fn new(opts: &RedisOpts) -> RedisResult<Self> {
        let mut info = ConnectionAddr::Tcp(opts.host.clone(), opts.port).into_connection_info()?;
        let mut settings = RedisConnectionInfo::default();
        if let Some(pw) = &opts.password {
            settings = settings.set_password(pw);
        }
        info = info.set_redis_settings(settings);
        Ok(Self {
            inner: Arc::new(Inner {
                client: redis::Client::open(info)?,
                conn: Mutex::new(Conn::default()),
            }),
        })
    }

    #[allow(
        clippy::result_unit_err,
        reason = "mirrors parse_url: an unparsable REDIS_URL means no Redis"
    )]
    pub fn from_url(url: &str) -> Result<Self, ()> {
        Self::new(&parse_url(url)?).map_err(|_| ())
    }

    async fn conn(&self) -> RedisResult<ConnectionManager> {
        let mut c = self.inner.conn.lock().await;
        if let Some(m) = &c.manager {
            return Ok(m.clone());
        }
        if c.failed_at
            .is_some_and(|t| t.elapsed() < RETRY_AFTER_FAILURE)
        {
            return Err((redis::ErrorKind::Io, "redis is unavailable").into());
        }
        let config = ConnectionManagerConfig::new()
            .set_connection_timeout(Some(CONNECT_TIMEOUT))
            .set_response_timeout(Some(RESPONSE_TIMEOUT))
            .set_number_of_retries(0);
        let attempt = tokio::time::timeout(
            CONNECT_TIMEOUT * 2,
            ConnectionManager::new_with_config(self.inner.client.clone(), config),
        )
        .await;
        match attempt {
            Ok(Ok(m)) => {
                c.failed_at = None;
                c.manager = Some(m.clone());
                Ok(m)
            }
            Ok(Err(e)) => {
                c.failed_at = Some(Instant::now());
                Err(e)
            }
            Err(_) => {
                c.failed_at = Some(Instant::now());
                Err((redis::ErrorKind::Io, "redis connect timed out").into())
            }
        }
    }

    /// `GET key` as raw bytes; `None` when the key does not exist.
    pub async fn get_raw(&self, key: &str) -> RedisResult<Option<Vec<u8>>> {
        self.conn().await?.get(key).await
    }

    /// `SETEX key seconds value`.
    pub async fn setex_raw(&self, key: &str, seconds: u64, value: &[u8]) -> RedisResult<()> {
        self.conn().await?.set_ex(key, value, seconds).await
    }

    /// `DEL key`.
    pub async fn del(&self, key: &str) -> RedisResult<()> {
        self.conn().await?.del(key).await
    }

    pub async fn ping(&self) -> bool {
        match self.conn().await {
            Ok(mut c) => redis::cmd("PING")
                .query_async::<String>(&mut c)
                .await
                .is_ok(),
            Err(_) => false,
        }
    }
}

/// The response-cache adapter over a [`RedisHandle`].
pub struct RedisCache {
    handle: RedisHandle,
    hits: AtomicU64,
    misses: AtomicU64,
}

fn prefixed(key: &str) -> String {
    format!("{KEY_PREFIX}{key}")
}

impl RedisCache {
    pub fn new(handle: RedisHandle) -> Self {
        Self {
            handle,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
        }
    }

    pub fn handle(&self) -> &RedisHandle {
        &self.handle
    }

    /// A miss is `Ok(None)`, also for a value that does not decode (or whose
    /// status is not an HTTP status); `Err` means Redis could not answer.
    pub async fn try_get(&self, key: &str) -> RedisResult<Option<CachedResponse>> {
        let found = match self.handle.get_raw(&prefixed(key)).await {
            Ok(Some(bytes)) => etf::decode(&bytes).filter(|v| (100..=999).contains(&v.status)),
            Ok(None) => None,
            Err(e) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                return Err(e);
            }
        };
        let counter = if found.is_some() {
            &self.hits
        } else {
            &self.misses
        };
        counter.fetch_add(1, Ordering::Relaxed);
        Ok(found)
    }

    /// `SETEX` with `div(ttl_ms, 1000)` seconds, as Elixir.
    pub async fn try_put(
        &self,
        key: &str,
        value: &CachedResponse,
        ttl: Duration,
    ) -> RedisResult<()> {
        let seconds = u64::try_from(ttl.as_millis() / 1000).unwrap_or(u64::MAX);
        self.handle
            .setex_raw(&prefixed(key), seconds, &etf::encode(value))
            .await
    }

    /// `SCAN` + `DEL` over `metadata_relay:*`.
    pub async fn try_clear(&self) -> RedisResult<()> {
        let mut conn = self.handle.conn().await?;
        let pattern = prefixed("*");
        let mut cursor = "0".to_owned();
        loop {
            let (next, keys): (String, Vec<String>) = redis::cmd("SCAN")
                .arg(&cursor)
                .arg("MATCH")
                .arg(&pattern)
                .arg("COUNT")
                .arg(100)
                .query_async(&mut conn)
                .await?;
            if !keys.is_empty() {
                // A failed DEL counts as nothing deleted, as in Elixir.
                let _ = conn.del::<_, u64>(keys).await;
            }
            if next == "0" {
                return Ok(());
            }
            cursor = next;
        }
    }

    pub async fn stats_value(&self) -> Value {
        let hits = self.hits.load(Ordering::Relaxed);
        let misses = self.misses.load(Ordering::Relaxed);
        let mut stats = json!({
            "adapter": "redis",
            "connected": false,
            "hits": hits,
            "misses": misses,
            "total_requests": hits + misses,
            "hit_rate_pct": hit_rate_pct(hits, misses),
        });
        if let Ok(mut conn) = self.handle.conn().await {
            stats["connected"] = Value::Bool(true);
            if let Ok(info) = redis::cmd("INFO")
                .arg("stats")
                .query_async::<String>(&mut conn)
                .await
                && let Some(bytes) = parse_used_memory(&info)
            {
                stats["memory_bytes"] = json!(bytes);
                #[allow(clippy::cast_precision_loss, reason = "memory sizes below 2^52")]
                let mb = (bytes as f64 / 1_024_000.0 * 100.0).round() / 100.0;
                stats["memory_mb"] = json!(mb);
            }
        }
        stats
    }
}

/// Elixir's `parse_redis_info/1` reads `used_memory` from `INFO stats`.
fn parse_used_memory(info: &str) -> Option<u64> {
    info.split("\r\n").find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k != "used_memory" {
            return None;
        }
        let digits: String = v.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    })
}

#[async_trait]
impl CacheAdapter for RedisCache {
    async fn get(&self, key: &str) -> Option<CachedResponse> {
        match self.try_get(key).await {
            Ok(v) => v,
            Err(e) => {
                tracing::error!("Redis GET error: {e}");
                None
            }
        }
    }

    async fn put(&self, key: &str, value: &CachedResponse, ttl: Duration) {
        if let Err(e) = self.try_put(key, value, ttl).await {
            tracing::error!("Redis SETEX error: {e}");
        }
    }

    async fn clear(&self) {
        if let Err(e) = self.try_clear().await {
            tracing::error!("Failed to clear cache: {e}");
        }
    }

    async fn stats(&self) -> Value {
        self.stats_value().await
    }
}
