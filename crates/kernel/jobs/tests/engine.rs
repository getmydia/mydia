//! The engine: outcomes, backoff, staging, pruning, the boot reset, cron,
//! cancellation, concurrency and shutdown, on every backend. Driven through
//! the manual hooks with a fixed clock, so nothing sleeps.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use crate::common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeDelta;
use common::{TestWorker, env, t0};
use mydia_core::error_report::{ErrorReport, ErrorReporter};
use mydia_db::harness::backends;
use mydia_db::{Backend, harness::execute_all};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_jobs::events::{JobFinished, JobStarted};
use mydia_jobs::{
    CronEntry, Engine, JobState, JobsConfig, JobsError, NewJob, Outcome, Replaced, Unique,
    UniqueStates, Worker, WorkerDef,
};
use serde_json::json;

const OK: WorkerDef = WorkerDef::new("Mydia.Jobs.FixtureOk");
const FAIL: WorkerDef = WorkerDef::new("Mydia.Jobs.FixtureFail").max_attempts(3);

fn engine(e: &common::Env, workers: Vec<Arc<dyn Worker>>) -> Engine {
    Engine::builder(e.jobs.clone())
        .workers(workers)
        .node("test-node")
        .manual()
        .build()
        .unwrap()
}

#[tokio::test]
async fn completes_a_job_and_records_attempt() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = engine(&e, vec![worker.clone()]);
        let id = e
            .jobs
            .insert(OK.new_job(json!({"x": 1})))
            .await
            .unwrap()
            .job
            .id;
        e.clock.advance(TimeDelta::seconds(5));
        assert_eq!(
            engine.drain("default").await.unwrap(),
            [(id, JobState::Completed)]
        );
        assert_eq!(worker.calls(), 1);
        let seen = worker.seen.lock().unwrap()[0].clone();
        assert_eq!(seen.attempt, 1, "perform sees the attempt counted");
        assert_eq!(seen.state, JobState::Executing);
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Completed);
        assert_eq!(row.attempt, 1);
        assert_eq!(row.completed_at, Some(t0() + TimeDelta::seconds(5)));
        assert_eq!(row.attempted_at, Some(t0() + TimeDelta::seconds(5)));
        match backend {
            Backend::Sqlite => assert_eq!(row.attempted_by, ["test-node"]),
            Backend::Postgres => {
                assert_eq!(row.attempted_by.len(), 2);
                assert_eq!(row.attempted_by[0], "test-node");
                assert!(uuid::Uuid::parse_str(&row.attempted_by[1]).is_ok());
            }
        }
    }
}

#[tokio::test]
async fn error_retries_with_persisted_backoff_then_discards() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::with_backoff(FAIL, 300, |_| Outcome::Error("boom".into()));
        let engine = engine(&e, vec![worker.clone()]);
        let id = e.jobs.insert(FAIL.new_job(json!({}))).await.unwrap().job.id;

        assert_eq!(
            engine.drain("default").await.unwrap(),
            [(id, JobState::Retryable)]
        );
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(
            row.scheduled_at,
            t0() + TimeDelta::seconds(300),
            "{backend:?}"
        );
        let entries = row.error_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].attempt, 1);
        assert_eq!(
            entries[0].error,
            "** (Oban.PerformError) Mydia.Jobs.FixtureFail failed with {:error, \"boom\"}"
        );
        assert_eq!(entries[0].at, "2026-12-16T10:00:00.000000Z");

        // The backoff lives in the row: a new engine (a restart) does not
        // run it early, then runs it once due.
        let restarted = engine_again(&e, worker.clone());
        assert!(restarted.stage().await.unwrap().is_empty());
        assert!(restarted.drain("default").await.unwrap().is_empty());
        e.clock.advance(TimeDelta::seconds(300));
        assert_eq!(restarted.stage().await.unwrap(), ["default"]);
        assert_eq!(
            restarted.drain("default").await.unwrap(),
            [(id, JobState::Retryable)]
        );
        e.clock.advance(TimeDelta::seconds(300));
        restarted.stage().await.unwrap();
        assert_eq!(
            restarted.drain("default").await.unwrap(),
            [(id, JobState::Discarded)]
        );
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(row.attempt, 3);
        assert_eq!(row.error_entries().len(), 3);
        assert_eq!(row.discarded_at, Some(e.jobs.clock().now()));
        assert_eq!(worker.calls(), 3);
    }
}

fn engine_again(e: &common::Env, worker: Arc<TestWorker>) -> Engine {
    engine(e, vec![worker])
}

#[tokio::test]
async fn elixir_terms_and_exceptions_are_recorded_as_oban_stores_them() {
    for backend in backends() {
        let e = env(backend).await;
        let term = WorkerDef::new("Mydia.Jobs.FixtureTermFail");
        let raised = WorkerDef::new("Mydia.Jobs.FixtureExceptionFail");
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::new(term, |_| Outcome::ErrorTerm(":file_not_found".into()))
                    as Arc<dyn Worker>,
                TestWorker::new(raised, |_| Outcome::Exception {
                    kind: "FunctionClauseError",
                    message:
                        "no function clause matching in Mydia.Jobs.FixtureExceptionFail.perform/1"
                            .into(),
                }) as Arc<dyn Worker>,
            ])
            .manual()
            .build()
            .unwrap();
        let term_id = e
            .jobs
            .insert(term.new_job(json!({"x": 1})))
            .await
            .unwrap()
            .job
            .id;
        let raised_id = e
            .jobs
            .insert(raised.new_job(json!({"x": 2})))
            .await
            .unwrap()
            .job
            .id;
        assert_eq!(
            engine.drain("default").await.unwrap(),
            [
                (term_id, JobState::Retryable),
                (raised_id, JobState::Retryable)
            ],
            "{backend:?}"
        );
        let term_row = e.jobs.get(term_id).await.unwrap().unwrap();
        assert_eq!(
            term_row.error_entries()[0].error,
            "** (Oban.PerformError) Mydia.Jobs.FixtureTermFail failed with {:error, :file_not_found}"
        );
        let raised_row = e.jobs.get(raised_id).await.unwrap().unwrap();
        assert_eq!(
            raised_row.error_entries()[0].error,
            "** (FunctionClauseError) no function clause matching in Mydia.Jobs.FixtureExceptionFail.perform/1"
        );
    }
}

#[tokio::test]
async fn default_backoff_is_obans() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(FAIL, |_| Outcome::Error("x".into()));
        let engine = engine(&e, vec![worker]);
        let id = e.jobs.insert(FAIL.new_job(json!({}))).await.unwrap().job.id;
        engine.drain("default").await.unwrap();
        let row = e.jobs.get(id).await.unwrap().unwrap();
        let wait = (row.scheduled_at - t0()).num_seconds();
        assert!(
            (17..=18).contains(&wait),
            "15 + 2^1 plus jitter, got {wait}"
        );
    }
}

#[tokio::test]
async fn snooze_reschedules_without_consuming_an_attempt() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.FixtureSnooze").max_attempts(1);
        let worker = TestWorker::new(def, |_| Outcome::Snooze(60));
        let engine = engine(&e, vec![worker.clone()]);
        let id = e.jobs.insert(def.new_job(json!({}))).await.unwrap().job.id;
        assert_eq!(
            engine.drain("default").await.unwrap(),
            [(id, JobState::Scheduled)]
        );
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(row.attempt, 0, "{backend:?}");
        assert_eq!(row.meta, json!({"snoozed": 1}));
        assert_eq!(row.scheduled_at, t0() + TimeDelta::seconds(60));
        assert!(row.errors.is_empty());
        // Snoozing again even with max_attempts 1: the attempt is returned.
        e.clock.advance(TimeDelta::seconds(60));
        engine.stage().await.unwrap();
        assert_eq!(
            engine.drain("default").await.unwrap(),
            [(id, JobState::Scheduled)]
        );
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(row.meta, json!({"snoozed": 2}));
    }
}

#[tokio::test]
async fn cancel_discard_and_panic_outcomes() {
    for backend in backends() {
        let e = env(backend).await;
        let cancel = WorkerDef::new("Mydia.Jobs.FixtureCancel");
        let discard = WorkerDef::new("Mydia.Jobs.FixtureDiscard");
        let crash = WorkerDef::new("Mydia.Jobs.FixtureCrash").max_attempts(1);
        let engine = engine(
            &e,
            vec![
                TestWorker::new(cancel, |_| Outcome::Cancel("nope".into())),
                TestWorker::new(discard, |_| Outcome::Discard("gone".into())),
                TestWorker::new(crash, |_| panic!("kaboom")),
            ],
        );
        let a = e
            .jobs
            .insert(cancel.new_job(json!({})))
            .await
            .unwrap()
            .job
            .id;
        let b = e
            .jobs
            .insert(discard.new_job(json!({})))
            .await
            .unwrap()
            .job
            .id;
        let c = e
            .jobs
            .insert(crash.new_job(json!({})))
            .await
            .unwrap()
            .job
            .id;
        let ran = engine.drain("default").await.unwrap();
        assert_eq!(
            ran,
            [
                (a, JobState::Cancelled),
                (b, JobState::Discarded),
                (c, JobState::Discarded)
            ],
            "{backend:?}"
        );
        let a = e.jobs.get(a).await.unwrap().unwrap();
        assert!(a.cancelled_at.is_some());
        assert_eq!(
            a.error_entries()[0].error,
            "** (Oban.PerformError) Mydia.Jobs.FixtureCancel failed with {:cancel, \"nope\"}"
        );
        let b = e.jobs.get(b).await.unwrap().unwrap();
        assert!(b.error_entries()[0].error.ends_with("{:discard, \"gone\"}"));
        let c = e.jobs.get(c).await.unwrap().unwrap();
        assert_eq!(c.error_entries()[0].error, "** (RuntimeError) kaboom");
    }
}

/// Everything logged at error, on this thread.
#[derive(Clone, Default)]
struct ErrorLog(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for ErrorLog {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn only_a_failed_attempt_is_logged_as_an_error() {
    let log = ErrorLog::default();
    let writer = log.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::ERROR)
            .finish(),
    );
    for backend in backends() {
        let e = env(backend).await;
        let cancel = WorkerDef::new("Mydia.Jobs.FixtureCancelLogged");
        let discard = WorkerDef::new("Mydia.Jobs.FixtureDiscardLogged");
        let engine = engine(
            &e,
            vec![
                TestWorker::new(cancel, |_| Outcome::Cancel("nope".into())),
                TestWorker::new(discard, |_| Outcome::Discard("gone".into())),
                TestWorker::new(FAIL, |_| Outcome::Error("boom".into())),
            ],
        );
        for def in [cancel, discard, FAIL] {
            e.jobs.insert(def.new_job(json!({}))).await.unwrap();
        }
        engine.drain("default").await.unwrap();
        let text = String::from_utf8(std::mem::take(&mut *log.0.lock().unwrap())).unwrap();
        assert_eq!(text.lines().count(), 1, "{backend:?}: {text}");
        assert!(text.contains("boom"), "{text}");
    }
}

#[tokio::test]
async fn unknown_workers_are_left_alone() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let busy = engine(&e, vec![worker.clone()]);
        // An unported worker's job ahead of a registered one in the queue
        // order: the fetch skips it and claims the registered one.
        let gone = e
            .jobs
            .insert(
                WorkerDef::new("Mydia.Jobs.Gone")
                    .new_job(json!({}))
                    .priority(0),
            )
            .await
            .unwrap()
            .job
            .id;
        let ok = e
            .jobs
            .insert(OK.new_job(json!({})).priority(1))
            .await
            .unwrap()
            .job
            .id;
        assert_eq!(
            busy.drain("default").await.unwrap(),
            [(ok, JobState::Completed)]
        );
        let row = e.jobs.get(gone).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Available);
        assert_eq!(row.attempt, 0);
        assert!(row.attempted_at.is_none());
        assert!(row.errors.is_empty());

        // An engine with no workers claims nothing.
        let idle = engine(&e, vec![]);
        assert!(idle.drain("default").await.unwrap().is_empty());
        assert_eq!(
            e.jobs.get(gone).await.unwrap().unwrap().state,
            JobState::Available
        );
    }
}

#[tokio::test]
async fn queue_not_run_by_the_engine_leaves_its_jobs_untouched() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = Engine::builder(e.jobs.clone())
            .workers([worker.clone() as Arc<dyn Worker>])
            .without_queue("default")
            .node("test-node")
            .manual()
            .build()
            .unwrap();
        let id = e
            .jobs
            .insert(OK.new_job(json!({"x": 1})))
            .await
            .unwrap()
            .job
            .id;
        assert!(engine.drain("default").await.unwrap().is_empty());
        assert_eq!(worker.calls(), 0);
        let row = e.jobs.get(id).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Available, "{backend:?}");
        assert_eq!(row.attempt, 0);
        assert!(row.attempted_at.is_none());
    }
}

#[tokio::test]
async fn unknown_queues_are_left_alone() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = engine(&e, vec![worker.clone()]);
        let id = e
            .jobs
            .insert(OK.new_job(json!({})).queue("trakt"))
            .await
            .unwrap()
            .job
            .id;
        for (queue, _) in mydia_jobs::QUEUES {
            assert!(engine.drain(queue).await.unwrap().is_empty());
        }
        assert_eq!(
            e.jobs.get(id).await.unwrap().unwrap().state,
            JobState::Available
        );
    }
}

#[tokio::test]
async fn fetch_respects_concurrency_priority_and_order() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.FixtureOk").queue("media");
        let worker = TestWorker::new(def, |_| Outcome::Ok);
        let engine = engine(&e, vec![worker.clone()]);
        let mut ids = Vec::new();
        for i in 0..5 {
            let prio = i32::from(i != 4);
            ids.push(
                e.jobs
                    .insert(def.new_job(json!({"i": i})).priority(prio))
                    .await
                    .unwrap()
                    .job
                    .id,
            );
        }
        // media runs 3 at a time; priority 0 first, then by scheduled_at, id.
        let first = engine.run_once("media").await.unwrap();
        assert_eq!(first.len(), 3, "{backend:?}");
        let mut expected = vec![ids[4], ids[0], ids[1]];
        expected.sort_unstable();
        assert_eq!(
            first.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            expected
        );
        assert_eq!(engine.run_once("media").await.unwrap().len(), 2);
    }
}

#[tokio::test]
async fn concurrent_fetches_never_claim_a_job_twice() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = engine(&e, vec![worker.clone()]);
        let jobs: Vec<_> = (0..20).map(|i| OK.new_job(json!({"i": i}))).collect();
        e.jobs.insert_all(jobs).await.unwrap();
        let mut handles = Vec::new();
        for _ in 0..4 {
            let engine = engine.clone();
            handles.push(tokio::spawn(async move {
                engine.drain("default").await.unwrap()
            }));
        }
        let mut all = Vec::new();
        for h in handles {
            all.extend(h.await.unwrap());
        }
        assert_eq!(all.len(), 20, "{backend:?}");
        assert_eq!(worker.calls(), 20);
    }
}

#[tokio::test]
async fn stage_promotes_due_scheduled_and_retryable_jobs() {
    for backend in backends() {
        let e = env(backend).await;
        let engine = engine(&e, vec![]);
        let a = e
            .jobs
            .insert(OK.new_job(json!({})).schedule_in(10))
            .await
            .unwrap()
            .job
            .id;
        let b = e
            .jobs
            .insert(OK.new_job(json!({})).queue("media").schedule_in(20))
            .await
            .unwrap()
            .job
            .id;
        assert!(engine.stage().await.unwrap().is_empty());
        e.clock.advance(TimeDelta::seconds(10));
        assert_eq!(engine.stage().await.unwrap(), ["default"], "{backend:?}");
        assert_eq!(
            e.jobs.get(a).await.unwrap().unwrap().state,
            JobState::Available
        );
        assert_eq!(
            e.jobs.get(b).await.unwrap().unwrap().state,
            JobState::Scheduled
        );
    }
}

#[tokio::test]
async fn stage_compares_elixir_whole_second_timestamps() {
    for backend in backends() {
        let e = env(backend).await;
        let engine = engine(&e, vec![]);
        // A row as Oban Lite leaves it: scheduled_at from the column default,
        // whole seconds, due 0.5 s before the clock.
        let sql = match backend {
            Backend::Sqlite => {
                "INSERT INTO oban_jobs (state, worker, scheduled_at) VALUES ('scheduled', 'W', '2026-12-16T09:59:59Z')"
            }
            Backend::Postgres => {
                "INSERT INTO oban_jobs (state, worker, scheduled_at) VALUES ('scheduled', 'W', '2026-12-16 09:59:59')"
            }
        };
        execute_all(e.db.db(), &[sql]).await;
        e.clock.set(t0() - TimeDelta::milliseconds(500));
        assert_eq!(engine.stage().await.unwrap(), ["default"], "{backend:?}");
    }
}

#[tokio::test]
async fn prune_deletes_finished_jobs_older_than_max_age() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = Engine::builder(e.jobs.clone())
            .worker(worker)
            .config(JobsConfig {
                max_age_days: 2,
                ..JobsConfig::default()
            })
            .manual()
            .build()
            .unwrap();
        let done = e
            .jobs
            .insert(OK.new_job(json!({"a": 1})))
            .await
            .unwrap()
            .job
            .id;
        engine.drain("default").await.unwrap();
        let cancelled = e
            .jobs
            .insert(OK.new_job(json!({"a": 2})))
            .await
            .unwrap()
            .job
            .id;
        e.jobs.cancel(cancelled).await.unwrap();
        let pending = e
            .jobs
            .insert(OK.new_job(json!({"a": 3})).schedule_in(1))
            .await
            .unwrap()
            .job
            .id;
        e.clock.advance(TimeDelta::days(2));
        assert_eq!(engine.prune().await.unwrap(), 0, "exactly max age is kept");
        e.clock.advance(TimeDelta::seconds(1));
        assert_eq!(engine.prune().await.unwrap(), 2, "{backend:?}");
        assert!(e.jobs.get(done).await.unwrap().is_none());
        assert!(e.jobs.get(cancelled).await.unwrap().is_none());
        assert!(e.jobs.get(pending).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn boot_resets_stale_executing_jobs_before_queues_start() {
    for backend in backends() {
        let e = env(backend).await;
        let worker = TestWorker::new(OK, |_| Outcome::Ok);
        let first = engine(&e, vec![worker.clone()]);
        // Two jobs left executing by a crash: one 61 minutes ago, one 59.
        let jobs: Vec<_> = (0..2).map(|i| OK.new_job(json!({"i": i}))).collect();
        let ids: Vec<i64> = e
            .jobs
            .insert_all(jobs)
            .await
            .unwrap()
            .iter()
            .map(|j| j.id)
            .collect();
        e.clock.set(t0() - TimeDelta::minutes(61));
        claim(&e, &first, ids[0]).await;
        e.clock.set(t0() - TimeDelta::minutes(59));
        claim(&e, &first, ids[1]).await;
        e.clock.set(t0());

        let second = engine(&e, vec![worker]);
        second.start().await.unwrap();
        let stale = e.jobs.get(ids[0]).await.unwrap().unwrap();
        assert_eq!(stale.state, JobState::Available, "{backend:?}");
        assert_eq!(stale.attempted_at, None);
        assert!(stale.attempted_by.is_empty());
        assert_eq!(stale.attempt, 1, "the attempt stays counted");
        assert_eq!(
            e.jobs.get(ids[1]).await.unwrap().unwrap().state,
            JobState::Executing
        );
    }
}

/// Marks one job executing at the clock's time, as a crashed engine would
/// leave it, by fetching it without running it.
async fn claim(e: &common::Env, _engine: &Engine, id: i64) {
    let ts = e
        .jobs
        .clock()
        .now()
        .to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
    let sql = match e.db.db().backend() {
        Backend::Sqlite => format!(
            "UPDATE oban_jobs SET state = 'executing', attempt = 1, attempted_at = '{ts}', attempted_by = '[\"n\"]' WHERE id = {id}"
        ),
        Backend::Postgres => format!(
            "UPDATE oban_jobs SET state = 'executing', attempt = 1, attempted_at = '{ts}', attempted_by = '{{n,u}}' WHERE id = {id}"
        ),
    };
    execute_all(e.db.db(), &[sql.as_str()]).await;
}

#[tokio::test]
async fn cron_inserts_matching_entries_once_per_minute() {
    for backend in backends() {
        let e = env(backend).await;
        let monitor = WorkerDef::new("Mydia.Jobs.DownloadMonitor");
        let search = WorkerDef::new("Mydia.Jobs.MovieSearch").queue("search");
        let deduped = WorkerDef::new("Mydia.Jobs.FileAnalysis")
            .unique(Unique::new().period(60).states(UniqueStates::Incomplete));
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::new(monitor, |_| Outcome::Ok) as Arc<dyn Worker>,
                TestWorker::new(search, |_| Outcome::Ok),
                TestWorker::new(deduped, |_| Outcome::Ok),
            ])
            .cron([
                CronEntry::new("*/2 * * * *", monitor),
                CronEntry::new("0 * * * *", search).args(json!({"mode": "all_monitored"})),
                CronEntry::new("* * * * *", deduped),
            ])
            .manual()
            .build()
            .unwrap();
        let at = t0(); // 10:00, matches all three
        let first = engine.cron_tick(at).await.unwrap();
        assert_eq!(first.len(), 3, "{backend:?}");
        assert!(first.iter().all(|i| !i.conflict));
        let search_job = &first[1].job;
        assert_eq!(search_job.queue, "search");
        assert_eq!(search_job.args, json!({"mode": "all_monitored"}));
        assert_eq!(search_job.meta["cron"], json!(true));
        assert_eq!(search_job.meta["cron_expr"], json!("0 * * * *"));
        assert_eq!(search_job.meta["cron_tz"], json!("Etc/UTC"));
        assert!(search_job.meta["cron_name"].is_string());

        // A second tick in the same minute (another process, a restart)
        // inserts nothing.
        e.clock.advance(TimeDelta::seconds(30));
        let again = engine.cron_tick(at).await.unwrap();
        assert!(again.iter().all(|i| i.conflict));

        // Next minute: only "* * * * *"; FileAnalysis's own unique (incomplete
        // states, 60 s) still sees the pending job, so it conflicts too.
        e.clock.advance(TimeDelta::seconds(30));
        let next = engine.cron_tick(at + TimeDelta::minutes(1)).await.unwrap();
        assert_eq!(next.len(), 1);
        assert!(next[0].conflict);
        // 10:02: DownloadMonitor's first job is done, so it gets a new row.
        engine.drain("default").await.unwrap();
        e.clock.advance(TimeDelta::minutes(1));
        let later = engine.cron_tick(at + TimeDelta::minutes(2)).await.unwrap();
        assert_eq!(later.len(), 2);
        assert!(!later[0].conflict);
    }
}

/// Runs until it is told to stop.
struct Held {
    started: tokio::sync::Notify,
    finish: tokio::sync::Notify,
}

const HELD: WorkerDef = WorkerDef::new("Mydia.Jobs.FixtureHeld");

#[mydia_jobs::async_trait]
impl Worker for Held {
    fn def(&self) -> &WorkerDef {
        &HELD
    }

    async fn perform(&self, _job: &mydia_jobs::Job) -> Outcome {
        self.started.notify_one();
        self.finish.notified().await;
        Outcome::Ok
    }
}

/// An hourly job that takes hours (issue 1829): the next ones used to wait in
/// line, so that cancelling the running one only started the next.
#[tokio::test]
async fn cron_skips_an_entry_whose_last_job_is_not_done() {
    for backend in backends() {
        let e = env(backend).await;
        let slow = Arc::new(Held {
            started: tokio::sync::Notify::new(),
            finish: tokio::sync::Notify::new(),
        });
        let engine = Engine::builder(e.jobs.clone())
            .worker(slow.clone())
            .cron([CronEntry::new("0 * * * *", HELD).args(json!({"mode": "all"}))])
            .manual()
            .build()
            .unwrap();
        // Waiting jobs from before, one for other work, and one for later.
        let cron = |args| HELD.new_job(args).meta(json!({"cron": true}));
        let all = json!({"mode": "all"});
        let old = [
            cron(all.clone()),
            cron(all.clone()),
            cron(json!({"mode": "one"})),
            HELD.new_job(all.clone()),
        ];
        let mut ids = Vec::new();
        for job in old {
            ids.push(e.jobs.insert(job).await.unwrap().job.id);
        }
        let later = HELD.new_job(all).schedule_in(86_400);
        ids.push(e.jobs.insert(later).await.unwrap().job.id);

        let tick = engine.cron_tick(t0()).await.unwrap();
        assert!(tick[0].conflict, "{backend:?}");
        assert_eq!(tick[0].job.id, ids[0]);
        let mut states = Vec::new();
        for id in &ids {
            states.push(e.jobs.get(*id).await.unwrap().unwrap().state);
        }
        let expected = [
            JobState::Available,
            JobState::Cancelled,
            JobState::Available,
            JobState::Available,
            JobState::Scheduled,
        ];
        assert_eq!(states, expected, "{backend:?}");
        e.jobs.cancel(ids[2]).await.unwrap();
        e.jobs.cancel(ids[3]).await.unwrap();

        let running = {
            let engine = engine.clone();
            tokio::spawn(async move { engine.run_once("default").await })
        };
        slow.started.notified().await;
        // However long it runs, nothing is queued behind it, and the reset of
        // lost jobs leaves it alone.
        e.clock.advance(TimeDelta::hours(3));
        assert_eq!(engine.reset_stale_executing().await.unwrap(), 0);
        let tick = engine.cron_tick(t0()).await.unwrap();
        assert!(tick[0].conflict);
        assert_eq!(tick[0].job.id, ids[0]);

        slow.finish.notify_one();
        let ran = running.await.unwrap().unwrap();
        assert_eq!(ran, [(ids[0], JobState::Completed)]);
        let tick = engine.cron_tick(t0()).await.unwrap();
        assert!(!tick[0].conflict, "{backend:?}");
    }
}

/// A scheduler has one attempt. When a restart costs it that one, no fetch takes
/// the row again, so it must not stand in for the jobs to come.
#[tokio::test]
async fn a_lost_last_attempt_does_not_stop_the_schedule() {
    for backend in backends() {
        let e = env(backend).await;
        let once = WorkerDef::new("Mydia.Jobs.FixtureOnce").max_attempts(1);
        let engine = Engine::builder(e.jobs.clone())
            .worker(TestWorker::new(once, |_| Outcome::Ok))
            .cron([CronEntry::new("*/15 * * * *", once)])
            .manual()
            .build()
            .unwrap();
        let lost = e.jobs.insert(once.new_job(json!({}))).await.unwrap();
        claim(&e, &engine, lost.job.id).await;
        // Already waiting again but not discarded yet, as in the middle of the
        // reset. It neither stands in for a new job nor costs that one its turn.
        let waiting = "UPDATE oban_jobs SET state = 'available'";
        execute_all(e.db.db(), &[waiting]).await;
        for conflict in [false, true] {
            let tick = engine.cron_tick(t0()).await.unwrap();
            assert_eq!(tick[0].conflict, conflict, "{backend:?}");
            assert_ne!(tick[0].job.id, lost.job.id);
            assert_eq!(tick[0].job.state, JobState::Available);
        }
        engine.drain("default").await.unwrap();
        e.clock.advance(TimeDelta::minutes(61));
        assert_eq!(engine.reset_stale_executing().await.unwrap(), 0);
        let row = e.jobs.get(lost.job.id).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Discarded, "{backend:?}");
        assert_eq!(row.discarded_at, Some(e.jobs.clock().now()));
        let tick = engine.cron_tick(t0()).await.unwrap();
        assert!(!tick[0].conflict, "{backend:?}");
        let ran = engine.run_once("default").await.unwrap();
        assert_eq!(ran, [(tick[0].job.id, JobState::Completed)]);
    }
}

/// Copies that wait for a retry pile up as well.
#[tokio::test]
async fn cron_cancels_surplus_retries() {
    for backend in backends() {
        let e = env(backend).await;
        let engine = Engine::builder(e.jobs.clone())
            .worker(TestWorker::with_backoff(FAIL, 300, |_| {
                Outcome::Error("boom".into())
            }))
            .cron([CronEntry::new("0 * * * *", FAIL)])
            .manual()
            .build()
            .unwrap();
        let job = || FAIL.new_job(json!({})).meta(json!({"cron": true}));
        let first = e.jobs.insert(job()).await.unwrap().job.id;
        let second = e.jobs.insert(job()).await.unwrap().job.id;
        engine.run_once("default").await.unwrap();
        let tick = engine.cron_tick(t0()).await.unwrap();
        assert_eq!((tick[0].job.id, tick[0].conflict), (first, true));
        let state = async |id| e.jobs.get(id).await.unwrap().unwrap().state;
        assert_eq!(state(first).await, JobState::Retryable, "{backend:?}");
        assert_eq!(state(second).await, JobState::Cancelled, "{backend:?}");
    }
}

/// A row that a stopped server left executing holds nothing up.
#[tokio::test]
async fn cron_ignores_a_job_left_behind() {
    for backend in backends() {
        let e = env(backend).await;
        let engine = Engine::builder(e.jobs.clone())
            .worker(TestWorker::new(OK, |_| Outcome::Ok))
            .cron([CronEntry::new("0 * * * *", OK)])
            .manual()
            .build()
            .unwrap();
        let lost = e.jobs.insert(OK.new_job(json!({}))).await.unwrap();
        claim(&e, &engine, lost.job.id).await;
        e.clock.advance(TimeDelta::minutes(5));
        let tick = engine.cron_tick(t0()).await.unwrap();
        assert!(!tick[0].conflict, "{backend:?}");
        assert_eq!(engine.reset_stale_executing().await.unwrap(), 0);
        e.clock.advance(TimeDelta::minutes(56));
        assert_eq!(engine.reset_stale_executing().await.unwrap(), 1);
    }
}

#[tokio::test]
async fn build_rejects_bad_registrations() {
    let e = env(Backend::Sqlite).await;
    let dup = Engine::builder(e.jobs.clone())
        .worker(TestWorker::new(OK, |_| Outcome::Ok))
        .worker(TestWorker::new(OK, |_| Outcome::Ok))
        .build();
    assert!(matches!(dup, Err(JobsError::DuplicateWorker(_))));
    let bad = Engine::builder(e.jobs.clone())
        .worker(TestWorker::new(OK, |_| Outcome::Ok))
        .cron([CronEntry::new("61 * * * *", OK)])
        .build();
    assert!(matches!(bad, Err(JobsError::Cron { .. })));
    let unregistered = Engine::builder(e.jobs)
        .cron([CronEntry::new("* * * * *", FAIL)])
        .build();
    assert!(matches!(unregistered, Err(JobsError::CronWorker { .. })));
}

#[tokio::test]
async fn publishes_job_events() {
    let e = env(Backend::Sqlite).await;
    let bus = EventBus::new(16);
    let mut started = bus.subscribe::<JobStarted>();
    let mut finished = bus.subscribe::<JobFinished>();
    let engine = Engine::builder(e.jobs.clone())
        .worker(TestWorker::new(FAIL, |_| Outcome::Error("no".into())))
        .events(bus)
        .manual()
        .build()
        .unwrap();
    let id = e.jobs.insert(FAIL.new_job(json!({}))).await.unwrap().job.id;
    engine.drain("default").await.unwrap();
    let s = started.try_recv().unwrap();
    assert_eq!((s.id, s.attempt), (id, 1));
    let f = finished.try_recv().unwrap();
    assert_eq!(f.state, JobState::Retryable);
    assert!(f.error.unwrap().contains("{:error, \"no\"}"));
}

#[tokio::test]
async fn failed_attempts_publish_job_failed_activity_like_the_broadcaster() {
    for backend in backends() {
        let e = env(backend).await;
        let bus = EventBus::new(64);
        let mut failed = bus.subscribe::<ActivityRecord>();
        let crash = WorkerDef::new("Mydia.Jobs.FixtureCrashFail").max_attempts(1);
        let cancel = WorkerDef::new("Mydia.Jobs.FixtureCancelFail");
        let discard = WorkerDef::new("Mydia.Jobs.FixtureDiscardFail");
        let ok = WorkerDef::new("Mydia.Jobs.FixtureOkFail");
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::with_backoff(FAIL, 300, |_| Outcome::Error("boom".into()))
                    as Arc<dyn Worker>,
                TestWorker::new(crash, |_| panic!("kaboom")),
                TestWorker::new(cancel, |_| Outcome::Cancel("nope".into())),
                TestWorker::new(discard, |_| Outcome::Discard("gone".into())),
                TestWorker::new(ok, |_| Outcome::Ok),
            ])
            .events(bus)
            .manual()
            .build()
            .unwrap();
        let error_id = e
            .jobs
            .insert(FAIL.new_job(json!({"x": 1})))
            .await
            .unwrap()
            .job
            .id;
        for (def, args) in [
            (crash, json!({"kind": "crash"})),
            (cancel, json!({"kind": "cancel"})),
            (discard, json!({"kind": "discard"})),
            (ok, json!({"kind": "ok"})),
        ] {
            e.jobs.insert(def.new_job(args)).await.unwrap();
        }
        engine.drain("default").await.unwrap();

        let mut records = Vec::new();
        while let Ok(record) = failed.try_recv() {
            records.push(record);
        }
        assert_eq!(records.len(), 2, "{backend:?}: {records:?}");
        let error = records
            .iter()
            .find(|record| record.actor_id.as_deref() == Some(FAIL.name))
            .expect("error record");
        assert_eq!(error.category, "system");
        assert_eq!(error.kind, "job.failed");
        assert_eq!(error.actor_type.as_deref(), Some("job"));
        assert_eq!(error.resource_type, None);
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.metadata["job_name"], json!(FAIL.name));
        assert_eq!(error.metadata["queue"], json!("default"));
        assert_eq!(error.metadata["attempt"], json!(1));
        assert_eq!(error.metadata["max_attempts"], json!(3));
        assert_eq!(error.metadata["args"], json!({"x": 1}));
        assert_eq!(
            error.metadata["error_message"],
            json!("** (Oban.PerformError) Mydia.Jobs.FixtureFail failed with {:error, \"boom\"}")
        );
        let crashed = records
            .iter()
            .find(|record| record.actor_id.as_deref() == Some(crash.name))
            .expect("crash record");
        assert_eq!(crashed.kind, "job.failed");
        assert_eq!(crashed.metadata["attempt"], json!(1));
        assert_eq!(crashed.metadata["max_attempts"], json!(1));
        assert_eq!(
            crashed.metadata["error_message"],
            json!("** (RuntimeError) kaboom")
        );
        // `Broadcaster.maybe_add_stacktrace/2`: the formatted stack, empty
        // for a performed error, is always a string key.
        assert_eq!(error.metadata["stacktrace"], json!(""));
        assert_eq!(crashed.metadata["stacktrace"], json!(""));

        // A retryable failure emits again on the next failed attempt; a
        // successful attempt emits nothing.
        e.clock.advance(TimeDelta::seconds(300));
        engine.stage().await.unwrap();
        engine.drain("default").await.unwrap();
        let retry = failed.try_recv().expect("retry attempt record");
        assert_eq!(retry.actor_id.as_deref(), Some(FAIL.name));
        assert_eq!(retry.metadata["attempt"], json!(2));
        assert!(retry.metadata["error_message"].is_string());
        assert!(failed.try_recv().is_err());
        let _ = error_id;
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<ErrorReport>>);

impl ErrorReporter for Recorder {
    fn report(&self, report: ErrorReport) {
        self.0.lock().unwrap().push(report);
    }
}

#[tokio::test]
async fn records_job_metrics_like_obans_stop_and_exception_events() {
    for backend in backends() {
        let e = env(backend).await;
        let crash = WorkerDef::new("Mydia.Jobs.FixtureCrashMetrics").max_attempts(1);
        let cancel = WorkerDef::new("Mydia.Jobs.FixtureCancelMetrics");
        let discard = WorkerDef::new("Mydia.Jobs.FixtureDiscardMetrics");
        let snooze = WorkerDef::new("Mydia.Jobs.FixtureSnoozeMetrics");
        let ok = WorkerDef::new("Mydia.Jobs.FixtureOkMetrics");
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::with_backoff(FAIL, 300, |_| Outcome::Error("boom".into()))
                    as Arc<dyn Worker>,
                TestWorker::new(crash, |_| panic!("kaboom")),
                TestWorker::new(cancel, |_| Outcome::Cancel("nope".into())),
                TestWorker::new(discard, |_| Outcome::Discard("gone".into())),
                TestWorker::new(snooze, |_| Outcome::Snooze(60)),
                TestWorker::new(ok, |_| Outcome::Ok),
            ])
            .manual()
            .build()
            .unwrap();
        for def in [FAIL, crash, cancel, discard, snooze, ok] {
            e.jobs.insert(def.new_job(json!({}))).await.unwrap();
        }
        engine.drain("default").await.unwrap();

        let snapshot = e.jobs.job_metrics();
        // `[:oban, :job, :exception]`: the error and the panic.
        let mut failed: Vec<&str> = snapshot
            .failures
            .iter()
            .map(|series| series.worker.as_str())
            .collect();
        failed.sort_unstable();
        assert_eq!(failed, [crash.name, FAIL.name], "{backend:?}");
        for series in &snapshot.failures {
            assert_eq!(series.queue, "default");
            assert_eq!(series.count, 1);
        }
        // `[:oban, :job, :stop]`: completed, snoozed, cancelled and discarded.
        let mut recorded: Vec<&str> = snapshot
            .durations
            .iter()
            .map(|series| series.worker.as_str())
            .collect();
        recorded.sort_unstable();
        assert_eq!(
            recorded,
            [cancel.name, discard.name, ok.name, snooze.name],
            "{backend:?}"
        );
        for series in &snapshot.durations {
            assert_eq!(series.queue, "default");
            assert_eq!(series.histogram.count, 1);
        }
    }
}

#[tokio::test]
async fn failed_attempts_reach_the_error_tracker_like_the_oban_integration() {
    for backend in backends() {
        let e = env(backend).await;
        let recorder = Arc::new(Recorder::default());
        let crash = WorkerDef::new("Mydia.Jobs.FixtureCrashTracked").max_attempts(1);
        let cancel = WorkerDef::new("Mydia.Jobs.FixtureCancelTracked");
        let discard = WorkerDef::new("Mydia.Jobs.FixtureDiscardTracked");
        let ok = WorkerDef::new("Mydia.Jobs.FixtureOkTracked");
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::with_backoff(FAIL, 300, |_| Outcome::Error("boom".into()))
                    as Arc<dyn Worker>,
                TestWorker::new(crash, |_| panic!("kaboom")),
                TestWorker::new(cancel, |_| Outcome::Cancel("nope".into())),
                TestWorker::new(discard, |_| Outcome::Discard("gone".into())),
                TestWorker::new(ok, |_| Outcome::Ok),
            ])
            .error_reporter(recorder.clone())
            .manual()
            .build()
            .unwrap();
        let failing = e
            .jobs
            .insert(FAIL.new_job(json!({"x": 1})))
            .await
            .unwrap()
            .job
            .id;
        for def in [crash, cancel, discard, ok] {
            e.jobs.insert(def.new_job(json!({}))).await.unwrap();
        }
        engine.drain("default").await.unwrap();

        // Only the error and the panic; cancel, discard and ok are not
        // `[:oban, :job, :exception]` events.
        let reports = recorder.0.lock().unwrap().clone();
        assert_eq!(reports.len(), 2, "{backend:?}: {reports:?}");
        let error = reports
            .iter()
            .find(|r| r.kind == "Oban.PerformError")
            .expect("error report");
        assert_eq!(
            error.reason,
            "Mydia.Jobs.FixtureFail failed with {:error, \"boom\"}"
        );
        // The synthesized `Worker.perform/2` frame: one group per worker.
        assert_eq!(error.stacktrace.len(), 1);
        assert_eq!(error.stacktrace[0].module, "Mydia.Jobs.FixtureFail");
        assert_eq!(error.stacktrace[0].function, "perform");
        assert_eq!(error.stacktrace[0].arity, 2);
        assert_eq!(error.stacktrace[0].application, "mydia");
        assert_eq!(error.context["job.id"], json!(failing));
        assert_eq!(error.context["job.worker"], json!(FAIL.name));
        assert_eq!(error.context["job.queue"], json!("default"));
        assert_eq!(error.context["job.args"], json!({"x": 1}));
        assert_eq!(error.context["job.attempt"], json!(1));
        assert_eq!(error.context["job.priority"], json!(0));
        assert_eq!(error.context["state"], json!("failure"), "a retry follows");
        let panic = reports
            .iter()
            .find(|r| r.kind == "RuntimeError")
            .expect("panic report");
        assert_eq!(panic.reason, "kaboom");
        assert_eq!(panic.stacktrace[0].module, crash.name);
        assert_eq!(panic.context["state"], json!("discard"), "last attempt");

        // The next attempt of the same worker reports again, same group.
        e.clock.advance(TimeDelta::seconds(300));
        engine.stage().await.unwrap();
        engine.drain("default").await.unwrap();
        let reports = recorder.0.lock().unwrap().clone();
        assert_eq!(reports.len(), 3);
        assert_eq!(reports[2].context["job.attempt"], json!(2));
        assert_eq!(reports[2].stacktrace, error.stacktrace);
    }
}

/// Runs `replace_in` for `OK` jobs with the same `id` argument.
async fn replace(e: &common::Env, args: serde_json::Value) -> Replaced {
    let jobs = e.jobs.clone();
    let id = args["id"].clone();
    e.db.db()
        .write_txn(move |txn| {
            Box::pin(async move {
                Ok(jobs
                    .replace_in(txn, OK.new_job(args), |job| job.args["id"] == id)
                    .await?)
            })
        })
        .await
        .unwrap()
}

async fn live_ids(e: &common::Env) -> Vec<i64> {
    let live = e.jobs.live_jobs(OK.name).await.unwrap();
    live.iter().map(|job| job.id).collect()
}

#[tokio::test]
async fn replacing_cancels_waiting_and_left_behind_jobs() {
    for backend in backends() {
        let e = env(backend).await;
        let insert = async |job: NewJob| e.jobs.insert(job).await.unwrap().job.id;
        let waiting = insert(OK.new_job(json!({"id": 1, "v": "old"}))).await;
        let later = insert(OK.new_job(json!({"id": 1, "v": "later"})).schedule_in(60)).await;
        let other = insert(OK.new_job(json!({"id": 2}))).await;
        // A row a stopped server left executing: nothing here runs it.
        let dead = insert(OK.new_job(json!({"id": 1, "v": "dead"}))).await;
        let sql = format!("UPDATE oban_jobs SET state = 'executing' WHERE id = {dead}");
        execute_all(e.db.db(), &[&sql]).await;
        assert!(!e.jobs.is_running(dead), "{backend:?}");
        assert_eq!(live_ids(&e).await, [waiting, later, other], "{backend:?}");

        let Replaced::Inserted(new) = replace(&e, json!({"id": 1, "v": "new"})).await else {
            panic!("{backend:?}: nothing is running");
        };
        assert_eq!(new.args, json!({"id": 1, "v": "new"}));
        for id in [waiting, later, dead] {
            let row = e.jobs.get(id).await.unwrap().unwrap();
            assert_eq!(row.state, JobState::Cancelled, "{backend:?} {}", row.args);
            assert!(row.cancelled_at.is_some());
        }
        assert_eq!(live_ids(&e).await, [other, new.id], "{backend:?}");
    }
}

/// Runs `revive_in` for `OK` jobs with the same `id` argument.
async fn revive(e: &common::Env, args: serde_json::Value) -> Option<mydia_jobs::Job> {
    let jobs = e.jobs.clone();
    let id = args["id"].clone();
    e.db.db()
        .write_txn(move |txn| {
            Box::pin(async move {
                Ok(jobs
                    .revive_in(txn, OK.new_job(args), |job| job.args["id"] == id)
                    .await?)
            })
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn reviving_restarts_only_work_no_job_does() {
    for backend in backends() {
        let e = env(backend).await;
        let insert = async |job: NewJob| e.jobs.insert(job).await.unwrap().job.id;
        // Nothing at all: the given arguments run.
        let new = revive(&e, json!({"id": 1, "v": "default"})).await.unwrap();
        assert_eq!(new.args["v"], "default", "{backend:?}");
        // That job waits now, so nothing more is queued.
        assert!(revive(&e, json!({"id": 1})).await.is_none(), "{backend:?}");
        assert_eq!(live_ids(&e).await, [new.id], "{backend:?}");

        let dead = insert(OK.new_job(json!({"id": 2, "v": "dead"}))).await;
        let sql = format!("UPDATE oban_jobs SET state = 'executing' WHERE id = {dead}");
        execute_all(e.db.db(), &[&sql]).await;
        let waiting = insert(OK.new_job(json!({"id": 2, "v": "asked"})).schedule_in(60)).await;
        assert!(revive(&e, json!({"id": 2})).await.is_none(), "{backend:?}");
        let row = e.jobs.get(waiting).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Scheduled, "{backend:?}");

        assert!(e.jobs.cancel(waiting).await.unwrap());
        let restarted = revive(&e, json!({"id": 2, "v": "default"})).await.unwrap();
        assert_eq!(restarted.args["v"], "dead", "{backend:?}");
        let row = e.jobs.get(dead).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Cancelled, "{backend:?}");
    }
}

#[tokio::test]
async fn a_running_job_is_known_and_never_replaced() {
    for backend in backends() {
        let e = env(backend).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let slow = Slow {
            def: OK,
            started: tx,
        };
        let engine = engine(&e, vec![Arc::new(slow)]);
        let insert = async |job: NewJob| e.jobs.insert(job).await.unwrap().job.id;
        let id = insert(OK.new_job(json!({"id": 1}))).await;
        let waiting = insert(OK.new_job(json!({"id": 1, "next": true})).schedule_in(60)).await;
        let run = tokio::spawn(async move { engine.run_once("default").await.unwrap() });
        assert_eq!(rx.recv().await, Some(id));
        assert!(e.jobs.is_running(id), "{backend:?}");
        assert_eq!(live_ids(&e).await, [id, waiting], "{backend:?}");

        let answer = replace(&e, json!({"id": 1, "v": "new"})).await;
        assert!(
            matches!(&answer, Replaced::Running(job) if job.id == id),
            "{backend:?}: {answer:?}"
        );
        // Nothing changed, the waiting job included.
        let row = e.jobs.get(waiting).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Scheduled, "{backend:?}");
        assert_eq!(live_ids(&e).await, [id, waiting], "{backend:?}");

        assert!(e.jobs.cancel(id).await.unwrap());
        run.await.unwrap();
        assert!(!e.jobs.is_running(id), "{backend:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn running_engine_runs_inserted_jobs_and_cancels_running_ones() {
    for backend in backends() {
        let e = env(backend).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let slow = WorkerDef::new("Mydia.Jobs.Slow");
        let ok = TestWorker::new(OK, |_| Outcome::Ok);
        let engine = Engine::builder(e.jobs.clone())
            .worker(ok.clone())
            .worker(Arc::new(Slow {
                def: slow,
                started: tx,
            }))
            .queues([("default", 2)])
            .config(JobsConfig {
                poll_interval: Duration::from_hours(1),
                ..JobsConfig::default()
            })
            .build()
            .unwrap();
        engine.start().await.unwrap();
        // An insert wakes the queue at once (the poll interval is an hour).
        let id = e.jobs.insert(OK.new_job(json!({}))).await.unwrap().job.id;
        wait_for(&e, id, JobState::Completed).await;

        let slow_id = e.jobs.insert(slow.new_job(json!({}))).await.unwrap().job.id;
        assert_eq!(rx.recv().await, Some(slow_id));
        assert!(e.jobs.cancel(slow_id).await.unwrap());
        let row = e.jobs.get(slow_id).await.unwrap().unwrap();
        assert_eq!(row.state, JobState::Cancelled, "{backend:?}");
        assert!(row.errors.is_empty());

        // Shutdown with a job still running: it stays executing.
        let stuck = e
            .jobs
            .insert(slow.new_job(json!({"n": 2})))
            .await
            .unwrap()
            .job
            .id;
        assert_eq!(rx.recv().await, Some(stuck));
        engine.shutdown(Duration::from_millis(50)).await;
        assert_eq!(
            e.jobs.get(stuck).await.unwrap().unwrap().state,
            JobState::Executing
        );
        // After shutdown nothing is fetched.
        let late = e
            .jobs
            .insert(OK.new_job(json!({"late": true})))
            .await
            .unwrap()
            .job
            .id;
        tokio::task::yield_now().await;
        assert_eq!(
            e.jobs.get(late).await.unwrap().unwrap().state,
            JobState::Available
        );
    }
}

async fn wait_for(e: &common::Env, id: i64, state: JobState) {
    for _ in 0..500 {
        if e.jobs.get(id).await.unwrap().unwrap().state == state {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("job {id} never reached {state}");
}

struct Slow {
    def: WorkerDef,
    started: tokio::sync::mpsc::UnboundedSender<i64>,
}

#[mydia_jobs::async_trait]
impl Worker for Slow {
    fn def(&self) -> &WorkerDef {
        &self.def
    }

    async fn perform(&self, job: &mydia_jobs::Job) -> Outcome {
        let _ = self.started.send(job.id);
        std::future::pending::<()>().await;
        Outcome::Ok
    }
}
