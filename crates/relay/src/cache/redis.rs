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
use std::sync::Mutex;

use super::{CacheAdapter, CachedResponse, etf, hit_rate_pct};

pub use redis::RedisError;
pub type RedisResult<T> = Result<T, RedisError>;

const KEY_PREFIX: &str = "metadata_relay:";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long a caller waits for a new connection. The attempt itself goes on
/// in the background (up to [`CONNECT_TIMEOUT`]) and is kept if it succeeds.
const CONNECT_WAIT: Duration = Duration::from_millis(500);
/// Each command's own bound: a hung or vanished server costs a request this
/// much once, then the breaker below skips Redis altogether.
pub const COMMAND_TIMEOUT: Duration = Duration::from_millis(250);
/// After a failed connect or a command that failed for a connection reason
/// (I/O error, timeout), every call fails at once for this long, so callers
/// fall back to memory without waiting. Elixir's Redix fails fast too while
/// disconnected.
pub const BREAKER_OPEN_FOR: Duration = Duration::from_secs(2);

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
#[expect(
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
    /// Never held across an `.await`: a connect runs in its own task and
    /// other callers see `connecting` and fail fast.
    conn: Mutex<Conn>,
}

#[derive(Default)]
struct Conn {
    manager: Option<ConnectionManager>,
    connecting: bool,
    /// The breaker: Redis is skipped until this instant.
    open_until: Option<Instant>,
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, Conn> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn trip(&self) {
        self.lock().open_until = Some(Instant::now() + BREAKER_OPEN_FOR);
    }
}

fn unavailable(msg: &'static str) -> RedisError {
    (redis::ErrorKind::Io, msg).into()
}

/// An error that says nothing about the connection (a server error reply
/// such as `WRONGTYPE`) leaves the breaker closed; anything else trips it.
fn is_connection_error(e: &RedisError) -> bool {
    !matches!(e.kind(), redis::ErrorKind::Server(_))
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

    #[expect(
        clippy::result_unit_err,
        reason = "mirrors parse_url: an unparsable REDIS_URL means no Redis"
    )]
    pub fn from_url(url: &str) -> Result<Self, ()> {
        Self::new(&parse_url(url)?).map_err(|_| ())
    }

    /// The shared connection, or an immediate error while the breaker is
    /// open or another caller is connecting.
    async fn conn(&self) -> RedisResult<ConnectionManager> {
        {
            let mut c = self.inner.lock();
            if c.open_until.is_some_and(|t| Instant::now() < t) {
                return Err(unavailable("redis is unavailable"));
            }
            if let Some(m) = &c.manager {
                return Ok(m.clone());
            }
            if c.connecting {
                return Err(unavailable("redis is connecting"));
            }
            c.connecting = true;
        }
        // The attempt runs in its own task, so a caller that gives up (or is
        // cancelled) never leaves `connecting` set.
        let inner = self.inner.clone();
        let attempt = tokio::spawn(async move {
            let config = ConnectionManagerConfig::new()
                .set_connection_timeout(Some(CONNECT_TIMEOUT))
                .set_response_timeout(Some(RESPONSE_TIMEOUT))
                .set_number_of_retries(0);
            let result = tokio::time::timeout(
                CONNECT_TIMEOUT * 2,
                ConnectionManager::new_with_config(inner.client.clone(), config),
            )
            .await
            .unwrap_or_else(|_| Err(unavailable("redis connect timed out")));
            let mut c = inner.lock();
            c.connecting = false;
            match &result {
                Ok(m) => {
                    c.open_until = None;
                    c.manager = Some(m.clone());
                }
                Err(_) => c.open_until = Some(Instant::now() + BREAKER_OPEN_FOR),
            }
            result
        });
        match tokio::time::timeout(CONNECT_WAIT, attempt).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(unavailable("redis connect failed")),
            Err(_) => Err(unavailable("redis connect is slow")),
        }
    }

    /// Runs one command under [`COMMAND_TIMEOUT`], tripping the breaker when
    /// it fails for a connection reason.
    async fn run<T, F, Fut>(&self, f: F) -> RedisResult<T>
    where
        F: FnOnce(ConnectionManager) -> Fut,
        Fut: Future<Output = RedisResult<T>>,
    {
        let conn = self.conn().await?;
        self.bounded(f(conn)).await
    }

    async fn bounded<T>(&self, fut: impl Future<Output = RedisResult<T>>) -> RedisResult<T> {
        match tokio::time::timeout(COMMAND_TIMEOUT, fut).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => {
                if is_connection_error(&e) {
                    self.inner.trip();
                }
                Err(e)
            }
            Err(_) => {
                self.inner.trip();
                Err(unavailable("redis command timed out"))
            }
        }
    }

    /// `GET key` as raw bytes; `None` when the key does not exist.
    pub async fn get_raw(&self, key: &str) -> RedisResult<Option<Vec<u8>>> {
        self.run(|mut c| async move { c.get(key).await }).await
    }

    /// `SETEX key seconds value`.
    pub async fn setex_raw(&self, key: &str, seconds: u64, value: &[u8]) -> RedisResult<()> {
        self.run(|mut c| async move { c.set_ex(key, value, seconds).await })
            .await
    }

    /// `DEL key`.
    pub async fn del(&self, key: &str) -> RedisResult<()> {
        self.run(|mut c| async move { c.del(key).await }).await
    }

    pub async fn ping(&self) -> bool {
        self.run(|mut c| async move { redis::cmd("PING").query_async::<String>(&mut c).await })
            .await
            .is_ok()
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
            let (next, keys): (String, Vec<String>) = self
                .handle
                .bounded(
                    redis::cmd("SCAN")
                        .arg(&cursor)
                        .arg("MATCH")
                        .arg(&pattern)
                        .arg("COUNT")
                        .arg(100)
                        .query_async(&mut conn),
                )
                .await?;
            if !keys.is_empty() {
                // A failed DEL counts as nothing deleted, as in Elixir.
                let _ = self.handle.bounded(conn.del::<_, u64>(keys)).await;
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
            if let Ok(info) = self
                .handle
                .bounded(
                    redis::cmd("INFO")
                        .arg("stats")
                        .query_async::<String>(&mut conn),
                )
                .await
                && let Some(bytes) = parse_used_memory(&info)
            {
                stats["memory_bytes"] = json!(bytes);
                #[expect(clippy::cast_precision_loss, reason = "memory sizes below 2^52")]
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
