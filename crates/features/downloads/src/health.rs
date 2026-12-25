//! Download client health checks and the 5-minute result cache
//! (`Mydia.Downloads.ClientHealth`).

use std::time::{Duration, Instant};

use crate::built_in::status::DiskState;
use crate::clients::adapter_for;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, HealthResult, HealthStatus};
use crate::service::{CachedHealth, Downloads, HEALTH_TTL_SECONDS};

/// Background client health checks run every 2 minutes
/// (`ClientHealth.@check_interval`).
pub const CLIENT_HEALTH_CHECK_INTERVAL: Duration = Duration::from_mins(2);

impl Downloads {
    /// Starts the immediate boot check and the 2-minute loop
    /// (`ClientHealth` init plus the boot `refresh_all_clients/0`).
    pub fn spawn_health_scheduler(&self) {
        let mut slot = self
            .health_scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return;
        }
        let service = self.clone();
        let handle = tokio::spawn(async move {
            let _ = service.refresh_all_client_health();
            let mut interval = tokio::time::interval(CLIENT_HEALTH_CHECK_INTERVAL);
            interval.tick().await;
            loop {
                interval.tick().await;
                let _ = service.refresh_all_client_health();
            }
        });
        *slot = Some(handle);
    }

    /// Stops the background client health checks.
    pub fn stop_health_scheduler(&self) {
        if let Some(handle) = self
            .health_scheduler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }

    pub(crate) async fn perform_health_check(&self, config: &ClientConfig) -> HealthResult {
        let adapter = adapter_for(config.client_type);
        let adapter_config = self.adapter_config(config);
        match adapter.test_connection(&adapter_config).await {
            Ok(info) => HealthResult::healthy(&info),
            Err(error) => HealthResult::unhealthy(error.message()),
        }
    }

    fn cached_health(&self, id: &str) -> Option<HealthResult> {
        let cache = self
            .health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = cache.get(id)?;
        if entry.at.elapsed().as_secs() < HEALTH_TTL_SECONDS {
            Some(entry.result.clone())
        } else {
            None
        }
    }

    fn cache_health(&self, id: &str, result: &HealthResult) {
        self.health
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                id.to_owned(),
                CachedHealth {
                    result: result.clone(),
                    at: Instant::now(),
                },
            );
    }

    /// `ClientHealth.check_health/2`: cached unless `force`, and `NotFound`
    /// for unknown ids.
    pub async fn check_client_health(
        &self,
        id: &str,
        force: bool,
    ) -> Result<HealthResult, DownloadsError> {
        let config = self.get_client_config(id).await?;
        if !force && let Some(cached) = self.cached_health(id) {
            return Ok(cached);
        }
        let result = self.perform_health_check(&config).await;
        self.cache_health(&config.id, &result);
        Ok(result)
    }

    /// `ClientHealth.check_all_clients/0`: one result per configured client,
    /// in list order.
    pub async fn check_all_client_health(
        &self,
    ) -> Result<Vec<(ClientConfig, HealthResult)>, DownloadsError> {
        let configs = self.list_client_configs().await?;
        let mut results = Vec::with_capacity(configs.len());
        for config in configs {
            let result = match self.check_client_health(&config.id, false).await {
                Ok(result) => result,
                Err(_) => HealthResult::unhealthy("Health check failed"),
            };
            results.push((config, result));
        }
        Ok(results)
    }

    /// `ClientHealth.status_map/1`: cache only, never performs I/O. Disabled
    /// clients report `disabled`, cache misses `unknown`.
    pub async fn client_health_status_map(
        &self,
    ) -> Result<std::collections::HashMap<String, HealthResult>, DownloadsError> {
        let configs = self.list_client_configs().await?;
        let mut map = std::collections::HashMap::new();
        for config in configs {
            let result = if config.enabled {
                self.cached_health(&config.id)
                    .unwrap_or_else(HealthResult::unknown)
            } else {
                HealthResult::disabled()
            };
            map.insert(config.id, result);
        }
        Ok(map)
    }

    /// `ClientHealth.refresh_all_clients/0`: kicks off fresh checks for every
    /// enabled client in the background and returns immediately (the route
    /// answers 202).
    pub fn refresh_all_client_health(&self) -> Result<(), DownloadsError> {
        let service = self.clone();
        tokio::spawn(async move {
            let Ok(configs) = service.list_client_configs().await else {
                return;
            };
            for config in configs.into_iter().filter(|c| c.enabled) {
                let result = service.perform_health_check(&config).await;
                service.cache_health(&config.id, &result);
            }
        });
        Ok(())
    }
}

#[async_trait::async_trait]
impl mydia_system::hooks::DownloadClientHealthSource for Downloads {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        let map = self
            .client_health_status_map()
            .await
            .map_err(|error| error.to_string())?;
        Ok(map
            .into_values()
            .map(|health| {
                match health.status {
                    HealthStatus::Healthy => "healthy",
                    HealthStatus::Unhealthy => "unhealthy",
                    HealthStatus::Unknown => "unknown",
                    HealthStatus::Disabled => "disabled",
                }
                .to_owned()
            })
            .collect())
    }
}

#[async_trait::async_trait]
impl mydia_system::hooks::BuiltInHealthSource for Downloads {
    async fn observations(&self) -> Result<mydia_system::hooks::BuiltInObservations, String> {
        let Some(status) = self.built_in.status() else {
            return Ok(mydia_system::hooks::BuiltInObservations::default());
        };
        let blocked =
            self.built_in
                .blocking_reason()
                .map(|reason| mydia_system::health::Observation {
                    immediate: reason.is_preflight(),
                    ..mydia_system::health::Observation::new(
                        "Downloads stopped: the built-in client is blocked",
                        Some(reason.describe()),
                        "/admin/clients",
                    )
                });
        let low_disk = match &status.disk {
            DiskState::Ok => None,
            DiskState::Low { free, reserve } => Some(mydia_system::health::Observation::new(
                "Downloads paused: low disk space",
                Some(format!(
                    "Free space is {free}, below the {reserve} reserve. Downloads are paused."
                )),
                "/admin/clients",
            )),
        };
        let only_client = self
            .list_client_configs()
            .await
            .map_err(|error| error.to_string())?
            .iter()
            .filter(|client| client.enabled)
            .all(ClientConfig::is_managed);
        Ok(mydia_system::hooks::BuiltInObservations {
            blocked,
            low_disk,
            blocked_by_vpn: self.built_in.vpn_blocking_reason().is_some(),
            only_client,
        })
    }
}
