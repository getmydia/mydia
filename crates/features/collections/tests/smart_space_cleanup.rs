//! `Mydia.Jobs.SmartSpaceCleanup` worker, `30 5 * * *` cron, and `SmartSpace::run`
//! end-to-end on both SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_collections::smart_space::{RunOutcome, SMART_SPACE_CLEANUP, SmartSpace};
use mydia_collections::{CollectionsFeature, settings};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{Engine, JobState, Jobs};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap()
}

const TS: &str = "2026-11-01T12:00:00Z";
const WATCHED_OLD: &str = "2026-11-10T12:00:00Z";
const WATCHED_RECENT: &str = "2026-11-30T12:00:00Z";

struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .0
            .iter()
            .map(|(id, path)| LibraryPathData {
                id: id.to_string(),
                path: path.clone(),
                r#type: "series".to_owned(),
                monitored: true,
                scan_interval: None,
                last_scan_at: None,
                auto_organize: false,
                auto_import: false,
                write_nfo: false,
                auto_rename: false,
                tv_metadata_source: None,
            })
            .collect())
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|p| (*id, p.clone())))
            .collect())
    }
}

struct CleanupEnv {
    _db: TestDb,
    state: AppState,
    events: EventBus,
    jobs: Arc<Jobs>,
    root: tempfile::TempDir,
    lib_id: Uuid,
}

impl CleanupEnv {
    async fn new(backend: Backend, env: &[(&str, &str)]) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let env_map: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: env_map,
        };
        let config = ConfigHandle::new(load(&opts, &db).await.unwrap(), opts);
        let events = EventBus::new(64);
        let clock_impl = Arc::new(FixedClock::new(now()));
        let clock: Arc<dyn mydia_core::clock::Clock> = clock_impl;

        let root = tempfile::tempdir().unwrap();
        let lib_id = Uuid::new_v4();
        let root_path = root.path().display().to_string();
        execute_all(
            &db,
            &[&format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{lib_id}', '{root_path}', 'series', '{TS}', '{TS}')"
            )],
        )
        .await;

        let mut services = ServicesBuilder::default();
        CollectionsFeature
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
        let paths: Arc<dyn LibraryPathDirectory> =
            Arc::new(Roots(HashMap::from([(lib_id, root_path)])));
        services.insert(paths).unwrap();

        let state = AppState {
            db: db.clone(),
            events: events.clone(),
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(settings::defs()).unwrap()),
        };
        let jobs = Arc::new(Jobs::new(db, clock));
        Self {
            _db: test_db,
            state,
            events,
            jobs,
            root,
            lib_id,
        }
    }

    fn engine(&self) -> Engine {
        Engine::builder((*self.jobs).clone())
            .workers(CollectionsFeature.workers(&self.state))
            .cron(CollectionsFeature.cron())
            .node("test-node")
            .manual()
            .build()
            .unwrap()
    }

    async fn exec(&self, sql: &str) {
        execute_all(&self.state.db, &[sql]).await;
    }

    async fn user(&self, username: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO users (id, username, role, inserted_at, updated_at) \
             VALUES ('{id}', '{username}', 'user', '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn show(&self, title: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
             VALUES ('{id}', 'tv_show', '{title}', '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn episode(&self, show: Uuid, season: i32, number: i32) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, air_date, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {season}, {number}, '2026-10-01', true, '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn episode_file(&self, show: Uuid, episode: Uuid, rel: &str, bytes: usize) -> Uuid {
        let id = Uuid::new_v4();
        let disk_path = self.root.path().join(rel);
        std::fs::create_dir_all(disk_path.parent().unwrap()).unwrap();
        std::fs::write(&disk_path, vec![b'x'; bytes]).unwrap();
        self.exec(&format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, relative_path, size, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', '{episode}', '{}', '{rel}', {bytes}, '{TS}', '{TS}')",
            self.lib_id
        ))
        .await;
        id
    }

    async fn watched(&self, user: Uuid, episode: Uuid, at: &str) {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO playback_progress (id, user_id, episode_id, position_seconds, duration_seconds, completion_percentage, watched, last_watched_at, inserted_at, updated_at) \
             VALUES ('{id}', '{user}', '{episode}', 100, 100, 100, true, '{at}', '{TS}', '{TS}')"
        ))
        .await;
    }

    async fn file_trashed_reason(&self, file_id: Uuid) -> Option<String> {
        let row = self
            .state
            .db
            .conn()
            .query_one_raw(Statement::from_string(
                self.state.db.conn().get_database_backend(),
                format!("SELECT trashed_reason FROM media_files WHERE id = '{file_id}'"),
            ))
            .await
            .unwrap()
            .unwrap();
        row.try_get("", "trashed_reason").unwrap()
    }

    async fn episode_monitored(&self, ep_id: Uuid) -> bool {
        let row = self
            .state
            .db
            .conn()
            .query_one_raw(Statement::from_string(
                self.state.db.conn().get_database_backend(),
                format!("SELECT monitored FROM episodes WHERE id = '{ep_id}'"),
            ))
            .await
            .unwrap()
            .unwrap();
        row.try_get::<bool>("", "monitored").unwrap()
    }
}

fn drain_activities(
    rx: &mut tokio::sync::broadcast::Receiver<mydia_events::Envelope>,
) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    while let Ok(env) = rx.try_recv() {
        if env.topic == "activity.record" {
            let kind = env.payload["kind"].as_str().unwrap().to_owned();
            out.push((kind, env.payload.clone()));
        }
    }
    out
}

#[tokio::test]
async fn worker_trashes_eligible_episodes_unmonitors_and_records_events() {
    for backend in backends() {
        let env = CleanupEnv::new(
            backend,
            &[
                ("SMART_SPACE_ENABLED", "true"),
                ("SMART_SPACE_UNIT", "episode"),
                ("SMART_SPACE_GRACE_DAYS", "7"),
                ("SMART_SPACE_WATCHED_BY", "any"),
            ],
        )
        .await;
        let mut rx = env.events.subscribe_all();
        let user = env.user("alice").await;
        let show = env.show("Severance").await;
        let ep_due = env.episode(show, 1, 1).await;
        let ep_recent = env.episode(show, 1, 2).await;
        let file_due = env.episode_file(show, ep_due, "Show/S01E01.mkv", 128).await;
        let file_recent = env
            .episode_file(show, ep_recent, "Show/S01E02.mkv", 256)
            .await;
        env.watched(user, ep_due, WATCHED_OLD).await;
        env.watched(user, ep_recent, WATCHED_RECENT).await;

        let engine = env.engine();
        let inserted = env
            .jobs
            .insert(SMART_SPACE_CLEANUP.new_job(json!({})))
            .await
            .unwrap();
        assert!(!inserted.conflict);
        assert_eq!(inserted.job.queue, "maintenance");

        let ran = engine.run_once("maintenance").await.unwrap();
        assert_eq!(ran.len(), 1, "{backend:?}");

        let finished = env.jobs.get(inserted.job.id).await.unwrap().unwrap();
        assert_eq!(finished.state, JobState::Completed, "{backend:?}");

        // Due episode is trashed on disk & DB and unmonitored; recent one stays live & monitored.
        assert!(!env.root.path().join("Show/S01E01.mkv").exists());
        assert!(env.root.path().join("Show/S01E02.mkv").exists());
        assert_eq!(
            env.file_trashed_reason(file_due).await.as_deref(),
            Some("smart_space")
        );
        assert_eq!(env.file_trashed_reason(file_recent).await, None);
        assert!(!env.episode_monitored(ep_due).await);
        assert!(env.episode_monitored(ep_recent).await);

        let activities = drain_activities(&mut rx);
        let cleanup_evt = activities
            .iter()
            .find(|(k, _)| k == "smart_space.cleanup")
            .expect("smart_space.cleanup recorded");
        assert_eq!(cleanup_evt.1["metadata"]["file_count"], 1);
        assert_eq!(cleanup_evt.1["metadata"]["bytes"], 128);
        assert_eq!(cleanup_evt.1["resource_id"], show.to_string());

        let run_evt = activities
            .iter()
            .find(|(k, _)| k == "smart_space.run")
            .expect("smart_space.run recorded");
        assert_eq!(run_evt.1["metadata"]["cleanups"], 1);
        assert_eq!(run_evt.1["metadata"]["files"], 1);
        assert_eq!(run_evt.1["metadata"]["failed"], 0);
        assert_eq!(run_evt.1["metadata"]["bytes"], 128);
        assert_eq!(run_evt.1["metadata"]["capped"], false);
    }
}

#[tokio::test]
async fn worker_skips_when_selected_users_misconfigured_without_failing_job() {
    for backend in backends() {
        let env = CleanupEnv::new(
            backend,
            &[
                ("SMART_SPACE_ENABLED", "true"),
                ("SMART_SPACE_WATCHED_BY", "selected"),
                ("SMART_SPACE_SELECTED_USERS", "ghost_user"),
            ],
        )
        .await;
        let mut rx = env.events.subscribe_all();
        let show = env.show("Foundation").await;
        let ep = env.episode(show, 1, 1).await;
        let file = env
            .episode_file(show, ep, "Foundation/S01E01.mkv", 64)
            .await;

        let engine = env.engine();
        let inserted = env
            .jobs
            .insert(SMART_SPACE_CLEANUP.new_job(json!({})))
            .await
            .unwrap();
        let ran = engine.run_once("maintenance").await.unwrap();
        assert_eq!(ran.len(), 1, "{backend:?}");

        let finished = env.jobs.get(inserted.job.id).await.unwrap().unwrap();
        assert_eq!(finished.state, JobState::Completed, "{backend:?}");
        assert_eq!(env.file_trashed_reason(file).await, None);
        assert!(env.episode_monitored(ep).await);

        let activities = drain_activities(&mut rx);
        let warn_evt = activities
            .iter()
            .find(|(k, _)| k == "smart_space.misconfigured")
            .expect("smart_space.misconfigured recorded");
        assert_eq!(warn_evt.1["severity"], "warning");
    }
}

#[tokio::test]
async fn run_respects_cap_without_splitting_episode_groups() {
    for backend in backends() {
        let env = CleanupEnv::new(
            backend,
            &[
                ("SMART_SPACE_ENABLED", "true"),
                ("SMART_SPACE_UNIT", "season"),
                ("SMART_SPACE_GRACE_DAYS", "7"),
                ("SMART_SPACE_WATCHED_BY", "any"),
            ],
        )
        .await;
        let user = env.user("bob").await;

        // Show A season 1 has 2 files (exceeds cap=1 so skipped whole).
        let show_a = env.show("Show A").await;
        let a1 = env.episode(show_a, 1, 1).await;
        let a2 = env.episode(show_a, 1, 2).await;
        let fa1 = env.episode_file(show_a, a1, "A/S01E01.mkv", 100).await;
        let fa2 = env.episode_file(show_a, a2, "A/S01E02.mkv", 100).await;
        env.watched(user, a1, "2026-11-05T12:00:00Z").await;
        env.watched(user, a2, "2026-11-05T12:00:00Z").await;

        // Show B season 1 has 1 file (later eligible, fits cap=1, taken).
        let show_b = env.show("Show B").await;
        let b1 = env.episode(show_b, 1, 1).await;
        let fb1 = env.episode_file(show_b, b1, "B/S01E01.mkv", 50).await;
        env.watched(user, b1, WATCHED_OLD).await;

        let outcome = SmartSpace::from_state(&env.state)
            .run(Some(1))
            .await
            .unwrap();
        let RunOutcome::Completed(summary) = outcome else {
            panic!("expected Completed");
        };
        assert_eq!(summary.cleanups, 1, "{backend:?}");
        assert_eq!(summary.files, 1, "{backend:?}");
        assert_eq!(summary.bytes, 50, "{backend:?}");
        assert!(summary.capped, "{backend:?}");

        assert_eq!(env.file_trashed_reason(fa1).await, None);
        assert_eq!(env.file_trashed_reason(fa2).await, None);
        assert_eq!(
            env.file_trashed_reason(fb1).await.as_deref(),
            Some("smart_space")
        );
    }
}

#[tokio::test]
async fn cron_schedules_at_05_30_utc_and_dedupes_within_minute() {
    for backend in backends() {
        let env = CleanupEnv::new(backend, &[]).await;
        let engine = env.engine();

        // Not due at 05:29 UTC.
        let before = Utc.with_ymd_and_hms(2026, 12, 1, 5, 29, 0).unwrap();
        assert!(
            engine.cron_tick(before).await.unwrap().is_empty(),
            "{backend:?}"
        );

        // Due at 05:30 UTC, second tick in same minute is deduped.
        let at = Utc.with_ymd_and_hms(2026, 12, 1, 5, 30, 0).unwrap();
        let first = engine.cron_tick(at).await.unwrap();
        assert_eq!(first.len(), 1, "{backend:?}");
        assert!(!first[0].conflict, "{backend:?}");
        let second = engine
            .cron_tick(Utc.with_ymd_and_hms(2026, 12, 1, 5, 30, 45).unwrap())
            .await
            .unwrap();
        assert!(
            second.iter().all(|ins| ins.conflict),
            "{backend:?}: {second:?}"
        );
    }
}
