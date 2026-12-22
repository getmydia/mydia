//! `Mydia.Library.DatabaseHealthCheck`: the startup check for `media_files`
//! rows with a `relative_path` but no `library_path_id`, queueing a jittered
//! full library re-scan when the count reaches `library.auto_repair_threshold`.

use std::time::Instant;

use mydia_config::Config;
use mydia_jobs::Jobs;
use sea_orm::{ColumnTrait as _, EntityTrait as _, PaginatorTrait as _, QueryFilter as _};

use crate::entities::media_files;
use crate::scan::{jitter_seconds, trigger_full_library_scan};
use crate::settings::{AUTO_REPAIR_ENABLED, AUTO_REPAIR_THRESHOLD};
use crate::{Library, LibraryError};

/// Elixir's `@default_threshold`, used when the threshold setting cannot be
/// read.
const DEFAULT_THRESHOLD: i64 = 10;

/// The counts `Mydia.Library.DatabaseHealthCheck.detect_issues/0` returns.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HealthIssues {
    /// Files with a `relative_path` and no `library_path_id`.
    pub missing_library_path: i64,
    pub total_issues: i64,
}

impl Library {
    /// `count_files_missing_library_path/0`: media files whose `relative_path`
    /// is set while their `library_path_id` is not.
    pub async fn count_files_missing_library_path(&self) -> Result<i64, LibraryError> {
        let count = media_files::Entity::find()
            .filter(media_files::Column::RelativePath.is_not_null())
            .filter(media_files::Column::LibraryPathId.is_null())
            .count(self.db.conn())
            .await?;
        Ok(i64::try_from(count).unwrap_or(i64::MAX))
    }

    /// `detect_issues/0`: the integrity issue counts, without repairing
    /// anything.
    pub async fn detect_health_issues(&self) -> Result<HealthIssues, LibraryError> {
        let missing_library_path = self.count_files_missing_library_path().await?;
        Ok(HealthIssues {
            missing_library_path,
            total_issues: missing_library_path,
        })
    }

    /// `run/0`: when `library.auto_repair_enabled` is on, counts the issues and
    /// queues a full library re-scan, jittered by up to 30 minutes, once they
    /// reach `library.auto_repair_threshold`. Never fails the caller: errors
    /// are logged and swallowed, as Elixir's `run/0` returns `:ok` either way.
    pub async fn run_database_health_check(&self, jobs: Option<&Jobs>) {
        let start = Instant::now();
        let config = self.config();
        if config
            .as_deref()
            .and_then(|c| c.typed(&AUTO_REPAIR_ENABLED))
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
        {
            match self.detect_health_issues().await {
                Ok(issues) => {
                    self.handle_health_issues(&issues, config.as_deref(), jobs)
                        .await;
                }
                Err(error) => tracing::error!(%error, "[DatabaseHealthCheck] Failed"),
            }
        } else {
            tracing::debug!("[DatabaseHealthCheck] Auto-repair disabled, skipping health check");
        }
        tracing::debug!(
            elapsed_ms = i64::try_from(start.elapsed().as_millis()).unwrap_or(i64::MAX),
            "[DatabaseHealthCheck] Completed"
        );
    }

    /// `handle_issues/1`: warn about the issues and, at or above the threshold,
    /// queue the repair scan.
    async fn handle_health_issues(
        &self,
        issues: &HealthIssues,
        config: Option<&Config>,
        jobs: Option<&Jobs>,
    ) {
        if issues.total_issues == 0 {
            tracing::debug!("[DatabaseHealthCheck] No issues detected");
            return;
        }
        let threshold = config
            .and_then(|c| c.typed(&AUTO_REPAIR_THRESHOLD))
            .and_then(|v| v.as_i64())
            .unwrap_or(DEFAULT_THRESHOLD);
        tracing::warn!(
            missing_library_path = issues.missing_library_path,
            "[DatabaseHealthCheck] Detected issues: {} file(s) missing library path",
            issues.missing_library_path
        );
        if issues.total_issues >= threshold {
            self.queue_library_rescan(issues, jobs).await;
        } else {
            tracing::info!(
                "[DatabaseHealthCheck] Issues below threshold ({} < {}), skipping auto-repair",
                issues.total_issues,
                threshold
            );
        }
    }

    /// `queue_library_rescan/1`: this runs on every boot, so the repair scan is
    /// jittered rather than immediate.
    async fn queue_library_rescan(&self, issues: &HealthIssues, jobs: Option<&Jobs>) {
        let delay_seconds = jitter_seconds();
        tracing::info!(
            "[DatabaseHealthCheck] Queuing library re-scan to repair {} issue(s) in {}s",
            issues.total_issues,
            delay_seconds
        );
        let Some(jobs) = jobs else {
            tracing::error!("[DatabaseHealthCheck] Failed to queue library re-scan: no job engine");
            return;
        };
        match trigger_full_library_scan(jobs, Some(delay_seconds)).await {
            Ok(inserted) => tracing::info!(
                job_id = inserted.job.id,
                "[DatabaseHealthCheck] Library re-scan queued"
            ),
            Err(error) => {
                tracing::error!(%error, "[DatabaseHealthCheck] Failed to queue library re-scan");
            }
        }
    }
}
