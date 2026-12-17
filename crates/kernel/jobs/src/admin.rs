//! Read queries for `/admin/jobs` and metrics (Elixir `Mydia.Jobs`,
//! `jobs.ex:65-135, 214-259, 290-310`), which read `oban_jobs` directly.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use mydia_db::types::UtcMicros;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, Order, Query};
use sea_orm::{ConnectionTrait as _, DbErr};
use serde::Serialize;

use crate::{Job, JobState, Jobs, JobsError, sql};

/// The states [`Jobs::pending_by_queue_and_state`] counts (Elixir's
/// `@pending_states`).
pub const PENDING_STATES: [JobState; 4] = [
    JobState::Available,
    JobState::Scheduled,
    JobState::Executing,
    JobState::Retryable,
];

/// Filters for [`Jobs::history`]. Defaults: every worker and state, 100
/// rows from offset 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryFilter {
    pub worker: Option<String>,
    pub state: Option<JobState>,
    pub limit: u64,
    pub offset: u64,
}

impl Default for HistoryFilter {
    fn default() -> Self {
        HistoryFilter {
            worker: None,
            state: None,
            limit: 100,
            offset: 0,
        }
    }
}

/// A row of [`Jobs::executing`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExecutingJob {
    pub id: i64,
    pub worker: String,
    pub attempted_at: Option<DateTime<Utc>>,
}

fn filtered(
    q: &mut sea_orm::sea_query::SelectStatement,
    worker: Option<&str>,
    state: Option<JobState>,
) {
    if let Some(worker) = worker {
        q.and_where(Expr::col("worker").eq(worker));
    }
    if let Some(state) = state {
        q.and_where(sql::state_col().eq(state.value()));
    }
}

fn count_of(row: &sea_orm::QueryResult, col: &str) -> Result<u64, DbErr> {
    Ok(u64::try_from(row.try_get::<i64>("", col)?).unwrap_or(0))
}

impl Jobs {
    /// Jobs newest attempt first (`list_job_history/1`; rows never
    /// attempted sort as each backend sorts NULLs, as in Elixir).
    pub async fn history(&self, filter: &HistoryFilter) -> Result<Vec<Job>, JobsError> {
        let mut q = sql::select_jobs();
        filtered(&mut q, filter.worker.as_deref(), filter.state);
        q.order_by("attempted_at", Order::Desc)
            .limit(filter.limit)
            .offset(filter.offset);
        Ok(sql::query_jobs(self.db().conn(), &q).await?)
    }

    /// The number of jobs [`Jobs::history`] can page through (`count_job_history/1`).
    pub async fn count_history(
        &self,
        worker: Option<&str>,
        state: Option<JobState>,
    ) -> Result<u64, JobsError> {
        let mut q = Query::select();
        q.from(sql::TABLE)
            .expr_as(Expr::col("id").count(), Alias::new("n"));
        filtered(&mut q, worker, state);
        let row = self.db().conn().query_one(&q).await?;
        Ok(row.map(|r| count_of(&r, "n")).transpose()?.unwrap_or(0))
    }

    /// The most recently attempted job of `worker` (`get_latest_job/1`).
    pub async fn latest_job(&self, worker: &str) -> Result<Option<Job>, JobsError> {
        let mut q = sql::select_jobs();
        q.and_where(Expr::col("worker").eq(worker))
            .order_by("attempted_at", Order::Desc)
            .limit(1);
        Ok(sql::query_jobs(self.db().conn(), &q).await?.pop())
    }

    /// The mean seconds a completed job of `worker` ran (the average in
    /// `get_job_stats/1`); `None` when none completed.
    pub async fn avg_completed_duration_secs(
        &self,
        worker: &str,
    ) -> Result<Option<f64>, JobsError> {
        let average = match sql::backend_of(self.db().conn()) {
            mydia_db::Backend::Sqlite => {
                "AVG((julianday(completed_at) - julianday(attempted_at)) * 86400.0)"
            }
            mydia_db::Backend::Postgres => {
                "AVG(EXTRACT(EPOCH FROM (completed_at - attempted_at)))::float8"
            }
        };
        let mut q = Query::select();
        q.from(sql::TABLE)
            .expr_as(Expr::cust(average), Alias::new("avg_secs"))
            .and_where(Expr::col("worker").eq(worker))
            .and_where(sql::state_col().eq(JobState::Completed.value()));
        let row = self.db().conn().query_one(&q).await?;
        Ok(row
            .map(|r| r.try_get::<Option<f64>>("", "avg_secs"))
            .transpose()?
            .flatten())
    }

    /// Attempted jobs of `worker` by state (the counts behind
    /// `get_job_stats/1`).
    pub async fn counts_by_state(
        &self,
        worker: &str,
    ) -> Result<BTreeMap<JobState, u64>, JobsError> {
        let counts = self.grouped(Some(worker), None, false).await?;
        Ok(counts.into_iter().map(|((_, _, s), n)| (s, n)).collect())
    }

    /// Every job by worker and state.
    pub async fn counts_by_worker_and_state(
        &self,
    ) -> Result<BTreeMap<(String, JobState), u64>, JobsError> {
        let counts = self.grouped(None, None, true).await?;
        Ok(counts
            .into_iter()
            .map(|((w, _, s), n)| ((w, s), n))
            .collect())
    }

    /// Pending jobs (`PENDING_STATES`) by queue and state, non-empty
    /// combinations only (`count_by_queue_and_state/0`).
    pub async fn pending_by_queue_and_state(
        &self,
    ) -> Result<BTreeMap<(String, JobState), u64>, JobsError> {
        let counts = self.grouped(None, Some(&PENDING_STATES), false).await?;
        Ok(counts
            .into_iter()
            .map(|((_, q, s), n)| ((q, s), n))
            .collect())
    }

    /// Running jobs, oldest attempt first (`list_executing_jobs/0`).
    pub async fn executing(&self) -> Result<Vec<ExecutingJob>, JobsError> {
        let mut q = Query::select();
        q.from(sql::TABLE)
            .columns(["id", "worker", "attempted_at"])
            .and_where(sql::state_col().eq(JobState::Executing.value()))
            .order_by("attempted_at", Order::Asc)
            .order_by("id", Order::Asc);
        let rows = self.db().conn().query_all(&q).await?;
        rows.iter()
            .map(|row| {
                Ok(ExecutingJob {
                    id: row.try_get("", "id")?,
                    worker: row.try_get("", "worker")?,
                    attempted_at: row
                        .try_get::<Option<UtcMicros>>("", "attempted_at")?
                        .map(UtcMicros::get),
                })
            })
            .collect::<Result<_, DbErr>>()
            .map_err(JobsError::from)
    }

    /// `count(id)` grouped by worker, queue and state. `worker` filters
    /// to attempted jobs of that worker (as `get_job_stats/1`).
    async fn grouped(
        &self,
        worker: Option<&str>,
        states: Option<&[JobState]>,
        by_worker: bool,
    ) -> Result<BTreeMap<(String, String, JobState), u64>, JobsError> {
        let mut q = Query::select();
        q.from(sql::TABLE)
            .expr_as(Expr::col("state").cast_as("TEXT"), Alias::new("state_text"))
            .expr_as(Expr::col("id").count(), Alias::new("n"))
            .group_by_col("state");
        if by_worker {
            q.column("worker").group_by_col("worker");
        }
        if states.is_some() {
            q.column("queue").group_by_col("queue");
        }
        if let Some(worker) = worker {
            q.and_where(Expr::col("worker").eq(worker))
                .and_where(Expr::col("attempted_at").is_not_null());
        }
        if let Some(states) = states {
            q.and_where(sql::state_in(states));
        }
        let rows = self.db().conn().query_all(&q).await?;
        let mut out = BTreeMap::new();
        for row in rows {
            let state: String = row.try_get("", "state_text")?;
            let Some(state) = JobState::parse(&state) else {
                continue;
            };
            let w = if by_worker {
                row.try_get("", "worker")?
            } else {
                String::new()
            };
            let queue = if states.is_some() {
                row.try_get("", "queue")?
            } else {
                String::new()
            };
            *out.entry((w, queue, state)).or_insert(0) += count_of(&row, "n")?;
        }
        Ok(out)
    }
}
