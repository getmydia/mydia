//! Download client health checks and the 5-minute result cache
//! (`Mydia.Downloads.ClientHealth`).

use std::time::Instant;

use crate::clients::adapter_for;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, HealthResult};
use crate::service::{CachedHealth, Downloads, HEALTH_TTL_SECONDS};

impl Downloads {
    async fn perform_health_check(&self, config: &ClientConfig) -> HealthResult {
        let adapter = adapter_for(config.client_type);
        let adapter_config = config.adapter_config();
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
