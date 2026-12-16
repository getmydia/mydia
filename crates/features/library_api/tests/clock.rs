//! The revision clock (`Mydia.Jobs.LibraryRevisionClock`,
//! `Mydia.LibraryApi.RevisionClock.catch_up/2`): when the date crosses a
//! show's episode air date or a movie's release date, the item's revision
//! marker moves so `mediaItemChanges` delivers its new status.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::Arc;

use chrono::{NaiveDate, TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{Engine, JobState, Jobs};
use mydia_library::Library;
use mydia_library_api::revisions::{self, catch_up};
use mydia_library_api::{LIBRARY_REVISION_CLOCK, LibraryApiFeature};
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn library(db: &mydia_db::Db) -> Library {
    Library::new(
        db.clone(),
        Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 0, 0, 0).unwrap(),
        )),
        EventBus::new(16),
    )
}

async fn revision(db: &mydia_db::Db, id: Uuid) -> i64 {
    revisions::markers(db, &[id]).await.unwrap()[&id].revision
}

#[tokio::test]
async fn catch_up_marks_items_whose_dates_were_crossed() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let lib = library(db);
        let (aired, later_show, released, later_movie) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let item = |id: Uuid, kind: &str, metadata: &str| {
            format!(
                "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
                 VALUES ('{id}', '{kind}', 't', '{metadata}', '{TS}', '{TS}')"
            )
        };
        let episode = |show: Uuid, air: &str| {
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
                 VALUES ('{}', '{show}', 1, 1, '{air}', TRUE, '{TS}', '{TS}')",
                Uuid::new_v4()
            )
        };
        execute_all(
            db,
            &[
                &item(aired, "tv_show", "{}"),
                &item(later_show, "tv_show", "{}"),
                &item(released, "movie", r#"{"release_date":"2026-09-02"}"#),
                &item(later_movie, "movie", r#"{"release_date":"2026-12-01"}"#),
                &episode(aired, "2026-09-03"),
                &episode(later_show, "2026-12-01"),
            ],
        )
        .await;

        // No clock row yet (the Rust baseline does not seed one): the first
        // sweep plants the watermark at today and marks nothing.
        assert_eq!(
            catch_up(db, &lib, day(2026, 9, 1)).await.unwrap(),
            0,
            "{backend:?}"
        );
        let before = [
            revision(db, aired).await,
            revision(db, later_show).await,
            revision(db, released).await,
            revision(db, later_movie).await,
        ];
        assert_eq!(catch_up(db, &lib, day(2026, 9, 1)).await.unwrap(), 0);

        // Crossing 09-02 and 09-03 moves the movie released on 09-02 and the
        // show whose episode aired 09-03, and nothing else.
        assert_eq!(catch_up(db, &lib, day(2026, 9, 3)).await.unwrap(), 2);
        let after = [
            revision(db, aired).await,
            revision(db, later_show).await,
            revision(db, released).await,
            revision(db, later_movie).await,
        ];
        let top = *before.iter().max().unwrap();
        assert!(after[0] > top && after[2] > top, "{before:?} {after:?}");
        assert_eq!((after[1], after[3]), (before[1], before[3]));

        // The watermark moved: the same day again, or an earlier one, is a
        // no-op.
        assert_eq!(catch_up(db, &lib, day(2026, 9, 3)).await.unwrap(), 0);
        assert_eq!(catch_up(db, &lib, day(2026, 9, 2)).await.unwrap(), 0);
        assert_eq!(revision(db, aired).await, after[0]);
    }
}

async fn test_app_state(db: &mydia_db::Db, clock: Arc<dyn mydia_core::clock::Clock>) -> AppState {
    let opts = LoadOptions {
        config_file: std::path::PathBuf::from("/nonexistent/mydia-config.yml"),
        env: std::collections::HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, db).await.unwrap(), opts);
    let events = EventBus::new(16);
    let mut services = ServicesBuilder::default();
    LibraryApiFeature
        .provide(
            &ProvideCtx {
                db: db.clone(),
                events: events.clone(),
                clock: clock.clone(),
                config: config.clone(),
            },
            &mut services,
        )
        .unwrap();
    AppState {
        db: db.clone(),
        events,
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    }
}

#[tokio::test]
async fn revision_clock_worker_runs_catch_up() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 0, 5, 0).unwrap(),
        ));
        let state = test_app_state(db, clock.clone()).await;
        let jobs = Jobs::new(db.clone(), clock.clone());
        let engine = Engine::builder(jobs.clone())
            .workers(LibraryApiFeature.workers(&state))
            .cron(LibraryApiFeature.cron())
            .node("test-node")
            .manual()
            .build()
            .unwrap();

        let movie = Uuid::new_v4();
        execute_all(
            db,
            &[&format!(
                "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'M', '{{\"release_date\":\"2026-09-02\"}}', '{TS}', '{TS}')"
            )],
        )
        .await;

        // First run plants watermark at 2026-09-01.
        let j1 = jobs
            .insert(LIBRARY_REVISION_CLOCK.new_job(json!({})))
            .await
            .unwrap();
        assert_eq!(j1.job.queue, "maintenance");
        assert_eq!(j1.job.max_attempts, 5);
        assert_eq!(engine.run_once("maintenance").await.unwrap().len(), 1);
        assert_eq!(
            jobs.get(j1.job.id).await.unwrap().unwrap().state,
            JobState::Completed
        );
        let rev_before = revision(db, movie).await;

        // Advance clock past release_date 2026-09-02 and run worker again.
        clock.set(Utc.with_ymd_and_hms(2026, 9, 3, 0, 5, 0).unwrap());
        let j2 = jobs
            .insert(LIBRARY_REVISION_CLOCK.new_job(json!({})))
            .await
            .unwrap();
        assert_eq!(engine.run_once("maintenance").await.unwrap().len(), 1);
        assert_eq!(
            jobs.get(j2.job.id).await.unwrap().unwrap().state,
            JobState::Completed
        );
        assert!(revision(db, movie).await > rev_before, "{backend:?}");
    }
}

#[tokio::test]
async fn revision_clock_cron_schedules_at_00_05_utc_and_dedupes() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 9, 1, 0, 0, 0).unwrap(),
        ));
        let state = test_app_state(db, clock.clone()).await;
        let jobs = Jobs::new(db.clone(), clock);
        let engine = Engine::builder(jobs)
            .workers(LibraryApiFeature.workers(&state))
            .cron(LibraryApiFeature.cron())
            .node("test-node")
            .manual()
            .build()
            .unwrap();

        assert!(
            engine
                .cron_tick(Utc.with_ymd_and_hms(2026, 9, 1, 0, 4, 0).unwrap())
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
        );
        let first = engine
            .cron_tick(Utc.with_ymd_and_hms(2026, 9, 1, 0, 5, 0).unwrap())
            .await
            .unwrap();
        assert_eq!(first.len(), 1, "{backend:?}");
        assert!(!first[0].conflict, "{backend:?}");

        let second = engine
            .cron_tick(Utc.with_ymd_and_hms(2026, 9, 1, 0, 5, 30).unwrap())
            .await
            .unwrap();
        assert!(second.iter().all(|i| i.conflict), "{backend:?}");
    }
}
