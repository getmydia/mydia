//! Cached health for plugin instances, from the guest's `check-health`
//! export (contract 1.5). Same shape as `Mydia.Plugins.InstanceHealth`: a
//! 5-minute background loop over every enabled instance of every enabled 1.5
//! plugin, with a 10-minute cache; `status_map` never performs I/O.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use serde::Serialize;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::error::{PluginError, PluginErrorType};
use crate::instances::{self, InstanceRecord};
use crate::runtime::GuestCallResult;
use crate::service::PluginsService;

/// Background instance health checks run every 5 minutes
/// (`InstanceHealth.@check_interval`).
pub const INSTANCE_HEALTH_CHECK_INTERVAL: Duration = Duration::from_mins(5);
/// Results are cached for twice the loop interval (`InstanceHealth.@cache_ttl`).
pub const INSTANCE_HEALTH_CACHE_TTL: TimeDelta = TimeDelta::minutes(10);

/// A cached instance health result (`InstanceHealth.result/0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstanceHealthResult {
    /// `ok`, `degraded`, `unauthorized`, `unreachable`, `unknown`, `disabled`
    /// or `unsupported`.
    pub status: String,
    pub message: Option<String>,
    pub action: Option<String>,
    pub checked_at: Option<DateTime<Utc>>,
}

impl InstanceHealthResult {
    pub fn unknown() -> Self {
        Self {
            status: "unknown".to_owned(),
            message: None,
            action: None,
            checked_at: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            status: "disabled".to_owned(),
            message: None,
            action: None,
            checked_at: None,
        }
    }

    pub fn unsupported() -> Self {
        Self {
            status: "unsupported".to_owned(),
            message: None,
            action: None,
            checked_at: None,
        }
    }

    fn unreachable(message: impl Into<String>, checked_at: DateTime<Utc>) -> Self {
        Self {
            status: "unreachable".to_owned(),
            message: Some(message.into()),
            action: None,
            checked_at: Some(checked_at),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedHealth {
    result: InstanceHealthResult,
    at: DateTime<Utc>,
}

/// The instance health cache and background scheduler.
#[derive(Debug, Default)]
pub(crate) struct InstanceHealthState {
    cache: Mutex<HashMap<Uuid, CachedHealth>>,
    scheduler: Mutex<Option<JoinHandle<()>>>,
}

fn normalize_health(value: &serde_json::Value, checked_at: DateTime<Utc>) -> InstanceHealthResult {
    let status = match value.get("status").and_then(serde_json::Value::as_str) {
        Some(status @ ("ok" | "degraded" | "unauthorized" | "unreachable")) => status.to_owned(),
        _ => "unreachable".to_owned(),
    };
    let action = match value.get("action") {
        Some(serde_json::Value::String(action)) if action == "reconnect" => {
            Some("reconnect".to_owned())
        }
        Some(serde_json::Value::String(action))
            if action == "confirm_endpoints" || action == "confirm-endpoints" =>
        {
            Some("confirm_endpoints".to_owned())
        }
        _ => None,
    };
    InstanceHealthResult {
        status,
        message: value
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        action,
        checked_at: Some(checked_at),
    }
}

impl PluginsService {
    fn supported_for_health(&self, slug: &str) -> bool {
        self.runtime
            .contract_version(slug)
            .is_none_or(|contract| contract.typed_exports())
    }

    fn cached_instance_health(&self, id: Uuid) -> Option<InstanceHealthResult> {
        let cache = self
            .health
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let entry = cache.get(&id)?;
        (self.clock.now() - entry.at < INSTANCE_HEALTH_CACHE_TTL).then(|| entry.result.clone())
    }

    fn cache_instance_health(&self, id: Uuid, result: &InstanceHealthResult) {
        self.health
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                id,
                CachedHealth {
                    result: result.clone(),
                    at: self.clock.now(),
                },
            );
    }

    /// `InstanceHealth.check/2`: one instance from cache unless `force`, a
    /// disabled instance answers `disabled`, and an unsupported/failing guest
    /// is cached as such.
    pub async fn check_instance_health(
        &self,
        instance_id: Uuid,
        force: bool,
    ) -> Result<InstanceHealthResult, PluginError> {
        let Some(instance) = instances::get(&self.db, instance_id).await? else {
            return Err(PluginError::not_found(format!(
                "instance {instance_id} not found"
            )));
        };
        if !instance.enabled {
            return Ok(InstanceHealthResult::disabled());
        }
        if !force && let Some(cached) = self.cached_instance_health(instance_id) {
            return Ok(cached);
        }
        let now = self.clock.now();
        let result = if self.supported_for_health(&instance.plugin_slug) {
            match self
                .invoke_check_health(&instance.plugin_slug, instance.id)
                .await
            {
                Ok(GuestCallResult::Health(health)) => normalize_health(&health, now),
                Ok(_) => InstanceHealthResult::unreachable(
                    "health check returned an unexpected result",
                    now,
                ),
                Err(error) if error.kind == PluginErrorType::Unsupported => {
                    InstanceHealthResult::unsupported()
                }
                Err(error) => InstanceHealthResult::unreachable(error.message, now),
            }
        } else {
            InstanceHealthResult::unsupported()
        };
        self.cache_instance_health(instance_id, &result);
        Ok(result)
    }

    /// `InstanceHealth.status_map/1`: instance id to cached result, never
    /// calling a guest. Disabled instances report `disabled`; cache misses
    /// and stale entries `unknown`.
    #[must_use]
    pub fn instance_health_status_map(
        &self,
        instances: &[InstanceRecord],
    ) -> HashMap<Uuid, InstanceHealthResult> {
        instances
            .iter()
            .map(|instance| {
                let result = if instance.enabled {
                    self.cached_instance_health(instance.id)
                        .unwrap_or_else(InstanceHealthResult::unknown)
                } else {
                    InstanceHealthResult::disabled()
                };
                (instance.id, result)
            })
            .collect()
    }

    async fn health_instances_to_check(&self) -> Vec<(String, Uuid)> {
        let plugins = self.registry.list();
        let mut live: HashSet<Uuid> = HashSet::new();
        for plugin in &plugins {
            if let Ok(all) = instances::list(&self.db, &plugin.slug).await {
                live.extend(all.into_iter().map(|instance| instance.id));
            }
        }
        self.health
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id, _| live.contains(id));
        let mut out = Vec::new();
        for plugin in plugins {
            if !plugin.enabled || !self.supported_for_health(&plugin.slug) {
                continue;
            }
            let Ok(enabled) = instances::list_enabled(&self.db, &plugin.slug).await else {
                continue;
            };
            for instance in enabled {
                out.push((plugin.slug.clone(), instance.id));
            }
        }
        out
    }

    /// Re-checks every enabled instance in the background
    /// (`InstanceHealth.refresh_all/0`).
    pub async fn refresh_all_instance_health(&self) {
        for (_slug, id) in self.health_instances_to_check().await {
            let service = self.clone();
            tokio::spawn(async move {
                let _ = service.check_instance_health(id, true).await;
            });
        }
    }

    /// Like [`Self::refresh_all_instance_health`] but checking sequentially and
    /// returning each result (tests).
    pub async fn refresh_all_instance_health_now(
        &self,
    ) -> Vec<(Uuid, Result<InstanceHealthResult, PluginError>)> {
        let mut out = Vec::new();
        for (_slug, id) in self.health_instances_to_check().await {
            let result = self.check_instance_health(id, true).await;
            out.push((id, result));
        }
        out
    }

    /// Starts the immediate check and the 5-minute loop
    /// (`InstanceHealth.init/1` and the boot `:perform_checks` message).
    pub fn spawn_instance_health_scheduler(self: &std::sync::Arc<Self>) {
        let mut slot = self
            .health
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let service = std::sync::Arc::clone(self);
        let handle = tokio::spawn(async move {
            service.refresh_all_instance_health().await;
            let mut interval = tokio::time::interval(INSTANCE_HEALTH_CHECK_INTERVAL);
            interval.tick().await;
            loop {
                interval.tick().await;
                service.refresh_all_instance_health().await;
            }
        });
        *slot = Some(handle);
    }

    /// Stops the background instance health checks.
    pub fn stop_instance_health_scheduler(&self) {
        if let Some(handle) = self
            .health
            .scheduler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}
