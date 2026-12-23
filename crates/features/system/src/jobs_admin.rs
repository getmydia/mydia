//! Admin Jobs API (`MydiaWeb.JobsLive.Index` / `Mydia.Jobs`) over `oban_jobs`.
//!
//! Uses `mydia_jobs::Jobs` for reads, counts and cancellation, and updates
//! `oban_jobs` directly for `retry` and `discard` (which `mydia_jobs` does not
//! yet expose as methods).

use std::borrow::Cow;
use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use mydia_db::types::UtcMicros;
use mydia_jobs::{
    CronExpr, Crontab, ErrorEntry, ExecutingJob, HistoryFilter, Job, JobState, Jobs, JobsError,
};
use sea_orm::ConnectionTrait as _;
use sea_orm::Value as SeaValue;
use sea_orm::sea_query::{
    Enum, EnumTypeName, Expr, ExprTrait as _, Nullable as _, OptionEnum, Query,
};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::{System, SystemError};

const DEFAULT_LIMIT: u64 = 20;
const MAX_LIMIT: u64 = 100;
const OBAN_TABLE: &str = "oban_jobs";
const PG_STATE_TYPE: &str = "oban_job_state";

/// The order Elixir lists its scheduled jobs in: its crontab's
/// (`config/config.exs`). Here every feature brings its own entries, so the
/// page sorts them; a worker not named here comes last.
pub const SCHEDULE_ORDER: [&str; 26] = [
    "Mydia.Jobs.PluginScheduler",
    "Mydia.Jobs.DownloadMonitor",
    "Mydia.Jobs.MovieSearch",
    "Mydia.Jobs.TVShowSearch",
    "Mydia.Jobs.EventCleanup",
    "Mydia.Jobs.DefinitionSync",
    "Mydia.Jobs.CardigannHealthCheck",
    "Mydia.Jobs.ImportListScheduler",
    "Mydia.Jobs.LibraryScanScheduler",
    "Mydia.Jobs.SegmentDetectionScheduler",
    "Mydia.Jobs.MetadataRefresh",
    "Mydia.Jobs.AiringEpisodeRefresh",
    "Mydia.Jobs.MetadataBackfill",
    "Mydia.Jobs.TrashCleanup",
    "Mydia.Jobs.SmartSpaceCleanup",
    "Mydia.Jobs.SyncRunCleanup",
    "Mydia.Jobs.MediaServerWatchedSync",
    "Mydia.Jobs.BlacklistCleanup",
    "Mydia.Jobs.IndexerStatsCleanup",
    "Mydia.Jobs.FileAnalysis",
    "Mydia.Jobs.ExtraClassification",
    "Mydia.Jobs.PluginUpdateCheck",
    "Mydia.Jobs.UpdateCheck",
    "Mydia.Jobs.PluginLogCleanup",
    "Mydia.Jobs.UpgradeSweep",
    "Mydia.Jobs.LibraryRevisionClock",
];

/// A single error entry recorded on an `oban_jobs` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct JobErrorView {
    pub attempt: i64,
    pub at: String,
    pub error: String,
}

impl From<ErrorEntry> for JobErrorView {
    fn from(e: ErrorEntry) -> Self {
        Self {
            attempt: e.attempt,
            at: e.at,
            error: e.error,
        }
    }
}

/// API representation of an `oban_jobs` row.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct AdminJobView {
    pub id: i64,
    pub state: String,
    pub queue: String,
    pub worker: String,
    pub args: Value,
    pub meta: Value,
    pub tags: Vec<String>,
    pub errors: Vec<JobErrorView>,
    pub attempt: i32,
    pub max_attempts: i32,
    pub priority: i32,
    pub inserted_at: DateTime<Utc>,
    pub scheduled_at: DateTime<Utc>,
    pub attempted_at: Option<DateTime<Utc>>,
    pub attempted_by: Vec<String>,
    pub cancelled_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub discarded_at: Option<DateTime<Utc>>,
}

impl From<Job> for AdminJobView {
    fn from(job: Job) -> Self {
        let errors = job
            .error_entries()
            .into_iter()
            .map(JobErrorView::from)
            .collect();
        Self {
            id: job.id,
            state: job.state.as_str().to_owned(),
            queue: job.queue,
            worker: job.worker,
            args: job.args,
            meta: job.meta,
            tags: job.tags,
            errors,
            attempt: job.attempt,
            max_attempts: job.max_attempts,
            priority: job.priority,
            inserted_at: job.inserted_at,
            scheduled_at: job.scheduled_at,
            attempted_at: job.attempted_at,
            attempted_by: job.attempted_by,
            cancelled_at: job.cancelled_at,
            completed_at: job.completed_at,
            discarded_at: job.discarded_at,
        }
    }
}

/// Pending job count for one `(queue, state)` pair.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct QueueStateCount {
    pub queue: String,
    pub state: String,
    pub count: u64,
}

/// Currently executing job summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ExecutingJobView {
    pub id: i64,
    pub worker: String,
    pub attempted_at: Option<DateTime<Utc>>,
}

impl From<ExecutingJob> for ExecutingJobView {
    fn from(e: ExecutingJob) -> Self {
        Self {
            id: e.id,
            worker: e.worker,
            attempted_at: e.attempted_at,
        }
    }
}

/// Aggregate job counts for one worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct WorkerCountsView {
    pub worker: String,
    pub available: u64,
    pub scheduled: u64,
    pub executing: u64,
    pub retryable: u64,
    pub completed: u64,
    pub discarded: u64,
    pub cancelled: u64,
    pub suspended: u64,
    pub total: u64,
}

/// Paginated jobs listing plus queue/worker summaries.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct JobListResponse {
    pub items: Vec<AdminJobView>,
    pub total: u64,
    pub has_more: bool,
    pub queue_counts: Vec<QueueStateCount>,
    pub executing: Vec<ExecutingJobView>,
    pub workers: Vec<WorkerCountsView>,
}

/// Execution figures of one scheduled worker (`Mydia.Jobs.get_job_stats/1`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ScheduledJobStats {
    /// Attempted jobs of the worker.
    pub total_executions: u64,
    pub completed_count: u64,
    /// Discarded plus cancelled jobs.
    pub failed_count: u64,
    /// Completed share of `total_executions` in percent, one decimal.
    pub success_rate: f64,
    pub avg_duration_ms: i64,
}

/// One crontab entry with its latest run and figures
/// (`Mydia.Jobs.list_cron_jobs/0` enriched as `JobsLive.Index` does).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ScheduledJobView {
    /// The worker module, as `oban_jobs.worker` stores it.
    pub worker: String,
    /// `worker_display_name/1`: "Library scanner".
    pub worker_name: String,
    /// The cron expression.
    pub schedule: String,
    pub next_run: Option<DateTime<Utc>>,
    pub latest_job: Option<AdminJobView>,
    pub stats: ScheduledJobStats,
    /// Whether the entry's worker is a page the jobs page links to ("View").
    pub view_path: Option<String>,
}

/// The scheduled jobs of the admin jobs page.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ScheduleResponse {
    pub items: Vec<ScheduledJobView>,
}

/// `humanize_name/1`: `Macro.underscore`, underscores to spaces, capitalised.
pub(crate) fn worker_display_name(worker: &str) -> String {
    let name = worker.rsplit('.').next().unwrap_or(worker);
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_uppercase() && i > 0 {
            let prev = chars[i - 1];
            let next = chars.get(i + 1).copied();
            let after_lower = prev.is_lowercase() || prev.is_ascii_digit();
            let acronym_end = prev.is_uppercase() && next.is_some_and(char::is_lowercase);
            if after_lower || acronym_end {
                out.push('_');
            }
        }
        out.extend(c.to_lowercase());
    }
    let spaced = out.replace('_', " ");
    let mut letters = spaced.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

/// `get_route_for_job/1`.
fn view_path(worker: &str) -> Option<String> {
    (worker == "Mydia.Jobs.LibraryScanner").then(|| "/media".to_owned())
}

/// Filters for [`System::list_jobs`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobListFilter {
    pub worker: Option<String>,
    pub state: Option<JobState>,
    pub limit: u64,
    pub offset: u64,
}

fn state_enum_val(state: JobState) -> SeaValue {
    SeaValue::Enum(OptionEnum::Some(Box::new(Enum {
        type_name: EnumTypeName::from(PG_STATE_TYPE),
        value: Cow::Borrowed(state.as_str()),
    })))
}

fn map_jobs_err(err: JobsError) -> SystemError {
    match err {
        JobsError::Db(db_err) => SystemError::Db(db_err),
        other => SystemError::Invalid(other.to_string()),
    }
}

impl System {
    fn jobs_handle(&self, provided: Option<&Jobs>) -> Jobs {
        provided
            .cloned()
            .unwrap_or_else(|| Jobs::new(self.db.clone(), self.clock.clone()))
    }

    /// Paginated `oban_jobs` history plus queue, executing and worker counts.
    pub async fn list_jobs(
        &self,
        provided_jobs: Option<&Jobs>,
        filter: &JobListFilter,
    ) -> Result<JobListResponse, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let limit = if filter.limit == 0 {
            DEFAULT_LIMIT
        } else {
            Ord::min(filter.limit, MAX_LIMIT)
        };
        let worker = filter.worker.as_deref().filter(|s| !s.is_empty());
        let hf = HistoryFilter {
            worker: worker.map(str::to_owned),
            state: filter.state,
            limit,
            offset: filter.offset,
        };
        let rows = jobs.history(&hf).await.map_err(map_jobs_err)?;
        let total = jobs
            .count_history(worker, filter.state)
            .await
            .map_err(map_jobs_err)?;
        let pending = jobs
            .pending_by_queue_and_state()
            .await
            .map_err(map_jobs_err)?;
        let executing = jobs.executing().await.map_err(map_jobs_err)?;
        let by_worker = jobs
            .counts_by_worker_and_state()
            .await
            .map_err(map_jobs_err)?;

        let items: Vec<AdminJobView> = rows.into_iter().map(AdminJobView::from).collect();
        let has_more = filter.offset.saturating_add(items.len() as u64) < total;

        let queue_counts = pending
            .into_iter()
            .map(|((queue, state), count)| QueueStateCount {
                queue,
                state: state.as_str().to_owned(),
                count,
            })
            .collect();

        let executing = executing.into_iter().map(ExecutingJobView::from).collect();

        let mut grouped: BTreeMap<String, WorkerCountsView> = BTreeMap::new();
        for ((w, st), count) in by_worker {
            let entry = grouped
                .entry(w.clone())
                .or_insert_with(|| WorkerCountsView {
                    worker: w,
                    available: 0,
                    scheduled: 0,
                    executing: 0,
                    retryable: 0,
                    completed: 0,
                    discarded: 0,
                    cancelled: 0,
                    suspended: 0,
                    total: 0,
                });
            match st {
                JobState::Available => entry.available += count,
                JobState::Scheduled => entry.scheduled += count,
                JobState::Executing => entry.executing += count,
                JobState::Retryable => entry.retryable += count,
                JobState::Completed => entry.completed += count,
                JobState::Discarded => entry.discarded += count,
                JobState::Cancelled => entry.cancelled += count,
                JobState::Suspended => entry.suspended += count,
            }
            entry.total += count;
        }

        Ok(JobListResponse {
            items,
            total,
            has_more,
            queue_counts,
            executing,
            workers: grouped.into_values().collect(),
        })
    }

    /// The running jobs, oldest attempt first.
    pub async fn executing_jobs(
        &self,
        provided_jobs: Option<&Jobs>,
    ) -> Result<Vec<ExecutingJobView>, SystemError> {
        let rows = self
            .jobs_handle(provided_jobs)
            .executing()
            .await
            .map_err(map_jobs_err)?;
        Ok(rows.into_iter().map(ExecutingJobView::from).collect())
    }

    /// Every crontab entry with its latest run and stats.
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "job counts and durations are far below f64's 2^52 and i64's range"
    )]
    pub async fn scheduled_jobs(
        &self,
        provided_jobs: Option<&Jobs>,
        crontab: &Crontab,
    ) -> Result<ScheduleResponse, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let now = self.clock.now();
        let mut entries: Vec<_> = crontab.entries().iter().collect();
        // Stable: a worker's own entries keep their order.
        entries.sort_by_key(|entry| {
            SCHEDULE_ORDER
                .iter()
                .position(|worker| *worker == entry.worker.name)
                .unwrap_or(SCHEDULE_ORDER.len())
        });
        let mut items = Vec::with_capacity(entries.len());
        for entry in entries {
            let worker = entry.worker.name;
            let next_run = CronExpr::parse(&entry.expr)
                .ok()
                .and_then(|expr| expr.next_after(now));
            let latest_job = jobs.latest_job(worker).await.map_err(map_jobs_err)?;
            let counts = jobs.counts_by_state(worker).await.map_err(map_jobs_err)?;
            let count = |state| counts.get(&state).copied().unwrap_or(0);
            let completed = count(JobState::Completed);
            let failed = count(JobState::Discarded) + count(JobState::Cancelled);
            let total: u64 = counts.values().sum();
            let success_rate = if total > 0 {
                (completed as f64 / total as f64 * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let avg_secs = jobs
                .avg_completed_duration_secs(worker)
                .await
                .map_err(map_jobs_err)?;
            items.push(ScheduledJobView {
                worker: worker.to_owned(),
                worker_name: worker_display_name(worker),
                schedule: entry.expr.clone(),
                next_run,
                latest_job: latest_job.map(AdminJobView::from),
                stats: ScheduledJobStats {
                    total_executions: total,
                    completed_count: completed,
                    failed_count: failed,
                    success_rate,
                    avg_duration_ms: avg_secs.map_or(0, |secs| (secs * 1000.0).round() as i64),
                },
                view_path: view_path(worker),
            });
        }
        Ok(ScheduleResponse { items })
    }

    /// Enqueues `worker` now with the args its crontab entry declares
    /// (`Mydia.Jobs.trigger_job/1`).
    pub async fn trigger_job(
        &self,
        provided_jobs: Option<&Jobs>,
        crontab: &Crontab,
        worker: &str,
    ) -> Result<AdminJobView, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let entry = crontab
            .find(worker)
            .ok_or(SystemError::NotFound("scheduled job"))?;
        let inserted = jobs
            .insert(entry.worker.new_job(entry.args.clone()))
            .await
            .map_err(map_jobs_err)?;
        Ok(AdminJobView::from(inserted.job))
    }

    /// Returns a single job by id.
    pub async fn get_job(
        &self,
        provided_jobs: Option<&Jobs>,
        id: i64,
    ) -> Result<AdminJobView, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let job = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;
        Ok(AdminJobView::from(job))
    }

    /// Retries a `scheduled`, `retryable`, `discarded`, `cancelled` or
    /// `suspended` job immediately (`state = 'available'`).
    pub async fn retry_job(
        &self,
        provided_jobs: Option<&Jobs>,
        id: i64,
    ) -> Result<AdminJobView, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let job = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;

        let retryable_states = [
            JobState::Scheduled,
            JobState::Retryable,
            JobState::Discarded,
            JobState::Cancelled,
            JobState::Suspended,
        ];
        if !retryable_states.contains(&job.state) {
            return Err(SystemError::Conflict(format!(
                "cannot retry job in state {}",
                job.state
            )));
        }

        let now = UtcMicros::new(self.clock.now());
        let mut update = Query::update();
        update
            .table(OBAN_TABLE)
            .value("state", state_enum_val(JobState::Available))
            .value("scheduled_at", now)
            .value("discarded_at", UtcMicros::null())
            .value("cancelled_at", UtcMicros::null());
        if job.attempt >= job.max_attempts {
            update.value("max_attempts", job.attempt.saturating_add(1));
        }
        update
            .and_where(Expr::col("id").eq(id))
            .and_where(Expr::col("state").is_in(retryable_states.map(state_enum_val)));

        let res = self.db.conn().execute(&update).await?;
        if res.rows_affected() == 0 {
            return Err(SystemError::Conflict(
                "job state changed concurrently".to_owned(),
            ));
        }
        let updated = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;
        Ok(AdminJobView::from(updated))
    }

    /// Cancels a non-final job via [`Jobs::cancel`].
    pub async fn cancel_job(
        &self,
        provided_jobs: Option<&Jobs>,
        id: i64,
    ) -> Result<AdminJobView, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let job = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;
        if job.state.is_final() {
            return Err(SystemError::Conflict(format!(
                "cannot cancel job in state {}",
                job.state
            )));
        }
        let changed = jobs.cancel(id).await.map_err(map_jobs_err)?;
        if !changed {
            return Err(SystemError::Conflict(
                "job state changed concurrently".to_owned(),
            ));
        }
        let updated = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;
        Ok(AdminJobView::from(updated))
    }

    /// Discards an `available`, `scheduled`, `retryable` or `suspended` job.
    pub async fn discard_job(
        &self,
        provided_jobs: Option<&Jobs>,
        id: i64,
    ) -> Result<AdminJobView, SystemError> {
        let jobs = self.jobs_handle(provided_jobs);
        let job = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;

        let discardable_states = [
            JobState::Available,
            JobState::Scheduled,
            JobState::Retryable,
            JobState::Suspended,
        ];
        if !discardable_states.contains(&job.state) {
            return Err(SystemError::Conflict(format!(
                "cannot discard job in state {}",
                job.state
            )));
        }

        let now = UtcMicros::new(self.clock.now());
        let mut update = Query::update();
        update
            .table(OBAN_TABLE)
            .value("state", state_enum_val(JobState::Discarded))
            .value("discarded_at", now)
            .and_where(Expr::col("id").eq(id))
            .and_where(Expr::col("state").is_in(discardable_states.map(state_enum_val)));

        let res = self.db.conn().execute(&update).await?;
        if res.rows_affected() == 0 {
            return Err(SystemError::Conflict(
                "job state changed concurrently".to_owned(),
            ));
        }
        let updated = jobs
            .get(id)
            .await
            .map_err(map_jobs_err)?
            .ok_or(SystemError::NotFound("job"))?;
        Ok(AdminJobView::from(updated))
    }
}

#[cfg(test)]
mod tests {
    use super::worker_display_name;

    #[test]
    fn worker_names_are_humanized_like_elixir() {
        assert_eq!(
            worker_display_name("Mydia.Jobs.LibraryScanner"),
            "Library scanner"
        );
        assert_eq!(
            worker_display_name("Mydia.Jobs.UpdateCheck"),
            "Update check"
        );
        assert_eq!(worker_display_name("Mydia.Jobs.SRTFetcher"), "Srt fetcher");
        assert_eq!(worker_display_name("Mydia.Jobs.Cleanup"), "Cleanup");
    }
}
