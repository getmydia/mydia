//! `Mydia.Library.DatabaseHealthCheck`: the boot check counts media files
//! with a `relative_path` and no `library_path_id` and queues a jittered full
//! library re-scan once they reach `library.auto_repair_threshold`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_http::Feature as _;
use mydia_http::services::ServicesBuilder;
use mydia_jobs::{HistoryFilter, Job, JobState, Jobs};
use mydia_library::Library;
use mydia_library::LibraryFeature;
use mydia_library::database_health_check::HealthIssues;
use mydia_library::scan::MAX_JITTER_SECONDS;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";
const ITEM: &str = "ae18a163-823d-5604-94d4-f9c8681f0712";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(now()))
}

async fn load_config(db: &Db, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    ConfigHandle::new(load(&opts, db).await.unwrap(), opts)
}

fn library(db: &Db, config: &ConfigHandle) -> Library {
    Library::from_parts(db.clone(), clock(), EventBus::new(16), config)
}

fn jobs(db: &Db) -> Jobs {
    Jobs::new(db.clone(), clock())
}

async fn insert_item(db: &Db) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{ITEM}', 'movie', 'M', '{TS}', '{TS}')"
        )],
    )
    .await;
}

async fn insert_file(db: &Db, library_path_id: Option<Uuid>, relative_path: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let lp = library_path_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let rel = relative_path.map_or_else(|| "NULL".to_owned(), |r| format!("'{r}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             inserted_at, updated_at) VALUES ('{id}', '{ITEM}', {lp}, {rel}, '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

async fn stored_setting(db: &Db, key: &str, value: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
             VALUES ('{}', '{key}', '{value}', 'general', '{TS}', '{TS}')",
            Uuid::new_v4()
        )],
    )
    .await;
}

/// The `Mydia.Jobs.LibraryScanner` jobs the boot check queued.
async fn repair_scans(db: &Db) -> Vec<Job> {
    jobs(db)
        .history(&HistoryFilter {
            worker: Some("Mydia.Jobs.LibraryScanner".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn counts_media_files_with_a_relative_path_and_no_library_path() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let config = load_config(db, &[]).await;
        let lib = library(db, &config);
        assert_eq!(
            lib.count_files_missing_library_path().await.unwrap(),
            0,
            "{backend:?}"
        );
        assert_eq!(
            lib.detect_health_issues().await.unwrap(),
            HealthIssues::default(),
            "{backend:?}"
        );

        insert_item(db).await;
        let lp = Uuid::new_v4();
        execute_all(
            db,
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lp}', '/library', 'movies', '{TS}', '{TS}')"
            )],
        )
        .await;
        // A complete row and a row without a relative path are not issues.
        insert_file(db, Some(lp), Some("A/a.mkv")).await;
        insert_file(db, None, None).await;
        insert_file(db, None, Some("orphaned/path-1.mkv")).await;
        insert_file(db, None, Some("orphaned/path-2.mkv")).await;

        assert_eq!(
            lib.count_files_missing_library_path().await.unwrap(),
            2,
            "{backend:?}"
        );
        assert_eq!(
            lib.detect_health_issues().await.unwrap(),
            HealthIssues {
                missing_library_path: 2,
                total_issues: 2,
            },
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn startup_check_queues_a_jittered_rescan_once_issues_reach_the_threshold() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        insert_item(db).await;
        insert_file(db, None, Some("orphaned/path-1.mkv")).await;
        insert_file(db, None, Some("orphaned/path-2.mkv")).await;
        let config = load_config(db, &[("DATABASE_AUTO_REPAIR_THRESHOLD", "2")]).await;
        let jobs = jobs(db);

        library(db, &config)
            .run_database_health_check(Some(&jobs))
            .await;

        let scans = repair_scans(db).await;
        assert_eq!(scans.len(), 1, "{backend:?}");
        let scan = &scans[0];
        assert_eq!(scan.args, serde_json::json!({}), "{backend:?}");
        assert_eq!(scan.state, JobState::Scheduled, "{backend:?}");
        assert_eq!(scan.queue, "media", "{backend:?}");
        assert!(
            scan.scheduled_at > now(),
            "{backend:?}: the repair scan is deferred, not immediate"
        );
        assert!(
            scan.scheduled_at <= now() + TimeDelta::seconds(MAX_JITTER_SECONDS),
            "{backend:?}: the repair scan is jittered by at most 30 minutes"
        );
    }
}

#[tokio::test]
async fn startup_check_skips_the_rescan_below_the_threshold() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        insert_item(db).await;
        insert_file(db, None, Some("orphaned/path-1.mkv")).await;
        insert_file(db, None, Some("orphaned/path-2.mkv")).await;

        // Two issues are below the default threshold of 10.
        let config = load_config(db, &[]).await;
        let jobs = jobs(db);
        library(db, &config)
            .run_database_health_check(Some(&jobs))
            .await;
        assert!(repair_scans(db).await.is_empty(), "{backend:?}");

        // And below a threshold of 3.
        let config = load_config(db, &[("DATABASE_AUTO_REPAIR_THRESHOLD", "3")]).await;
        library(db, &config)
            .run_database_health_check(Some(&jobs))
            .await;
        assert!(repair_scans(db).await.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn startup_check_does_nothing_when_auto_repair_is_disabled() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        insert_item(db).await;
        insert_file(db, None, Some("orphaned/path-1.mkv")).await;
        stored_setting(db, "library.auto_repair_enabled", "false").await;
        let config = load_config(db, &[("DATABASE_AUTO_REPAIR_THRESHOLD", "1")]).await;
        let jobs = jobs(db);

        library(db, &config)
            .run_database_health_check(Some(&jobs))
            .await;

        assert!(repair_scans(db).await.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn the_feature_boot_check_queues_the_repair_rescan() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        insert_item(db).await;
        insert_file(db, None, Some("orphaned/path.mkv")).await;
        let config = load_config(db, &[("DATABASE_AUTO_REPAIR_THRESHOLD", "1")]).await;
        let mut builder = ServicesBuilder::default();
        builder.insert::<Jobs>(Arc::new(jobs(db))).unwrap();
        let state = AppState {
            db: db.clone(),
            config,
            clock: clock(),
            events: EventBus::new(16),
            services: builder.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };

        LibraryFeature.after_start(&state).await;

        let scans = repair_scans(db).await;
        assert_eq!(scans.len(), 1, "{backend:?}");
        assert_eq!(scans[0].state, JobState::Scheduled, "{backend:?}");
    }
}
