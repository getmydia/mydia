//! Statements on `oban_jobs`. Built with `SeaQuery`, so they render for
//! either backend; the backend-specific pieces (row locks, timestamp
//! comparison, JSON containment, advisory locks) come from
//! `mydia_db::dialect`, and the encodings from `mydia_db::types`.

use chrono::{DateTime, TimeDelta, Utc};
use mydia_db::Backend;
use mydia_db::dialect;
use mydia_db::types::{JsonArray, JsonMap, TextArray, UtcMicros};
use sea_orm::sea_query::{
    Alias, Cond, Expr, ExprTrait as _, Nullable as _, Order, Query, SelectStatement, SimpleExpr,
};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, QueryResult, Value};
use serde_json::{Map, Value as Json};

use crate::unique::{Period, UniqueField, UniqueTimestamp};
use crate::{Job, JobState, NewJob, Unique};

pub(crate) const TABLE: &str = "oban_jobs";

const FINISHED: [JobState; 3] = [
    JobState::Cancelled,
    JobState::Completed,
    JobState::Discarded,
];

const SELECTED: [&str; 17] = [
    "id",
    "queue",
    "worker",
    "args",
    "meta",
    "tags",
    "errors",
    "attempt",
    "max_attempts",
    "priority",
    "inserted_at",
    "scheduled_at",
    "attempted_at",
    "attempted_by",
    "cancelled_at",
    "completed_at",
    "discarded_at",
];

pub(crate) fn backend_of<C: ConnectionTrait>(conn: &C) -> Backend {
    match conn.get_database_backend() {
        DbBackend::Postgres => Backend::Postgres,
        _ => Backend::Sqlite,
    }
}

fn db_backend(backend: Backend) -> DbBackend {
    match backend {
        Backend::Sqlite => DbBackend::Sqlite,
        Backend::Postgres => DbBackend::Postgres,
    }
}

pub(crate) fn ts(at: DateTime<Utc>) -> Value {
    UtcMicros::new(at).into()
}

/// `column` compared chronologically.
pub(crate) fn ts_col(backend: Backend, column: &'static str) -> SimpleExpr {
    dialect::comparable_timestamp(backend, Expr::col(column))
}

/// A bound timestamp compared chronologically.
pub(crate) fn ts_val(backend: Backend, at: DateTime<Utc>) -> SimpleExpr {
    dialect::comparable_timestamp(backend, Expr::val(ts(at)))
}

pub(crate) fn state_col() -> SimpleExpr {
    Expr::col("state")
}

pub(crate) fn state_in(states: &[JobState]) -> SimpleExpr {
    state_col().is_in(states.iter().map(|s| s.value()))
}

/// `SELECT <every column> FROM oban_jobs`, with `state` cast to text (an enum
/// on Postgres).
pub(crate) fn select_jobs() -> SelectStatement {
    let mut q = Query::select();
    q.from(TABLE)
        .columns(SELECTED)
        .expr_as(Expr::col("state").cast_as("TEXT"), Alias::new("state"));
    q
}

/// Decodes a row of [`select_jobs`].
pub(crate) fn decode(row: &QueryResult) -> Result<Job, DbErr> {
    let state: String = row.try_get("", "state")?;
    let state = JobState::parse(&state)
        .ok_or_else(|| DbErr::Type(format!("oban_jobs.state {state:?} is not an Oban state")))?;
    let ts = |col: &str| -> Result<DateTime<Utc>, DbErr> {
        row.try_get::<UtcMicros>("", col).map(UtcMicros::get)
    };
    let opt_ts = |col: &str| -> Result<Option<DateTime<Utc>>, DbErr> {
        Ok(row
            .try_get::<Option<UtcMicros>>("", col)?
            .map(UtcMicros::get))
    };
    let array = |col: &str| -> Result<Vec<String>, DbErr> {
        Ok(row
            .try_get::<Option<TextArray>>("", col)?
            .map(TextArray::into_items)
            .unwrap_or_default())
    };
    Ok(Job {
        id: row.try_get("", "id")?,
        state,
        queue: row.try_get("", "queue")?,
        worker: row.try_get("", "worker")?,
        args: row.try_get::<JsonMap>("", "args")?.0,
        meta: row
            .try_get::<Option<JsonMap>>("", "meta")?
            .map_or_else(|| Json::Object(Map::new()), |m| m.0),
        tags: array("tags")?,
        errors: row.try_get::<JsonArray>("", "errors")?.into_items(),
        attempt: row.try_get("", "attempt")?,
        max_attempts: row.try_get("", "max_attempts")?,
        priority: row.try_get("", "priority")?,
        inserted_at: ts("inserted_at")?,
        scheduled_at: ts("scheduled_at")?,
        attempted_at: opt_ts("attempted_at")?,
        attempted_by: array("attempted_by")?,
        cancelled_at: opt_ts("cancelled_at")?,
        completed_at: opt_ts("completed_at")?,
        discarded_at: opt_ts("discarded_at")?,
    })
}

pub(crate) async fn query_jobs<C: ConnectionTrait>(
    conn: &C,
    q: &SelectStatement,
) -> Result<Vec<Job>, DbErr> {
    conn.query_all(q).await?.iter().map(decode).collect()
}

async fn ids<C: ConnectionTrait, S: sea_orm::StatementBuilder>(
    conn: &C,
    stmt: &S,
) -> Result<Vec<i64>, DbErr> {
    conn.query_all(stmt)
        .await?
        .iter()
        .map(|row| row.try_get::<i64>("", "id"))
        .collect()
}

/// The rows with `ids`, in the order of `ids`.
pub(crate) async fn jobs_by_ids<C: ConnectionTrait>(
    conn: &C,
    ids: &[i64],
) -> Result<Vec<Job>, DbErr> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut q = select_jobs();
    q.and_where(Expr::col("id").is_in(ids.iter().copied()));
    let mut jobs = query_jobs(conn, &q).await?;
    jobs.sort_by_key(|j| ids.iter().position(|id| *id == j.id));
    Ok(jobs)
}

pub(crate) async fn get<C: ConnectionTrait>(conn: &C, id: i64) -> Result<Option<Job>, DbErr> {
    Ok(jobs_by_ids(conn, &[id]).await?.pop())
}

/// The jobs of `worker` that are not finished, oldest first.
fn select_unfinished(worker: &str) -> SelectStatement {
    let mut q = select_jobs();
    q.and_where(Expr::col("worker").eq(worker))
        .and_where(state_col().is_not_in(FINISHED.map(JobState::value)))
        .order_by("id", Order::Asc);
    q
}

pub(crate) async fn unfinished<C: ConnectionTrait>(
    conn: &C,
    worker: &str,
) -> Result<Vec<Job>, DbErr> {
    query_jobs(conn, &select_unfinished(worker)).await
}

/// [`unfinished`], holding the rows until the transaction ends (row locks on
/// Postgres, the writer lock on SQLite).
pub(crate) async fn lock_unfinished<C: ConnectionTrait>(
    conn: &C,
    worker: &str,
) -> Result<Vec<Job>, DbErr> {
    let mut q = select_unfinished(worker);
    dialect::lock_rows(backend_of(conn), &mut q);
    query_jobs(conn, &q).await
}

/// `value` restricted to `keys` (all of it when `keys` is empty).
fn map_values(value: &Json, keys: &[&str]) -> Json {
    if keys.is_empty() {
        return value.clone();
    }
    let map = value
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(k, _)| keys.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default();
    Json::Object(map)
}

/// The advisory lock key of a unique insert: a hash of the values the check
/// compares (Oban hashes its query the same way).
pub(crate) fn unique_key(job: &NewJob, unique: &Unique) -> i64 {
    use sha2::{Digest, Sha256};
    let mut text = String::new();
    for field in unique.fields {
        text.push_str(field.as_str());
        text.push('=');
        match field {
            UniqueField::Worker => text.push_str(&job.worker),
            UniqueField::Queue => text.push_str(&job.queue),
            UniqueField::Args => text.push_str(&map_values(&job.args, unique.keys).to_string()),
            UniqueField::Meta => text.push_str(&map_values(&job.meta, unique.keys).to_string()),
        }
        text.push('\u{0}');
    }
    for state in unique.states.states() {
        text.push_str(state.as_str());
        text.push(',');
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    i64::from_be_bytes(bytes)
}

/// The existing job a unique insert of `job` conflicts with, if any
/// (Oban's `fetch_unique` / `unique_query`).
pub(crate) async fn find_unique<C: ConnectionTrait>(
    conn: &C,
    job: &NewJob,
    unique: &Unique,
    now: DateTime<Utc>,
) -> Result<Option<Job>, DbErr> {
    let backend = backend_of(conn);
    let mut q = select_jobs();
    q.and_where(state_in(&unique.states.states()));
    if let Period::Seconds(period) = unique.period {
        let period = Ord::min(
            i64::try_from(period).unwrap_or(i64::MAX),
            100 * 366 * 86_400,
        );
        let since = now - TimeDelta::seconds(period);
        let column = match unique.timestamp {
            UniqueTimestamp::InsertedAt => "inserted_at",
            UniqueTimestamp::ScheduledAt => "scheduled_at",
        };
        q.and_where(ts_col(backend, column).gte(ts_val(backend, since)));
    }
    for field in unique.fields {
        let (column, source) = match field {
            UniqueField::Worker => {
                q.and_where(Expr::col("worker").eq(job.worker.as_str()));
                continue;
            }
            UniqueField::Queue => {
                q.and_where(Expr::col("queue").eq(job.queue.as_str()));
                continue;
            }
            UniqueField::Args => ("args", &job.args),
            UniqueField::Meta => ("meta", &job.meta),
        };
        let value = map_values(source, unique.keys);
        let empty = value.as_object().is_none_or(Map::is_empty);
        if empty || unique.keys.is_empty() {
            q.and_where(dialect::json_contained_by(
                backend,
                Expr::col(column),
                &value,
            ));
        }
        if !empty {
            q.and_where(dialect::json_contains(backend, Expr::col(column), &value));
        }
    }
    q.order_by("id", Order::Asc).limit(1);
    Ok(query_jobs(conn, &q).await?.pop())
}

/// Inserts `jobs` as given (no unique check) and returns the stored rows.
pub(crate) async fn insert_rows<C: ConnectionTrait>(
    conn: &C,
    jobs: &[NewJob],
    now: DateTime<Utc>,
) -> Result<Vec<Job>, DbErr> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let backend = db_backend(backend_of(conn));
    let mut insert = Query::insert();
    insert.into_table(TABLE).columns([
        "state",
        "queue",
        "worker",
        "args",
        "meta",
        "tags",
        "max_attempts",
        "priority",
        "inserted_at",
        "scheduled_at",
    ]);
    for job in jobs {
        let scheduled = job.scheduled_for(now);
        let state = if scheduled.is_some() {
            JobState::Scheduled
        } else {
            JobState::Available
        };
        let values: [Value; 10] = [
            state.value(),
            job.queue.as_str().into(),
            job.worker.as_str().into(),
            JsonMap(job.args.clone()).into(),
            JsonMap(job.meta.clone()).into(),
            TextArray::new(job.tags.clone()).for_backend(backend).into(),
            job.max_attempts.into(),
            job.priority.into(),
            ts(now),
            ts(scheduled.unwrap_or(now)),
        ];
        insert
            .values(values.map(Into::into))
            .map_err(|err| DbErr::Custom(err.to_string()))?;
    }
    insert.returning_col("id");
    let ids = ids(conn, &insert).await?;
    jobs_by_ids(conn, &ids).await
}

/// Marks up to `demand` available jobs of `queue` whose worker is one of
/// `workers` executing and returns them (Oban's `fetch_jobs`). Rows of any
/// other worker are never claimed, so jobs of workers not ported yet stay
/// as they are in an adopted database. Run inside a write transaction.
pub(crate) async fn fetch_available<C: ConnectionTrait>(
    conn: &C,
    queue: &str,
    workers: &[String],
    demand: usize,
    now: DateTime<Utc>,
    attempted_by: &[String],
) -> Result<Vec<Job>, DbErr> {
    if workers.is_empty() || demand == 0 {
        return Ok(Vec::new());
    }
    let backend = backend_of(conn);
    let mut select = Query::select();
    select
        .from(TABLE)
        .column("id")
        .and_where(state_col().eq(JobState::Available.value()))
        .and_where(Expr::col("queue").eq(queue))
        .and_where(Expr::col("worker").is_in(workers.iter().cloned()))
        .and_where(Expr::col("attempt").lt(Expr::col("max_attempts")))
        .order_by("priority", Order::Asc)
        .order_by("scheduled_at", Order::Asc)
        .order_by("id", Order::Asc)
        .limit(u64::try_from(demand).unwrap_or(u64::MAX));
    dialect::lock_skip_locked(backend, &mut select);
    let ids = ids(conn, &select).await?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Executing.value())
        .value("attempted_at", ts(now))
        .value(
            "attempted_by",
            TextArray::new(attempted_by.to_vec()).for_backend(db_backend(backend)),
        )
        .value("attempt", Expr::col("attempt").add(1))
        .and_where(Expr::col("id").is_in(ids.iter().copied()));
    conn.execute(&update).await?;
    jobs_by_ids(conn, &ids).await
}

/// How an attempt ends.
#[derive(Debug, Clone)]
pub(crate) enum Ack {
    Complete,
    Retry {
        at: DateTime<Utc>,
        errors: Vec<Json>,
    },
    Discard {
        errors: Vec<Json>,
    },
    Cancel {
        errors: Vec<Json>,
    },
    Snooze {
        at: DateTime<Utc>,
        meta: Json,
    },
}

impl Ack {
    pub(crate) fn state(&self) -> JobState {
        match self {
            Ack::Complete => JobState::Completed,
            Ack::Retry { .. } => JobState::Retryable,
            Ack::Discard { .. } => JobState::Discarded,
            Ack::Cancel { .. } => JobState::Cancelled,
            Ack::Snooze { .. } => JobState::Scheduled,
        }
    }
}

/// Records the end of the attempt that fetched `job` (Oban's `ack_query`:
/// only while the row is still `executing` with the same `attempted_at`).
/// Returns whether the row was updated.
pub(crate) async fn ack<C: ConnectionTrait>(
    conn: &C,
    job: &Job,
    ack: &Ack,
    now: DateTime<Utc>,
) -> Result<bool, DbErr> {
    let backend = db_backend(backend_of(conn));
    let errors =
        |errors: &[Json]| Value::from(JsonArray::new(errors.to_vec()).for_backend(backend));
    let mut update = Query::update();
    update.table(TABLE).value("state", ack.state().value());
    match ack {
        Ack::Complete => {
            update.value("completed_at", ts(now));
        }
        Ack::Retry { at, errors: e } => {
            update
                .value("scheduled_at", ts(*at))
                .value("errors", errors(e));
        }
        Ack::Discard { errors: e } => {
            update
                .value("discarded_at", ts(now))
                .value("errors", errors(e));
        }
        Ack::Cancel { errors: e } => {
            update
                .value("cancelled_at", ts(now))
                .value("errors", errors(e));
        }
        Ack::Snooze { at, meta } => {
            update
                .value("scheduled_at", ts(*at))
                .value("meta", JsonMap(meta.clone()))
                .value("attempt", Expr::col("attempt").sub(1));
        }
    }
    update
        .and_where(Expr::col("id").eq(job.id))
        .and_where(state_col().eq(JobState::Executing.value()));
    match job.attempted_at {
        Some(at) => update.and_where(Expr::col("attempted_at").eq(ts(at))),
        None => update.and_where(Expr::col("attempted_at").is_null()),
    };
    Ok(conn.execute(&update).await?.rows_affected() > 0)
}

/// Promotes due `scheduled` and `retryable` jobs to `available` (Oban's
/// `stage_jobs`) and returns the queues that got jobs.
pub(crate) async fn stage<C: ConnectionTrait>(
    conn: &C,
    now: DateTime<Utc>,
) -> Result<Vec<String>, DbErr> {
    let backend = backend_of(conn);
    let due = Cond::all()
        .add(state_in(&[JobState::Scheduled, JobState::Retryable]))
        .add(ts_col(backend, "scheduled_at").lte(ts_val(backend, now)));
    let mut select = Query::select();
    select
        .distinct()
        .column("queue")
        .from(TABLE)
        .cond_where(due.clone());
    let queues = conn
        .query_all(&select)
        .await?
        .iter()
        .map(|row| row.try_get::<String>("", "queue"))
        .collect::<Result<Vec<_>, _>>()?;
    if queues.is_empty() {
        return Ok(queues);
    }
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Available.value())
        .cond_where(due);
    conn.execute(&update).await?;
    Ok(queues)
}

/// Deletes up to `limit` finished jobs older than `before` (Oban's
/// `prune_jobs`): `completed` by `completed_at`, `cancelled` by
/// `cancelled_at`, `discarded` by `discarded_at`.
pub(crate) async fn prune<C: ConnectionTrait>(
    conn: &C,
    before: DateTime<Utc>,
    limit: u64,
) -> Result<u64, DbErr> {
    let backend = backend_of(conn);
    let old = |state: JobState, column: &'static str| {
        Cond::all()
            .add(state_col().eq(state.value()))
            .add(ts_col(backend, column).lt(ts_val(backend, before)))
    };
    let mut select = Query::select();
    select
        .column("id")
        .from(TABLE)
        .cond_where(
            Cond::any()
                .add(old(JobState::Completed, "completed_at"))
                .add(old(JobState::Cancelled, "cancelled_at"))
                .add(old(JobState::Discarded, "discarded_at")),
        )
        .limit(limit);
    let ids = ids(conn, &select).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let mut delete = Query::delete();
    delete
        .from_table(TABLE)
        .and_where(Expr::col("id").is_in(ids.iter().copied()));
    Ok(conn.execute(&delete).await?.rows_affected())
}

/// Sets `executing` jobs attempted before `cutoff`, except `running`, back to
/// `available`, clearing `attempted_at` and `attempted_by` (Elixir's
/// `Mydia.Jobs.reset_stale_executing_jobs/1`).
///
/// Elixir writes `attempted_by = NULL`; SQLite's column is `NOT NULL`
/// (default `[]`), so there the empty array is written instead.
pub(crate) async fn reset_stale<C: ConnectionTrait>(
    conn: &C,
    cutoff: DateTime<Utc>,
    running: Vec<i64>,
) -> Result<u64, DbErr> {
    let backend = backend_of(conn);
    let attempted_by = match backend {
        Backend::Sqlite => Value::from(TextArray::new(Vec::new())),
        Backend::Postgres => TextArray::null(),
    };
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Available.value())
        .value("attempted_at", UtcMicros::null())
        .value("attempted_by", attempted_by)
        .and_where(state_col().eq(JobState::Executing.value()))
        .and_where(ts_col(backend, "attempted_at").lt(ts_val(backend, cutoff)))
        .and_where(Expr::col("id").is_not_in(running));
    Ok(conn.execute(&update).await?.rows_affected())
}

/// Discards the `available` jobs that used up their attempts: a fetch never
/// takes them, yet they count as waiting. [`reset_stale`] leaves them.
pub(crate) async fn discard_exhausted<C: ConnectionTrait>(
    conn: &C,
    now: DateTime<Utc>,
) -> Result<u64, DbErr> {
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Discarded.value())
        .value("discarded_at", ts(now))
        .and_where(state_col().eq(JobState::Available.value()))
        .and_where(Expr::col("attempt").gte(Expr::col("max_attempts")));
    Ok(conn.execute(&update).await?.rows_affected())
}

/// Cancels those of the jobs `ids` that still wait for their turn or a retry.
/// One that a queue has taken since they were read keeps running.
pub(crate) async fn cancel_waiting<C: ConnectionTrait>(
    conn: &C,
    ids: Vec<i64>,
    now: DateTime<Utc>,
) -> Result<(), DbErr> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Cancelled.value())
        .value("cancelled_at", ts(now))
        .and_where(Expr::col("id").is_in(ids))
        .and_where(state_in(&[JobState::Available, JobState::Retryable]));
    conn.execute(&update).await?;
    Ok(())
}

/// Cancels a job that is not finished (Oban's `cancel_job/1` without an
/// error). Returns whether a row changed.
pub(crate) async fn cancel<C: ConnectionTrait>(
    conn: &C,
    id: i64,
    now: DateTime<Utc>,
) -> Result<bool, DbErr> {
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Cancelled.value())
        .value("cancelled_at", ts(now))
        .and_where(Expr::col("id").eq(id))
        .and_where(state_col().is_not_in(FINISHED.map(JobState::value)));
    Ok(conn.execute(&update).await?.rows_affected() > 0)
}

/// Cancels every job of `worker` in one of `states` (Elixir's
/// `Oban.Job |> where(worker: ...) |> where(state: ...) |> Repo.update_all`),
/// recording `cancelled_at`. Returns how many rows changed.
pub(crate) async fn cancel_matching<C: ConnectionTrait>(
    conn: &C,
    worker: &str,
    states: &[JobState],
    now: DateTime<Utc>,
) -> Result<u64, DbErr> {
    if states.is_empty() {
        return Ok(0);
    }
    let mut update = Query::update();
    update
        .table(TABLE)
        .value("state", JobState::Cancelled.value())
        .value("cancelled_at", ts(now))
        .and_where(Expr::col("worker").eq(worker))
        .and_where(state_in(states));
    Ok(conn.execute(&update).await?.rows_affected())
}
