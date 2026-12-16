//! `Mydia.Jobs.PathMappingSuggestionBackfill`: computes stored path-mapping
//! suggestions for downloads that failed before suggestions were stored.

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use mydia_jobs::{Job, Outcome, Unique, UniqueStates, Worker, WorkerDef};
use sea_orm::{
    ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use serde_json::json;
use uuid::Uuid;

use crate::entities::downloads;
use super::{PATH_MAPPING_SUGGESTION_BACKFILL, RESCHEDULE_UNIQUE_STATES};
use crate::path_mapping::suggestion_attrs;
use crate::service::Downloads;

const DEFAULT_BATCH_SIZE: usize = 25;

pub struct PathMappingSuggestionBackfill {
    downloads: Downloads,
}

impl PathMappingSuggestionBackfill {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

/// `PathMappingSuggestionBackfill.pending_ids/1`.
pub async fn pending_ids(downloads: &Downloads, limit: u64) -> Result<Vec<Uuid>, crate::DownloadsError> {
    let rows = downloads::Entity::find()
        .filter(downloads::Column::ImportFailureReason.eq("path_mapping_mismatch"))
        .filter(downloads::Column::ImportFailedAt.is_not_null())
        .filter(downloads::Column::ImportReportedPath.is_not_null())
        .filter(downloads::Column::PathMappingSearchedAt.is_null())
        .order_by_asc(downloads::Column::Id)
        .limit(limit)
        .column(downloads::Column::Id)
        .all(downloads.db.conn())
        .await?;
    Ok(rows.into_iter().map(|row| row.id.0).collect())
}

/// Enqueues the one-shot backfill at boot, ignoring a unique conflict.
pub async fn enqueue_once(state: &AppState) {
    let Some(jobs) = state.services.get::<mydia_jobs::Jobs>() else {
        return;
    };
    let job = PATH_MAPPING_SUGGESTION_BACKFILL.new_job(json!({}));
    if let Err(error) = jobs.insert(job).await {
        tracing::warn!(%error, "Path-mapping suggestion backfill: failed to enqueue on boot");
    }
}

#[mydia_jobs::async_trait]
impl Worker for PathMappingSuggestionBackfill {
    fn def(&self) -> &WorkerDef {
        &PATH_MAPPING_SUGGESTION_BACKFILL
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        let ids = match pending_ids(&self.downloads, DEFAULT_BATCH_SIZE as u64).await {
            Ok(ids) => ids,
            Err(error) => return Outcome::Error(error.to_string()),
        };
        if ids.is_empty() {
            tracing::info!("Path-mapping suggestion backfill complete, no rows pending");
            return Outcome::Ok;
        }
        let roots = self.downloads.suggestion_roots();
        for id in &ids {
            let Ok(Some(row)) = self.downloads.get_download(*id).await else {
                continue;
            };
            let Some(path) = row.import_reported_path.clone() else {
                continue;
            };
            let attrs = suggestion_attrs(&path, &roots, self.downloads.now());
            let now = UtcSeconds::new(attrs.searched_at);
            let _ = downloads::Entity::update_many()
                .col_expr(
                    downloads::Column::PathMappingRemotePrefix,
                    sea_orm::sea_query::Expr::value(attrs.remote_prefix),
                )
                .col_expr(
                    downloads::Column::PathMappingLocalPrefix,
                    sea_orm::sea_query::Expr::value(attrs.local_prefix),
                )
                .col_expr(
                    downloads::Column::PathMappingSearchedAt,
                    sea_orm::sea_query::Expr::value(Some(now)),
                )
                .filter(downloads::Column::Id.eq(DbUuid(*id)))
                .filter(downloads::Column::ImportReportedPath.eq(path))
                .filter(downloads::Column::PathMappingSearchedAt.is_null())
                .exec(self.downloads.db.conn())
                .await;
        }
        let followup = PATH_MAPPING_SUGGESTION_BACKFILL
            .new_job(json!({}))
            .schedule_in(5)
            .unique(
                Unique::new()
                    .states(UniqueStates::List(RESCHEDULE_UNIQUE_STATES)),
            );
        if let Err(error) = self.downloads.jobs.insert(followup).await {
            return Outcome::Error(error.to_string());
        }
        Outcome::Ok
    }
}

