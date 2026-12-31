# jobs

Kernel crate `mydia-jobs`: the in-house replacement for Oban, on Oban's own `oban_jobs` table, on SQLite and Postgres. Decision record: `docs/decisions/0001-jobs.md` (its "Requirements for the jobs-kernel plan" is the spec). Semantics follow Oban 2.24.2 (`deps/oban` in the Elixir checkout), with the Lite engine's behaviour on SQLite and Basic's on Postgres.

Depends on `mydia-db`, `mydia-config`, `mydia-core`, `mydia-events` only. Every backend-specific SQL fragment comes from `mydia_db::dialect` (`advisory_xact_lock`, `lock_skip_locked`, `lock_rows`, `comparable_timestamp`, `json_contains`, `json_contained_by`) and every encoding from `mydia_db::types` (`UtcMicros`, `JsonMap`, `TextArray`, `JsonArray`); `src/sql.rs` builds everything else with SeaQuery.

## Using it from a slice

```rust
use mydia_jobs::{CronEntry, Job, JobState, Jobs, Outcome, Unique, UniqueStates, Worker, WorkerDef};

// One const per worker: Elixir module name, queue, max_attempts, unique.
pub const LIBRARY_SCANNER: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryScanner")
    .queue("media")
    .max_attempts(3)
    .unique(Unique::new().infinity().keys(&["library_path_id"])
        .states(UniqueStates::List(&[JobState::Available, JobState::Scheduled, JobState::Executing])));

struct LibraryScanner { state: AppState }

#[mydia_jobs::async_trait]
impl Worker for LibraryScanner {
    fn def(&self) -> &WorkerDef { &LIBRARY_SCANNER }
    async fn perform(&self, job: &Job) -> Outcome { /* ... */ Outcome::Ok }
    // fn backoff(&self, job: &Job) -> u64 { 300 * job.attempt as u64 }  // optional
}

impl Feature for MyFeature {
    fn workers(&self, state: &AppState) -> Vec<Arc<dyn Worker>> {
        vec![Arc::new(LibraryScanner { state: state.clone() })]
    }
    fn cron(&self) -> Vec<CronEntry> {
        vec![CronEntry::new("*/15 * * * *", LIBRARY_SCANNER).args(json!({"mode": "due"}))]
    }
}

// Enqueue (handler, service, other worker):
let jobs = state.services.get::<Jobs>().expect("jobs");
let inserted = jobs.insert(LIBRARY_SCANNER.new_job(json!({"library_path_id": id}))).await?;
if inserted.conflict { /* an equal job is already queued: inserted.job is it */ }
```

- `NewJob` setters override the worker's options per insert: `.queue()`, `.max_attempts()`, `.priority()`, `.meta()`, `.tags()`, `.schedule_in(secs)`, `.scheduled_at(dt)`, `.unique(Unique)`, `.no_unique()`.
- `Jobs::insert_in(&txn, job)` enqueues inside a `Db::write_txn` closure (commits or rolls back with the caller; `?` converts `JobsError` into `DbError`). `Jobs::insert_all(jobs)` inserts in one statement and **ignores unique options**, as Oban's `insert_all`.
- `Jobs::is_running(id)` says whether this process runs the job. An `executing` row for which it is false was left behind by a stopped server (one server runs per database; the reset frees such a row only once it is 60 minutes old), so code that waits for an executing job must ask this, never the row's state alone. `live_jobs(worker)` lists the waiting and running jobs of a worker with that rule.
- `Jobs::replace_in(&txn, job, stands_for)` enqueues a job whose arguments must take effect: it cancels the waiting and left-behind jobs `stands_for` accepts and inserts in one transaction, or answers `Replaced::Running` and changes nothing when one of them runs right now. `insert_in` would keep the waiting job with its old arguments.
- `Jobs::revive_in(&txn, job, stands_for)` restarts lost work: it inserts only when none of the jobs `stands_for` accepts waits or runs, in place of the ones left behind and with the arguments of the newest of them.
- `Outcome::{Ok, Error(reason), ErrorTerm(term), Exception { kind, message }, Snooze(secs), Cancel(reason), Discard(reason)}`; `impl From<Result<(), E: Display>>`. `Error` records Elixir's `inspect/1` of a binary; `ErrorTerm` records an inspected Elixir term verbatim (`:file_not_found`, `{:ffmpeg_error, 1, "..."}`); `Exception` records a raised exception's banner (`** (kind) message`, no stack trace). All three retry with the worker's backoff and discard at `max_attempts`. A panic in `perform` is caught and recorded as an error attempt. Only a failed attempt is logged as an error; `Cancel` and `Discard` are the worker's own decision and logged at info.
- Default backoff: Oban's `15 + 2^attempt` s (attempt scaled onto 1..20 when `max_attempts > 20`) plus up to 10% upward jitter. It is persisted in `scheduled_at`, so it survives restarts.
- `Jobs::cancel(id)` (also stops a job running in this process), `cancel_matching(worker, states)` (cancels every job of one worker in the given states, stamping `cancelled_at`, and returns the count), `get`, and the `/admin/jobs` reads in `src/admin.rs`: `history(&HistoryFilter)`, `count_history`, `latest_job`, `counts_by_state(worker)`, `counts_by_worker_and_state`, `pending_by_queue_and_state`, `executing`.
- Events: `events::JobStarted` (`jobs.started`) and `events::JobFinished` (`jobs.finished`), admins only. After a failed attempt records (`Outcome::Error` retry or final discard, or a panic) the engine also publishes `Mydia.Jobs.Broadcaster`'s `ActivityRecord` `job.failed` (category `system`, actor `job`/worker, severity error, metadata job_name/error_message/queue/attempt/max_attempts/args); explicit `Discard` and `Cancel` do not. Its metadata ends with `stacktrace` (always `""`: `Exception.format_stacktrace/1` of the event's stack, which a performed error and a caught panic do not keep). `EngineBuilder::error_reporter(Arc<dyn mydia_core::error_report::ErrorReporter>)` (the server passes the system slice's) reports the same attempts to the error tracker as `ErrorTracker.Integrations.Oban`: kind `Oban.PerformError` (`<worker> failed with {:error, "reason"}`, or the term of `ErrorTerm`), the exception's `kind` for `Exception`, or `RuntimeError` (a panic), one `Worker.perform/2` frame so errors group per worker and kind, context `job.args/attempt/id/priority/queue/worker` and `state` (`failure`, or `discard` on the last attempt).

## Unique (Oban's, `src/unique.rs`)

Defaults are Oban 2.24's `@unique_defaults`: period 60 s, fields `args queue worker`, keys none, states `:successful` (every state but `cancelled`/`discarded`; the decision record's guess of the default was wrong), timestamp `inserted_at`. `UniqueStates::{Successful, Incomplete, Scheduled, All, List(&[..])}`, `Period::{Seconds, Infinity}`. With keys, only those keys of `args`/`meta` are compared (`@>`); without, the whole map must be equal (`@>` and `<@`); a restricted map that is empty matches only rows whose map is empty. The check and insert run in one write transaction, serialized per unique key: SQLite's `BEGIN IMMEDIATE`, Postgres `pg_advisory_xact_lock` (blocking; Oban uses the `try` variant and reports a conflict when the lock is taken).

## Engine (`src/engine.rs`)

`Engine::builder(jobs).config(JobsConfig).events(bus).workers(..).cron(..).build()?`, then `start()` and `shutdown(grace)`. The server does this after every feature's `after_start` (so work that must precede any queue, like Elixir's `ImportRunReconciler`, goes in `after_start`) and shuts it down (15 s grace) before the features' `stop`.

- `start` first resets `executing` rows attempted more than 60 minutes ago to `available` (Elixir's `reset_stale_executing_jobs/1`), and the pruner loop repeats it for rows no job of this process runs, since a row left just before a restart is too young at boot and would block a worker that is unique over `executing` until the next one. A row without attempts left is discarded instead: no fetch takes it, yet it would count as waiting. On SQLite `attempted_by` becomes `[]` (the column is `NOT NULL`; Elixir writes NULL and would fail there).
- One task per queue (`QUEUES`, Elixir's 16 with their concurrency) fetching `available` rows ordered by priority, `scheduled_at`, id (`FOR UPDATE SKIP LOCKED` on Postgres, the `BEGIN IMMEDIATE` writer on SQLite), woken by inserts through the shared `Jobs`, by finished jobs and every `oban.poll_interval`. Rows in other queues are never touched. `EngineBuilder::queues`/`without_queue` choose the queues; `run_once`/`drain` run nothing for a queue the engine does not run (the server drops the player's `segments` queue when the player is off).
- Stager every `oban.poll_interval`; pruner every 30 s deletes up to 10 000 `completed`/`cancelled`/`discarded` rows older than `oban.max_age_days` (by `completed_at`/`cancelled_at`/`discarded_at`; Oban Basic uses `scheduled_at` for completed rows).
- Cron: evaluated at each minute start in UTC, no catch-up, a minute never evaluated twice. An entry whose last job (same worker and args) still waits, retries or runs in this process gets no other one, unlike Oban's: a job slower than its schedule would pile up, fill its queue and start again as soon as it was cancelled. The tick, and `start`, also cancel the entry's surplus waiting jobs. Jobs get Oban's meta (`cron`, `cron_expr`, `cron_name`, `cron_tz: "Etc/UTC"`) and go through the worker's unique options; a worker without any gets `CRON_GUARD` (one job per entry per 59 s, any state) so a second process or a restart within the minute cannot enqueue twice. `cron_name` is a stable hash, not Erlang's `phash2`.
- Unknown worker (no feature registers the row's `worker`): the fetch only claims rows whose `worker` is in the engine's registered set (`worker IN (...)` on both backends), so rows of workers not ported yet stay untouched in their state, like rows of unknown queues, and run once a feature registers the worker (or Elixir runs them again after a rollback). Elixir would claim and retry them. An engine with no workers claims nothing.
- `EngineBuilder::manual()` is the engine-off switch: `start` only resets, and tests drive `stage`, `run_once(queue)`, `drain(queue)`, `cron_tick(at)`, `prune` with an injected clock.
- Metrics: the engine records `mydia_oban_job_duration_milliseconds` (buckets `Mydia.Metrics.Buckets.Job`, `le` prefix sums rendered by the system slice) for every non-failing attempt (`[:oban, :job, :stop]`: completed, snoozed, cancelled, discarded) and `mydia_oban_job_failures_total` for every failed attempt (`[:oban, :job, :exception]`: `Outcome::Error` or panic), tagged `queue`/`worker` (`"unknown"` when missing). The counts use the shared `mydia_core::metrics::Histogram`. `Jobs::job_metrics()` returns a snapshot for `GET /metrics`.

## Encodings (verified against `tests/fixtures`, real Oban output)

- `state`: Oban's text, `oban_job_state` enum on Postgres (bound with a `::"oban_job_state"` cast, read as `CAST(state AS TEXT)`).
- Timestamps: `UtcMicros` (`2026-12-16T12:41:17.221436Z` text on SQLite, `timestamp` on Postgres). Oban leaves `inserted_at` to the column default (whole seconds on SQLite); this crate writes it from the clock. Comparisons go through `comparable_timestamp` (SQLite `julianday`) because both text forms occur.
- `errors`: Postgres `jsonb[]` of `{attempt, at, error}` objects; SQLite a JSON array whose entries are JSON-encoded **strings** (Oban Lite's `json_insert` with a text parameter), keys `error, at, attempt`. New entries are written in the backend's shape; `Job::error_entries` reads both. Error texts follow Oban's (`** (Oban.PerformError) <worker> failed with {:error, "reason"}` or `{:error, :term}`, and `** (FunctionClauseError) ...` for a raised exception), without stack traces.
- `attempted_by`: `[node]` on SQLite, `[node, producer uuid]` on Postgres. The node is the host name.
- Snooze: `state = scheduled`, `attempt - 1`, `meta.snoozed + 1`, `attempted_at`/`attempted_by` kept.

## Settings

`src/settings.rs`: `POLL_INTERVAL` (`oban.poll_interval`, `JOBS_POLL_INTERVAL` or the deprecated `OBAN_POLL_INTERVAL`, 1000 ms) and `MAX_AGE_DAYS` (`oban.max_age_days`, `JOBS_MAX_AGE_DAYS` or the deprecated `OBAN_MAX_AGE_DAYS`, 7), category `oban`, label = key (Elixir's admin page has no label for them). The server registers `mydia_jobs::settings()` after `kernel_settings()`. `JobsConfig::from_config` reads them once at engine start (as Elixir reads them when Oban starts); non-positive values keep the default.

## Tests

`cargo nextest run -p mydia-jobs` (both backends with `MYDIA_TEST_POSTGRES_URL`): `tests/insert.rs` (unique matrix, conflict flag, transactional insert and rollback, `insert_all`, concurrent unique inserts), `tests/engine.rs` (outcomes, backoff persistence across a restart, stage, prune, boot reset, cron dedupe, concurrency, a running engine with cancel and shutdown), `tests/elixir_rows.rs` (the fixture rows Oban wrote: read, run, updated, deduplicated against, reset, pruned, admin queries), `tests/settings.rs`. `parity/elixir/gen-jobs-fixtures.exs` regenerates the fixtures (see its header). `mydia-server::boot::boot_starts_the_job_engine_with_feature_workers` covers the server wiring.
