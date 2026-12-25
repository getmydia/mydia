//! The download gauges of `GET /metrics`
//! (`Mydia.Metrics.Measurements.downloads/0` and `download_clients/0`).

use std::collections::BTreeMap;

use mydia_system::hooks::{DownloadCounts, DownloadMetricsSource};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, PaginatorTrait as _, QueryFilter as _,
};

use crate::activity::occupying;
use crate::entities::downloads::{Column, Entity};
use crate::model::HealthStatus;
use crate::service::Downloads;

/// The terminal complement of [`occupying`] for never-imported rows: the
/// download failed, or its import did with no retry left.
fn failed() -> Condition {
    Condition::all().add(Column::ImportedAt.is_null()).add(
        Condition::any()
            .add(Column::ErrorMessage.is_not_null())
            .add(
                Condition::all()
                    .add(Column::ImportFailedAt.is_not_null())
                    .add(Column::ImportNextRetryAt.is_null()),
            ),
    )
}

#[async_trait::async_trait]
impl DownloadMetricsSource for Downloads {
    async fn download_counts(&self) -> Result<DownloadCounts, String> {
        let count = async |condition: Condition| {
            Entity::find()
                .filter(condition)
                .count(self.db.conn())
                .await
                .map_err(|error| error.to_string())
        };
        Ok(DownloadCounts {
            active: count(occupying().add(Column::CompletedAt.is_null())).await?,
            failed: count(failed()).await?,
            awaiting_import: count(occupying().add(Column::CompletedAt.is_not_null())).await?,
        })
    }

    async fn clients_up(&self) -> Result<BTreeMap<String, bool>, String> {
        let error = |error: crate::error::DownloadsError| error.to_string();
        let health = self.client_health_status_map().await.map_err(error)?;
        let clients = self.list_client_configs().await.map_err(error)?;
        Ok(clients
            .into_iter()
            .filter_map(|client| match health.get(&client.id)?.status {
                HealthStatus::Healthy => Some((client.name, true)),
                HealthStatus::Unhealthy => Some((client.name, false)),
                HealthStatus::Unknown | HealthStatus::Disabled => None,
            })
            .collect())
    }
}
