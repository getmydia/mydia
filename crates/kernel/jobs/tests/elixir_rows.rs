//! Rows written by Elixir's Oban (2.24.2, Lite on SQLite, Basic on
//! Postgres; `tests/fixtures/generate.exs`): read, run, updated, deduplicated
//! against, reset and pruned, and the rows this crate writes match Oban's
//! on-disk shapes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

mod common;

use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use common::{TestWorker, env};
use mydia_db::Backend;
use mydia_db::harness::{backends, execute_all};
use mydia_jobs::{Engine, HistoryFilter, Job, JobState, Outcome, Unique, Worker, WorkerDef};
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::json;

const SQLITE: &str = include_str!("fixtures/elixir_sqlite.sql");
const POSTGRES: &str = include_str!("fixtures/elixir_postgres.sql");

async fn load(e: &common::Env) {
    let backend = e.db.db().backend();
    let text = match backend {
        Backend::Sqlite => SQLITE,
        Backend::Postgres => POSTGRES,
    };
    let inserts: Vec<&str> = text.lines().filter(|l| l.starts_with("INSERT")).collect();
    assert_eq!(inserts.len(), 14);
    execute_all(e.db.db(), &inserts).await;
    if backend == Backend::Postgres {
        execute_all(e.db.db(), &["SELECT setval('oban_jobs_id_seq', 14)"]).await;
    }
}

async fn row(e: &common::Env, id: i64) -> Job {
    e.jobs.get(id).await.unwrap().unwrap()
}

fn fixture_time(e: &common::Env) -> DateTime<Utc> {
    // Both fixture runs happened on 2026-12-16 around 12:41 UTC.
    let _ = e;
    Utc.with_ymd_and_hms(2026, 12, 16, 12, 41, 0).unwrap()
}

#[tokio::test]
async fn reads_every_elixir_row() {
    for backend in backends() {
        let e = env(backend).await;
        load(&e).await;
        let all = e
            .jobs
            .history(&HistoryFilter {
                limit: 100,
                ..HistoryFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(all.len(), 14, "{backend:?}");
        let states: Vec<(i64, JobState)> = {
            let mut v: Vec<_> = all.iter().map(|j| (j.id, j.state)).collect();
            v.sort_unstable();
            v
        };
        use JobState::*;
        assert_eq!(
            states,
            [
                (1, Available),
                (2, Available),
                (3, Scheduled),
                (4, Scheduled),
                (5, Cancelled),
                (6, Available),
                (7, Completed),
                (8, Retryable),
                (9, Retryable),
                (10, Discarded),
                (11, Scheduled),
                (12, Cancelled),
                (13, Discarded),
                (14, Executing),
            ]
        );

        let one = row(&e, 1).await;
        assert_eq!(one.queue, "nostart");
        assert_eq!(one.worker, "Mydia.Jobs.FixtureOk");
        assert_eq!(one.args["int"], json!(42));
        assert_eq!(one.args["float"], json!(1.5));
        assert_eq!(one.args["list"], json!([1, "two", false, null, {"k": "v"}]));
        assert_eq!(one.args["nested"]["a"]["b"], json!([1, 2, 3]));
        assert_eq!(one.args["string"], json!("hé 'quoted' \"dq\""));
        assert_eq!(one.tags, ["a", "b"]);
        assert_eq!(one.meta["source"], json!("fixture"));
        assert!(one.attempted_by.is_empty());
        assert_eq!(one.attempted_at, None);

        let two = row(&e, 2).await;
        assert_eq!((two.priority, two.max_attempts), (3, 5));

        let four = row(&e, 4).await;
        assert_eq!(
            four.scheduled_at,
            Utc.with_ymd_and_hms(2030, 1, 2, 3, 4, 5).unwrap() + TimeDelta::microseconds(123_456)
        );

        let seven = row(&e, 7).await;
        assert!(seven.completed_at.unwrap() >= seven.attempted_at.unwrap());
        assert_eq!(seven.attempted_by[0], "fixture-node");
        assert_eq!(
            seven.attempted_by.len(),
            match backend {
                Backend::Sqlite => 1,
                Backend::Postgres => 2,
            }
        );

        let eight = row(&e, 8).await.error_entries();
        assert_eq!(eight.len(), 1);
        assert_eq!(eight[0].attempt, 1);
        assert!(
            eight[0]
                .error
                .starts_with("** (ArgumentError) fixture failure")
        );
        let nine = row(&e, 9).await.error_entries();
        assert_eq!(
            nine[0].error,
            "** (Oban.PerformError) Mydia.Jobs.FixtureError failed with {:error, \"boom\"}"
        );
        assert_eq!(row(&e, 10).await.error_entries().len(), 1);
        assert!(row(&e, 5).await.errors.is_empty());
        assert!(
            row(&e, 12).await.error_entries()[0]
                .error
                .ends_with("{:cancel, \"nope\"}")
        );
        assert!(
            row(&e, 13).await.error_entries()[0]
                .error
                .ends_with("{:discard, \"gone\"}")
        );

        let snoozed = row(&e, 11).await;
        assert_eq!(snoozed.meta, json!({"snoozed": 1}));
        assert_eq!(snoozed.attempt, 0);
        assert!(row(&e, 14).await.attempted_at.unwrap() > fixture_time(&e));
    }
}

#[tokio::test]
async fn runs_and_updates_elixir_rows_in_oban_encodings() {
    for backend in backends() {
        let e = env(backend).await;
        load(&e).await;
        e.clock.set(fixture_time(&e) + TimeDelta::hours(2));
        let ok = WorkerDef::new("Mydia.Jobs.FixtureOk").queue("nostart");
        let error = WorkerDef::new("Mydia.Jobs.FixtureError");
        let engine = Engine::builder(e.jobs.clone())
            .workers([
                TestWorker::new(ok, |_| Outcome::Ok) as Arc<dyn Worker>,
                TestWorker::with_backoff(error, 60, |_| Outcome::Error("again".into())),
            ])
            .queues([("nostart", 1), ("default", 5)])
            .node("rust-node")
            .manual()
            .build()
            .unwrap();
        let elixir_first = if backend == Backend::Sqlite {
            Some(first_error(&e).await)
        } else {
            None
        };
        // id 2 has priority 3, so 1 and 6 run first.
        assert_eq!(
            engine.drain("nostart").await.unwrap(),
            [
                (1, JobState::Completed),
                (6, JobState::Completed),
                (2, JobState::Completed)
            ],
            "{backend:?}"
        );

        // The retryable FixtureError row (9) is due; its second error is
        // appended after Elixir's.
        assert!(
            engine
                .stage()
                .await
                .unwrap()
                .contains(&"default".to_owned())
        );
        let ran = engine.run_once("default").await.unwrap();
        assert!(ran.contains(&(9, JobState::Retryable)), "{ran:?}");
        let nine = row(&e, 9).await;
        let entries = nine.error_entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].attempt, 1);
        assert_eq!(entries[1].attempt, 2);
        assert_eq!(
            entries[1].error,
            "** (Oban.PerformError) Mydia.Jobs.FixtureError failed with {:error, \"again\"}"
        );

        // On disk the shapes are Oban's for the backend.
        let conn = e.db.db().conn();
        match backend {
            Backend::Sqlite => {
                let q = Statement::from_string(
                    conn.get_database_backend(),
                    "SELECT json_type(errors, '$[0]'), json_type(errors, '$[1]'), attempted_by, \
                     attempted_at FROM oban_jobs WHERE id = 9",
                );
                let r = conn.query_one_raw(q).await.unwrap().unwrap();
                let t0: String = r.try_get_by_index(0).unwrap();
                let t1: String = r.try_get_by_index(1).unwrap();
                let by: String = r.try_get_by_index(2).unwrap();
                let at: String = r.try_get_by_index(3).unwrap();
                assert_eq!((t0.as_str(), t1.as_str()), ("text", "text"));
                assert_eq!(by, r#"["rust-node"]"#);
                assert_eq!(at, "2026-12-16T14:41:00.000000Z");
                // Elixir's own entry is kept byte for byte.
                assert_eq!(first_error(&e).await, elixir_first.unwrap());
            }
            Backend::Postgres => {
                let q = Statement::from_string(
                    conn.get_database_backend(),
                    "SELECT jsonb_typeof(errors[1]), jsonb_typeof(errors[2]), \
                     array_length(attempted_by, 1), attempted_by[1] FROM oban_jobs WHERE id = 9",
                );
                let r = conn.query_one_raw(q).await.unwrap().unwrap();
                let t0: String = r.try_get_by_index(0).unwrap();
                let t1: String = r.try_get_by_index(1).unwrap();
                let n: i32 = r.try_get_by_index(2).unwrap();
                let node: String = r.try_get_by_index(3).unwrap();
                assert_eq!((t0.as_str(), t1.as_str()), ("object", "object"));
                assert_eq!((n, node.as_str()), (2, "rust-node"));
            }
        }
    }
}

#[tokio::test]
async fn unique_cancel_reset_and_prune_see_elixir_rows() {
    for backend in backends() {
        let e = env(backend).await;
        load(&e).await;
        e.clock.set(fixture_time(&e) + TimeDelta::hours(2));

        // Unique by args against Elixir's available row 6 ({"u": 1}).
        let def = WorkerDef::new("Mydia.Jobs.FixtureOk").unique(Unique::new().infinity());
        let dup = e
            .jobs
            .insert(def.new_job(json!({"u": 1})).queue("nostart"))
            .await
            .unwrap();
        assert!(dup.conflict, "{backend:?}");
        assert_eq!(dup.job.id, 6);
        let fresh = e
            .jobs
            .insert(def.new_job(json!({"u": 2})).queue("nostart"))
            .await
            .unwrap();
        assert!(!fresh.conflict);
        assert_eq!(fresh.job.id, 15);

        // Cancel Elixir's scheduled row 3; finished rows refuse.
        assert!(e.jobs.cancel(3).await.unwrap());
        assert!(!e.jobs.cancel(7).await.unwrap());

        // The boot reset frees the executing row 14 (attempted 2 h ago).
        let engine = Engine::builder(e.jobs.clone()).manual().build().unwrap();
        assert_eq!(engine.reset_stale_executing().await.unwrap(), 1);
        let fourteen = row(&e, 14).await;
        assert_eq!(fourteen.state, JobState::Available);
        assert!(fourteen.attempted_by.is_empty());

        // Prune after max age: 7, 10, 13 and the cancelled 5, 12 and 3.
        e.clock.set(fixture_time(&e) + TimeDelta::days(8));
        assert_eq!(engine.prune().await.unwrap(), 6);
        assert_eq!(e.jobs.count_history(None, None).await.unwrap(), 9);
    }
}

#[tokio::test]
async fn admin_queries_over_elixir_rows() {
    for backend in backends() {
        let e = env(backend).await;
        load(&e).await;
        let executing = e.jobs.executing().await.unwrap();
        assert_eq!(executing.len(), 1);
        assert_eq!(executing[0].id, 14);
        assert_eq!(executing[0].worker, "Mydia.Jobs.FixtureSleep");

        let pending = e.jobs.pending_by_queue_and_state().await.unwrap();
        let get = |q: &str, s| pending.get(&(q.to_owned(), s)).copied();
        assert_eq!(get("nostart", JobState::Available), Some(3), "{backend:?}");
        assert_eq!(get("default", JobState::Scheduled), Some(3));
        assert_eq!(get("default", JobState::Retryable), Some(2));
        assert_eq!(get("default", JobState::Executing), Some(1));
        assert_eq!(get("default", JobState::Completed), None);

        let by_state = e
            .jobs
            .counts_by_state("Mydia.Jobs.FixtureFail")
            .await
            .unwrap();
        assert_eq!(by_state.get(&JobState::Retryable), Some(&1));
        assert_eq!(by_state.get(&JobState::Discarded), Some(&1));
        // Only attempted rows count: row 5 (cancelled while available) is out.
        let ok = e
            .jobs
            .counts_by_state("Mydia.Jobs.FixtureOk")
            .await
            .unwrap();
        assert_eq!(ok, [(JobState::Completed, 1)].into_iter().collect());

        let all = e.jobs.counts_by_worker_and_state().await.unwrap();
        assert_eq!(
            all.get(&("Mydia.Jobs.FixtureOk".to_owned(), JobState::Available)),
            Some(&3)
        );
        assert_eq!(all.values().sum::<u64>(), 14);

        let latest = e
            .jobs
            .latest_job("Mydia.Jobs.FixtureFail")
            .await
            .unwrap()
            .unwrap();
        assert!(latest.id == 8 || latest.id == 10);
        assert_eq!(
            e.jobs
                .count_history(Some("Mydia.Jobs.FixtureOk"), Some(JobState::Available))
                .await
                .unwrap(),
            3
        );
        let history = e
            .jobs
            .history(&HistoryFilter {
                worker: Some("Mydia.Jobs.FixtureOk".into()),
                state: Some(JobState::Scheduled),
                limit: 1,
                offset: 1,
            })
            .await
            .unwrap();
        assert_eq!(history.len(), 1);
    }
}

async fn first_error(e: &common::Env) -> String {
    let conn = e.db.db().conn();
    let q = Statement::from_string(
        conn.get_database_backend(),
        "SELECT json_extract(errors, '$[0]') FROM oban_jobs WHERE id = 9",
    );
    conn.query_one_raw(q)
        .await
        .unwrap()
        .unwrap()
        .try_get_by_index(0)
        .unwrap()
}
