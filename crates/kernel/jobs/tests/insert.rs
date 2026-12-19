//! Inserts: encodings, scheduling, Oban's unique forms, the conflict flag,
//! transactional enqueue and `insert_all`, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use crate::common;

use chrono::TimeDelta;
use common::{env, t0};
use mydia_db::harness::backends;
use mydia_db::{DbError, dialect};
use mydia_jobs::{JobState, NewJob, Unique, UniqueField, UniqueStates, UniqueTimestamp, WorkerDef};
use sea_orm::DbErr;
use serde_json::json;

const SCANNER: WorkerDef = WorkerDef::new("Mydia.Jobs.LibraryScanner")
    .queue("media")
    .max_attempts(3)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["library_path_id"])
            .states(UniqueStates::List(&[
                JobState::Available,
                JobState::Scheduled,
                JobState::Executing,
            ])),
    );

#[tokio::test]
async fn inserts_with_worker_options_and_reads_back() {
    for backend in backends() {
        let e = env(backend).await;
        let job = SCANNER
            .new_job(json!({"library_path_id": "p1", "nested": {"a": [1, 2]}}))
            .meta(json!({"source": "test"}))
            .tags(["Scan", "x"])
            .priority(2);
        let inserted = e.jobs.insert(job).await.unwrap();
        assert!(!inserted.conflict);
        let row = e.jobs.get(inserted.job.id).await.unwrap().unwrap();
        assert_eq!(row, inserted.job, "{backend:?}");
        assert_eq!(row.state, JobState::Available);
        assert_eq!(row.queue, "media");
        assert_eq!(row.worker, "Mydia.Jobs.LibraryScanner");
        assert_eq!(row.max_attempts, 3);
        assert_eq!(row.priority, 2);
        assert_eq!(row.attempt, 0);
        assert_eq!(row.args["nested"]["a"], json!([1, 2]));
        assert_eq!(row.meta, json!({"source": "test"}));
        assert_eq!(row.tags, ["scan", "x"]);
        assert!(row.errors.is_empty());
        assert!(row.attempted_by.is_empty());
        assert_eq!(row.inserted_at, t0());
        assert_eq!(row.scheduled_at, t0());
        assert_eq!(row.attempted_at, None);
    }
}

#[tokio::test]
async fn schedule_in_and_scheduled_at_insert_scheduled() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.SearchDeferral");
        let a = e
            .jobs
            .insert(def.new_job(json!({})).schedule_in(3600))
            .await
            .unwrap();
        assert_eq!(a.job.state, JobState::Scheduled);
        assert_eq!(a.job.scheduled_at, t0() + TimeDelta::hours(1));
        let at = t0() + TimeDelta::microseconds(1_234_567);
        let b = e
            .jobs
            .insert(def.new_job(json!({})).scheduled_at(at))
            .await
            .unwrap();
        assert_eq!(b.job.state, JobState::Scheduled);
        assert_eq!(b.job.scheduled_at, at, "{backend:?}: microseconds survive");
    }
}

async fn conflict(e: &common::Env, job: NewJob) -> bool {
    e.jobs.insert(job).await.unwrap().conflict
}

#[tokio::test]
async fn default_unique_is_period_60_on_args_queue_worker() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.SmartSpaceCleanup").unique(Unique::new());
        let first = e.jobs.insert(def.new_job(json!({"a": 1}))).await.unwrap();
        let second = e.jobs.insert(def.new_job(json!({"a": 1}))).await.unwrap();
        assert!(second.conflict, "{backend:?}");
        assert_eq!(second.job.id, first.job.id);
        // Different args, queue or worker: no conflict.
        assert!(!conflict(&e, def.new_job(json!({"a": 2}))).await);
        assert!(!conflict(&e, def.new_job(json!({"a": 1})).queue("media")).await);
        assert!(
            !conflict(
                &e,
                WorkerDef::new("Mydia.Jobs.Other")
                    .unique(Unique::new())
                    .new_job(json!({"a": 1}))
            )
            .await
        );
        // Args must match exactly (containment both ways).
        assert!(!conflict(&e, def.new_job(json!({"a": 1, "b": 2}))).await);
        // After the period, no conflict.
        e.clock.advance(TimeDelta::seconds(61));
        assert!(!conflict(&e, def.new_job(json!({"a": 1}))).await);
        // :successful excludes cancelled and discarded rows.
        let c = e.jobs.insert(def.new_job(json!({"c": 1}))).await.unwrap();
        assert!(e.jobs.cancel(c.job.id).await.unwrap());
        assert!(!conflict(&e, def.new_job(json!({"c": 1}))).await);
    }
}

#[tokio::test]
async fn unique_by_keys_with_explicit_states_and_infinity() {
    for backend in backends() {
        let e = env(backend).await;
        let a = e
            .jobs
            .insert(SCANNER.new_job(json!({"library_path_id": "p1", "type": "full"})))
            .await
            .unwrap();
        // Same key, other args: conflict (only keys compared), at any age.
        e.clock.advance(TimeDelta::days(400));
        let b = e
            .jobs
            .insert(SCANNER.new_job(json!({"library_path_id": "p1", "type": "partial"})))
            .await
            .unwrap();
        assert!(b.conflict, "{backend:?}");
        assert_eq!(b.job.id, a.job.id);
        assert!(!conflict(&e, SCANNER.new_job(json!({"library_path_id": "p2"}))).await);
        // A completed row is outside the state list.
        e.jobs.cancel(a.job.id).await.unwrap();
        assert!(!conflict(&e, SCANNER.new_job(json!({"library_path_id": "p1"}))).await);
        // Missing key: compares `{}`, so only args-less rows conflict.
        let def = WorkerDef::new("Mydia.Jobs.ImportListSync")
            .unique(Unique::new().period(300).keys(&["import_list_id"]));
        assert!(!conflict(&e, def.new_job(json!({"other": 1}))).await);
        assert!(!conflict(&e, def.new_job(json!({"other": 2}))).await);
        assert!(!conflict(&e, def.new_job(json!({}))).await);
        assert!(conflict(&e, def.new_job(json!({}))).await);
    }
}

#[tokio::test]
async fn unique_fields_worker_only_and_worker_args() {
    for backend in backends() {
        let e = env(backend).await;
        // file_analysis.ex: fields [:worker].
        let fa = WorkerDef::new("Mydia.Jobs.FileAnalysis")
            .queue("analysis")
            .unique(Unique::new().fields(&[UniqueField::Worker]));
        assert!(!conflict(&e, fa.new_job(json!({"a": 1}))).await);
        assert!(
            conflict(&e, fa.new_job(json!({"b": 2})).queue("default")).await,
            "{backend:?}"
        );
        // segment_detection.ex: fields [:worker, :args]; queue ignored.
        let sd = WorkerDef::new("Mydia.Jobs.SegmentDetection")
            .unique(Unique::new().fields(&[UniqueField::Worker, UniqueField::Args]));
        assert!(!conflict(&e, sd.new_job(json!({"s": 1}))).await);
        assert!(conflict(&e, sd.new_job(json!({"s": 1})).queue("segments")).await);
        assert!(!conflict(&e, sd.new_job(json!({"s": 2}))).await);
    }
}

#[tokio::test]
async fn unique_meta_field_and_scheduled_at_timestamp() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.M").unique(
            Unique::new()
                .fields(&[UniqueField::Worker, UniqueField::Meta])
                .keys(&["k"])
                .timestamp(UniqueTimestamp::ScheduledAt)
                .period(60),
        );
        assert!(!conflict(&e, def.new_job(json!({})).meta(json!({"k": 1, "x": 1}))).await);
        assert!(conflict(&e, def.new_job(json!({})).meta(json!({"k": 1, "x": 2}))).await);
        // Measured on scheduled_at: a job scheduled two minutes back is old.
        let def2 = WorkerDef::new("Mydia.Jobs.M2").unique(
            Unique::new()
                .timestamp(UniqueTimestamp::ScheduledAt)
                .period(60),
        );
        e.jobs
            .insert(
                def2.new_job(json!({}))
                    .scheduled_at(t0() - TimeDelta::minutes(2)),
            )
            .await
            .unwrap();
        assert!(!conflict(&e, def2.new_job(json!({}))).await, "{backend:?}");
    }
}

#[tokio::test]
async fn unique_state_groups_incomplete_and_all() {
    for backend in backends() {
        let e = env(backend).await;
        let inc = WorkerDef::new("Mydia.Jobs.DownloadMonitor")
            .unique(Unique::new().period(60).states(UniqueStates::Incomplete));
        let a = e.jobs.insert(inc.new_job(json!({}))).await.unwrap();
        assert!(conflict(&e, inc.new_job(json!({}))).await);
        e.jobs.cancel(a.job.id).await.unwrap();
        assert!(!conflict(&e, inc.new_job(json!({}))).await, "{backend:?}");

        let all = WorkerDef::new("Mydia.Jobs.RemoveDownload")
            .unique(Unique::new().period(60).states(UniqueStates::All));
        let b = e.jobs.insert(all.new_job(json!({"id": 1}))).await.unwrap();
        e.jobs.cancel(b.job.id).await.unwrap();
        assert!(conflict(&e, all.new_job(json!({"id": 1}))).await);
    }
}

#[tokio::test]
async fn search_deferral_form_and_per_insert_override() {
    for backend in backends() {
        let e = env(backend).await;
        // search_deferral.ex:39.
        let def = WorkerDef::new("Mydia.Jobs.SearchDeferral").unique(
            Unique::new()
                .infinity()
                .fields(&[UniqueField::Worker, UniqueField::Args])
                .states(UniqueStates::List(&[
                    JobState::Scheduled,
                    JobState::Available,
                ])),
        );
        let a = e
            .jobs
            .insert(def.new_job(json!({"item": 1})).schedule_in(86_400))
            .await
            .unwrap();
        assert!(!a.conflict);
        assert!(conflict(&e, def.new_job(json!({"item": 1})).schedule_in(10)).await);
        // Override at insert, as hdr_backfill.ex:143 does: a 1 s period
        // no longer sees the day-old row's insert.
        e.clock.advance(TimeDelta::seconds(2));
        let short = Unique::new().period(1).states(UniqueStates::Scheduled);
        assert!(!conflict(&e, def.new_job(json!({"item": 1})).unique(short)).await);
        // No unique at all.
        assert!(!conflict(&e, def.new_job(json!({"item": 1})).no_unique()).await);
    }
}

#[tokio::test]
async fn insert_in_commits_and_rolls_back_with_the_caller() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.LibraryMove").unique(Unique::new().infinity());
        // Commit.
        let jobs = e.jobs.clone();
        let inserted =
            e.db.db()
                .write_txn(move |txn| {
                    Box::pin(
                        async move { Ok(jobs.insert_in(txn, def.new_job(json!({"m": 1}))).await?) },
                    )
                })
                .await
                .unwrap();
        assert!(e.jobs.get(inserted.job.id).await.unwrap().is_some());

        // Roll back on a conflict, as library_move/enqueue.ex does.
        let jobs = e.jobs.clone();
        let result: Result<(), DbError> =
            e.db.db()
                .write_txn(move |txn| {
                    Box::pin(async move {
                        let fresh = jobs.insert_in(txn, def.new_job(json!({"m": 2}))).await?;
                        assert!(!fresh.conflict);
                        let dup = jobs.insert_in(txn, def.new_job(json!({"m": 1}))).await?;
                        if dup.conflict {
                            return Err(DbError::Query(DbErr::Custom("already queued".into())));
                        }
                        Ok(())
                    })
                })
                .await;
        assert!(result.is_err());
        let count = e
            .jobs
            .count_history(Some("Mydia.Jobs.LibraryMove"), None)
            .await
            .unwrap();
        assert_eq!(count, 1, "{backend:?}: the m=2 job rolled back");
    }
}

#[tokio::test]
async fn insert_all_bypasses_unique() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.SegmentDetection").unique(Unique::new().infinity());
        let rows = e
            .jobs
            .insert_all(vec![
                def.new_job(json!({"s": 1})),
                def.new_job(json!({"s": 1})),
                def.new_job(json!({"s": 2})).schedule_in(5),
            ])
            .await
            .unwrap();
        assert_eq!(rows.len(), 3, "{backend:?}");
        assert!(rows[0].id < rows[1].id && rows[1].id < rows[2].id);
        assert_eq!(rows[2].state, JobState::Scheduled);
        assert!(
            e.jobs
                .insert(def.new_job(json!({"s": 1})))
                .await
                .unwrap()
                .conflict
        );
    }
}

#[tokio::test]
async fn concurrent_unique_inserts_insert_once() {
    for backend in backends() {
        let e = env(backend).await;
        let def = WorkerDef::new("Mydia.Jobs.Race").unique(Unique::new().infinity());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let jobs = e.jobs.clone();
            handles.push(tokio::spawn(async move {
                jobs.insert(def.new_job(json!({"k": 1})))
                    .await
                    .unwrap()
                    .conflict
            }));
        }
        let mut fresh = 0;
        for h in handles {
            if !h.await.unwrap() {
                fresh += 1;
            }
        }
        assert_eq!(fresh, 1, "{backend:?}");
    }
}

#[tokio::test]
async fn advisory_lock_is_harmless_outside_postgres() {
    for backend in backends() {
        let e = env(backend).await;
        e.db.db()
            .write_txn(|txn| {
                Box::pin(async move { Ok(dialect::advisory_xact_lock(txn, 42).await?) })
            })
            .await
            .unwrap();
    }
}
