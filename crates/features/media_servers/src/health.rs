//! Media server health checks with a 5-minute cache
//! (`Mydia.MediaServer.Health`).
//!
//! Results are cached for 5 minutes; background checks run every 5 minutes
//! for all enabled servers; `force` bypasses the cache ("Test connection").
//! `status_map` never performs I/O and reports a disabled server as
//! `disabled` and an unchecked one as `unknown`.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::UtcSeconds;
use mydia_events::EventBus;
use mydia_jobs::Jobs;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use crate::client::Jellyfin;
use crate::config::ServerConfig;
use crate::error::MediaServersError;
use crate::service::MediaServers;

/// Results are cached for 5 minutes (`@cache_ttl`).
pub const CACHE_TTL: i64 = 300;
/// Background checks run every 5 minutes (`@check_interval`).
pub const CHECK_INTERVAL: Duration = Duration::from_mins(5);

/// A health check result as the admin page shows it (`Mydia.Health.health_result`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HealthView {
    /// `healthy`, `unhealthy`, `unknown` or `disabled`.
    pub status: String,
    pub checked_at: Option<DateTime<Utc>>,
    #[schema(value_type = Object)]
    pub details: Value,
    pub error: Option<String>,
}

impl HealthView {
    fn healthy(now: DateTime<Utc>) -> Self {
        Self {
            status: "healthy".to_owned(),
            checked_at: Some(now),
            details: json!({}),
            error: None,
        }
    }

    fn unhealthy(now: DateTime<Utc>, error: String) -> Self {
        Self {
            status: "unhealthy".to_owned(),
            checked_at: Some(now),
            details: json!({}),
            error: Some(error),
        }
    }

    pub fn unknown() -> Self {
        Self {
            status: "unknown".to_owned(),
            checked_at: None,
            details: json!({}),
            error: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            status: "disabled".to_owned(),
            checked_at: None,
            details: json!({}),
            error: None,
        }
    }
}

/// Probe one config without caching (`Client.Jellyfin.test_connection`).
pub async fn probe(
    config: &ServerConfig,
    now: DateTime<Utc>,
) -> Result<HealthView, MediaServersError> {
    match config.server_type.as_str() {
        "jellyfin" => match Jellyfin::direct().test_connection(config).await {
            Ok(()) => Ok(HealthView::healthy(now)),
            Err(err) => Ok(HealthView::unhealthy(now, err.to_string())),
        },
        other => Err(MediaServersError::UnsupportedProvider(other.to_owned())),
    }
}

struct CachedHealth {
    result: HealthView,
    at: DateTime<Utc>,
}

/// The health cache and background checker for this server. Registered in
/// `Services`; `start` spawns the checker and `stop` aborts it.
pub struct MediaServersHealth {
    servers: MediaServers,
    clock: Arc<dyn Clock>,
    cache: RwLock<HashMap<String, CachedHealth>>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for MediaServersHealth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MediaServersHealth").finish_non_exhaustive()
    }
}

impl MediaServersHealth {
    pub fn new(db: Db, config: ConfigHandle, events: EventBus, clock: Arc<dyn Clock>) -> Self {
        let jobs = Arc::new(Jobs::new(db.clone(), clock.clone()));
        Self {
            servers: MediaServers::new(db, config, events, clock.clone(), jobs),
            clock,
            cache: RwLock::new(HashMap::new()),
            scheduler: Mutex::new(None),
        }
    }

    /// Checks one server, using the cache unless `force` is set.
    pub async fn check_health(
        &self,
        config_id: &str,
        force: bool,
    ) -> Result<HealthView, MediaServersError> {
        if !force && let Some(cached) = self.cached(config_id) {
            return Ok(cached);
        }
        let config = self.servers.get_config(config_id).await?;
        let now = UtcSeconds::new(self.clock.now()).get();
        let result = probe(&config, now).await?;
        self.cache_result(config_id, &result);
        Ok(result)
    }

    /// Config id -> health result, reading the cache only. A disabled server
    /// reports `disabled`; an unchecked or stale enabled one reports `unknown`.
    pub fn status_map(&self, configs: &[ServerConfig]) -> BTreeMap<String, HealthView> {
        configs
            .iter()
            .map(|config| {
                let result = if config.enabled {
                    self.cached(&config.id).unwrap_or_else(HealthView::unknown)
                } else {
                    HealthView::disabled()
                };
                (config.id.clone(), result)
            })
            .collect()
    }

    /// Checks every enabled server in the background (`refresh_all/0`).
    pub fn refresh_all(self: &Arc<Self>) {
        if tokio::runtime::Handle::try_current().is_ok() {
            let this = Arc::clone(self);
            drop(tokio::spawn(async move {
                if let Ok(configs) = this.servers.list_configs().await {
                    for config in configs.into_iter().filter(|c| c.enabled) {
                        let this = Arc::clone(&this);
                        let id = config.id;
                        drop(tokio::spawn(async move {
                            let _ = this.check_health(&id, true).await;
                        }));
                    }
                }
            }));
        }
    }

    /// Performs all checks now, sequentially (for tests).
    pub async fn refresh_all_now(&self) -> Vec<Result<HealthView, MediaServersError>> {
        let mut out = Vec::new();
        let configs = match self.servers.list_configs().await {
            Ok(configs) => configs,
            Err(err) => return vec![Err(err)],
        };
        for config in configs.into_iter().filter(|c| c.enabled) {
            out.push(self.check_health(&config.id, true).await);
        }
        out
    }

    /// Starts the immediate check and the 5-minute loop
    /// (`MediaServer.Health.init/1`).
    pub fn spawn_scheduler(self: &Arc<Self>) {
        let this = Arc::clone(self);
        let task = tokio::spawn(async move {
            this.refresh_all();
            let mut interval = tokio::time::interval(CHECK_INTERVAL);
            interval.tick().await;
            loop {
                interval.tick().await;
                this.refresh_all();
            }
        });
        let previous = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(task);
        if let Some(previous) = previous {
            previous.abort();
        }
    }

    /// Stops the background checker.
    pub fn stop(&self) {
        if let Some(task) = self
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }

    fn cached(&self, config_id: &str) -> Option<HealthView> {
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        let entry = cache.get(config_id)?;
        let age = self.clock.now() - entry.at;
        (age < ChronoDuration::seconds(CACHE_TTL)).then(|| entry.result.clone())
    }

    fn cache_result(&self, config_id: &str, result: &HealthView) {
        self.cache
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                config_id.to_owned(),
                CachedHealth {
                    result: result.clone(),
                    at: self.clock.now(),
                },
            );
    }
}
