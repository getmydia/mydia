//! `EventCleanup` and `UpdateCheck` workers and cron schedules, on SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{CronExpr, JobState, Jobs, Outcome, Worker as _};
use mydia_net::Client;
use mydia_system::entities::{error_tracker_meta, events};
use mydia_system::hooks::InstallIdStore;
use mydia_system::jobs::{
    EVENT_CLEANUP, EventCleanup, UPDATE_CHECK, UpdateCheck, enqueue_after_boot,
};
use mydia_system::update_check::{self, AvailableUpdate, RunOutcome, UpdateCheckSlot};
use mydia_system::{System, SystemFeature};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

async fn config(test_db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts)
}

async fn insert_event(test_db: &TestDb, inserted_at: DateTime<Utc>) -> Uuid {
    let id = Uuid::new_v4();
    events::ActiveModel {
        id: Set(DbUuid(id)),
        category: Set("media".to_owned()),
        r#type: Set("media_item.added".to_owned()),
        actor_type: Set(Some("system".to_owned())),
        actor_id: Set(Some("test".to_owned())),
        resource_type: Set(None),
        resource_id: Set(None),
        severity: Set("info".to_owned()),
        metadata: Set(Some("{}".to_owned())),
        inserted_at: Set(UtcSeconds::new(inserted_at)),
    }
    .insert(test_db.db().conn())
    .await
    .unwrap();
    id
}

async fn fake_relay(status: StatusCode, body: Value) -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let captured = seen.clone();
    let router = Router::new().route(
        "/update-check",
        post(move |axum::Json(payload): axum::Json<Value>| {
            captured.lock().unwrap().push(payload);
            let body = body.clone();
            async move { (status, axum::Json(body)) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), seen)
}

fn dummy_job(worker: &str, args: Value, now: DateTime<Utc>) -> mydia_jobs::Job {
    mydia_jobs::Job {
        id: 1,
        state: JobState::Executing,
        queue: "maintenance".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: json!({}),
        tags: vec![],
        errors: vec![],
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        inserted_at: now,
        scheduled_at: now,
        attempted_at: Some(now),
        attempted_by: vec![],
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

#[tokio::test]
async fn system_registers_workers_and_cron_schedules() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config: config(&test_db, &[]).await,
        clock: Arc::new(FixedClock::new(now)),
        services: ServicesBuilder::default().build(),
        settings: Arc::new(SettingsRegistry::new(SystemFeature.settings()).unwrap()),
    };
    let workers = SystemFeature.workers(&state);
    let names: Vec<&str> = workers.iter().map(|w| w.def().name).collect();
    assert_eq!(names, ["Mydia.Jobs.EventCleanup", "Mydia.Jobs.UpdateCheck"]);
    assert_eq!(EVENT_CLEANUP.queue, "maintenance");
    assert_eq!(EVENT_CLEANUP.max_attempts, 3);
    assert_eq!(UPDATE_CHECK.queue, "maintenance");
    assert_eq!(UPDATE_CHECK.max_attempts, 1);

    let crons = SystemFeature.cron();
    assert_eq!(crons.len(), 2);
    assert_eq!(crons[0].expr, "0 2 * * 0");
    assert_eq!(crons[0].worker.name, "Mydia.Jobs.EventCleanup");
    assert_eq!(crons[1].expr, "0 6 * * 1");
    assert_eq!(crons[1].worker.name, "Mydia.Jobs.UpdateCheck");
    for entry in &crons {
        CronExpr::parse(&entry.expr).unwrap();
    }
}

#[tokio::test]
async fn event_cleanup_deletes_events_older_than_90_days() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let old_id = insert_event(&test_db, now - TimeDelta::days(91)).await;
        let boundary_id = insert_event(&test_db, now - TimeDelta::days(89)).await;
        let fresh_id = insert_event(&test_db, now).await;

        let clock = Arc::new(FixedClock::new(now));
        let worker = EventCleanup::new(System::new(test_db.db().clone(), clock));
        let job = dummy_job(EVENT_CLEANUP.name, json!({}), now);
        assert_eq!(worker.perform(&job).await, Outcome::Ok);

        assert!(
            events::Entity::find_by_id(DbUuid(old_id))
                .one(test_db.db().conn())
                .await
                .unwrap()
                .is_none(),
            "{backend:?}"
        );
        assert!(
            events::Entity::find_by_id(DbUuid(boundary_id))
                .one(test_db.db().conn())
                .await
                .unwrap()
                .is_some(),
            "{backend:?}"
        );
        assert!(
            events::Entity::find_by_id(DbUuid(fresh_id))
                .one(test_db.db().conn())
                .await
                .unwrap()
                .is_some(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn update_check_schedules_spread_and_fetches_latest() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let clock = Arc::new(FixedClock::new(now));
        let jobs = Arc::new(Jobs::new(test_db.db().clone(), clock));
        let slot = Arc::new(UpdateCheckSlot::default());

        let (relay, seen) = fake_relay(
            StatusCode::OK,
            json!({
                "latest_version": "99.0.0",
                "release_url": "https://github.com/example/mydia/releases/tag/v99.0.0"
            }),
        )
        .await;
        let cfg = config(&test_db, &[("METADATA_RELAY_URL", &relay)]).await;

        let worker = UpdateCheck::new(
            test_db.db().clone(),
            cfg.clone(),
            Some(jobs.clone()),
            Some(slot.clone()),
        );

        // Non-spread run reschedules itself randomly within 24 hours.
        let cron_job = dummy_job(UPDATE_CHECK.name, json!({}), now);
        assert_eq!(worker.perform(&cron_job).await, Outcome::Ok);
        assert!(seen.lock().unwrap().is_empty());

        let scheduled = jobs
            .history(&mydia_jobs::HistoryFilter {
                worker: Some(UPDATE_CHECK.name.to_owned()),
                state: Some(JobState::Scheduled),
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 1, "{backend:?}");
        assert_eq!(scheduled[0].args, json!({ "spread": true }));
        let delta = (scheduled[0].scheduled_at - now).num_seconds();
        assert!((1..=86_400).contains(&delta), "{delta}");

        // Spread run hits the relay and caches the newer release.
        assert_eq!(worker.perform(&scheduled[0]).await, Outcome::Ok);
        let payloads = seen.lock().unwrap().clone();
        assert_eq!(payloads.len(), 1);
        let install_id = payloads[0]["install_id"].as_str().unwrap();
        assert_eq!(install_id.len(), 64);
        assert!(install_id.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            payloads[0]["version"],
            mydia_system::compat::release_version()
        );
        assert_eq!(payloads[0]["arch"], std::env::consts::ARCH);
        assert_eq!(
            payloads[0]["db"],
            match backend {
                mydia_db::Backend::Sqlite => "sqlite",
                mydia_db::Backend::Postgres => "postgres",
            }
        );

        let update = update_check::available_update(&cfg.current(), &slot).unwrap();
        assert_eq!(update.version, "99.0.0");
        assert_eq!(
            update.url.as_deref(),
            Some("https://github.com/example/mydia/releases/tag/v99.0.0")
        );

        // Second run reuses the exact same install_id.
        assert_eq!(worker.perform(&scheduled[0]).await, Outcome::Ok);
        let second_install_id = seen.lock().unwrap()[1]["install_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_eq!(second_install_id, install_id);

        // Non-https release_url is dropped (Elixir security check).
        let (bad_url_relay, _) = fake_relay(
            StatusCode::OK,
            json!({
                "latest_version": "99.1.0",
                "release_url": "javascript:alert(1)"
            }),
        )
        .await;
        let net = Client::direct();
        let outcome = update_check::run_against(
            test_db.db(),
            &cfg.current(),
            &net,
            &bad_url_relay,
            Some(&slot),
        )
        .await;
        match outcome {
            RunOutcome::Checked(Some(u)) => {
                assert_eq!(u.version, "99.1.0");
                assert_eq!(u.url, None);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        // Same or older version is not reported as an available update.
        assert!(update_check::available_update_against(&cfg.current(), &slot, "99.1.0").is_none());
        assert!(update_check::available_update_against(&cfg.current(), &slot, "100.0.0").is_none());

        // Disabled forgets the stored update and skips the HTTP call.
        let disabled_cfg = config(
            &test_db,
            &[
                ("UPDATE_CHECK_ENABLED", "false"),
                ("METADATA_RELAY_URL", &relay),
            ],
        )
        .await;
        assert_eq!(
            update_check::run(test_db.db(), &disabled_cfg.current(), &net, Some(&slot)).await,
            RunOutcome::Disabled
        );
        assert!(slot.get().is_none());
    }
}

#[tokio::test]
async fn release_version_is_bare_and_compared_as_clean_semver() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let cfg = config(&test_db, &[]).await;
    let version = mydia_system::compat::release_version();
    assert!(!version.is_empty());
    assert!(!version.contains('*'), "{version}");

    let slot = UpdateCheckSlot::default();
    let check = |latest: &str, current: &str| {
        slot.set(Some(AvailableUpdate {
            version: latest.to_owned(),
            url: None,
        }));
        update_check::available_update_against(&cfg.current(), &slot, current)
            .map(|update| update.version)
    };

    // The bare version is a valid semver baseline: the same version is not
    // newer, a newer one is reported.
    assert_eq!(check(version, version), None);
    assert_eq!(check("99.0.0", version), Some("99.0.0".to_owned()));
    // Older releases and prereleases of the same version are ignored.
    assert_eq!(check("99.0.0", "99.1.0"), None);
    assert_eq!(check("99.1.0-rc.1", "99.1.0"), None);
}

#[tokio::test]
async fn update_check_reuses_adopted_install_id_from_config_settings() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let adopted = "0123456789abcdef".repeat(4);
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at) \
                 VALUES ('8d3a9f3e-4c1b-4c6e-9e2b-111122223333', 'update_check.install_id', '{adopted}', 'general', '2026-08-18T21:01:36Z', '2026-08-18T21:01:36Z')"
            )],
        )
        .await;

        let cfg = config(&test_db, &[]).await;
        let resolved = update_check::install_id(test_db.db(), &cfg.current())
            .await
            .unwrap();
        assert_eq!(resolved, adopted, "{backend:?}");
    }
}

#[tokio::test]
async fn update_check_persists_new_install_id_through_hook() {
    struct RecordingStore {
        seen: Arc<Mutex<Vec<String>>>,
        fail: bool,
    }

    #[async_trait::async_trait]
    impl InstallIdStore for RecordingStore {
        async fn store_install_id(&self, id: &str) -> Result<(), String> {
            self.seen.lock().unwrap().push(id.to_owned());
            if self.fail {
                Err("settings write failed".to_owned())
            } else {
                Ok(())
            }
        }
    }

    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let cfg = config(&test_db, &[]).await;
        let store = RecordingStore {
            seen: Arc::new(Mutex::new(Vec::new())),
            fail: false,
        };
        let id = update_check::install_id_with(test_db.db(), &cfg.current(), Some(&store))
            .await
            .unwrap();
        assert_eq!(id.len(), 64, "{backend:?}");
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        let seen = store.seen.lock().unwrap().clone();
        assert_eq!(seen, vec![id.clone()], "{backend:?}");
        assert!(
            error_tracker_meta::Entity::find_by_id("update_check.install_id".to_owned())
                .one(test_db.db().conn())
                .await
                .unwrap()
                .is_none(),
            "a successful hook write must not touch error_tracker_meta ({backend:?})"
        );

        // A failing hook falls back to error_tracker_meta so it still reports.
        let fresh = TestDb::migrated(backend).await;
        let fresh_cfg = config(&fresh, &[]).await;
        let failing = RecordingStore {
            seen: Arc::new(Mutex::new(Vec::new())),
            fail: true,
        };
        let fallback =
            update_check::install_id_with(fresh.db(), &fresh_cfg.current(), Some(&failing))
                .await
                .unwrap();
        let row = error_tracker_meta::Entity::find_by_id("update_check.install_id".to_owned())
            .one(fresh.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.value, fallback, "{backend:?}");
    }
}

#[tokio::test]
async fn update_check_enqueue_after_boot_schedules_job() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let jobs = Jobs::new(test_db.db().clone(), Arc::new(FixedClock::new(now)));
        enqueue_after_boot(&jobs).await;

        let scheduled = jobs
            .history(&mydia_jobs::HistoryFilter {
                worker: Some(UPDATE_CHECK.name.to_owned()),
                state: Some(JobState::Scheduled),
                limit: 10,
                offset: 0,
            })
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 1, "{backend:?}");
        assert_eq!(scheduled[0].args, json!({ "spread": true }));
        let delta = (scheduled[0].scheduled_at - now).num_seconds();
        assert!((601..=3600).contains(&delta), "{delta}");
    }
}
