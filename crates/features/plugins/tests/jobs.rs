//! Oban worker execution-path tests for the plugins slice: PluginLogCleanup,
//! PluginScheduler (against a live wasmtime guest pool), PluginUpdateCheck,
//! ShelfFill and Mydia.Plugins.Notifier.Delivery.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::items_after_statements,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::needless_pass_by_value,
    clippy::unreadable_literal,
    unused_qualifications,
    reason = "test: setup failures must fail the test"
)]

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::{Accounts, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::auth::Role;
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::harness::{TestDb, backends};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_jobs::{Job, JobState, Outcome, Worker};
use mydia_plugins::error::PluginError;
use mydia_plugins::hooks::DefaultHooks;
use mydia_plugins::instances::{self, InstanceChanges};
use mydia_plugins::jobs;
use mydia_plugins::logs::{self, NewLog};
use mydia_plugins::runtime::{ContractVersion, GuestCall, GuestCallResult, GuestRuntime};
use mydia_plugins::shelves;
use mydia_plugins::{PluginsService, WasmtimeRuntime};
use serde_json::{Value, json};
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const HOST_FNS: &[u8] = include_bytes!("fixtures/host_fns_fixture.wasm");
const SHELF_V17: &[u8] = include_bytes!("fixtures/shelf_fixture_v17.wasm");

struct FakeRuntime {
    running: Mutex<HashSet<String>>,
    response: Mutex<Value>,
    calls: AtomicBool,
}

impl FakeRuntime {
    fn new(response: Value) -> Arc<Self> {
        Arc::new(Self {
            running: Mutex::new(HashSet::new()),
            response: Mutex::new(response),
            calls: AtomicBool::new(false),
        })
    }
}

#[async_trait]
impl GuestRuntime for FakeRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(&self, slug: &str, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        self.running.lock().unwrap().insert(slug.to_owned());
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, slug: &str) {
        self.running.lock().unwrap().remove(slug);
    }

    fn running(&self, slug: &str) -> bool {
        self.running.lock().unwrap().contains(slug)
    }

    fn contract_version(&self, slug: &str) -> Option<ContractVersion> {
        self.running(slug).then_some(ContractVersion::V18)
    }

    async fn call(&self, _call: GuestCall) -> Result<GuestCallResult, PluginError> {
        self.calls.store(true, Ordering::SeqCst);
        let response = self.response.lock().unwrap().clone();
        Ok(GuestCallResult::Json(response))
    }
}

struct Fixture {
    state: AppState,
    service: Arc<PluginsService>,
    db: TestDb,
    clock: Arc<FixedClock>,
}

fn state_for(
    db: mydia_db::Db,
    config: ConfigHandle,
    clock: Arc<FixedClock>,
    service: Arc<PluginsService>,
) -> AppState {
    let mut services = ServicesBuilder::default();
    services.insert::<PluginsService>(service).unwrap();
    AppState {
        db,
        events: mydia_events::EventBus::new(16),
        config,
        clock,
        services: services.build(),
        settings: Arc::new(mydia_config::SettingsRegistry::default()),
    }
}

async fn fixture(
    backend: mydia_db::Backend,
    yaml: Option<&str>,
    runtime: Arc<dyn GuestRuntime>,
) -> Fixture {
    let test_db = TestDb::migrated(backend).await;
    let env = HashMap::from([
        ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
        ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
        ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
    ]);
    let config_file = if let Some(content) = yaml {
        let path = std::env::temp_dir().join(format!("mydia-plugins-jobs-{}.yml", Uuid::new_v4()));
        std::fs::write(&path, content).unwrap();
        path
    } else {
        std::path::PathBuf::from("/nonexistent/mydia-plugins-config.yml")
    };
    let opts = LoadOptions { config_file, env };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
    ));
    let events = mydia_events::EventBus::new(32);
    let hooks = Arc::new(DefaultHooks::new(
        test_db.db().clone(),
        clock.clone(),
        events.clone(),
        config.clone(),
    ));
    let service = Arc::new(PluginsService::new(
        test_db.db().clone(),
        config.clone(),
        events,
        clock.clone(),
        hooks,
        runtime.clone(),
    ));
    service.bind_backend();
    let state = state_for(test_db.db().clone(), config, clock.clone(), service.clone());
    Fixture {
        state,
        service,
        db: test_db,
        clock,
    }
}

fn job(worker: &str, args: Value) -> Job {
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        inserted_at: now,
        scheduled_at: now,
        attempted_at: Some(now),
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

fn worker_by_name<'a>(workers: &'a [Arc<dyn Worker>], name: &str) -> &'a Arc<dyn Worker> {
    workers
        .iter()
        .find(|w| w.def().name == name)
        .unwrap_or_else(|| panic!("missing worker {name}"))
}

fn basic_manifest(slug: &str, extra: Value) -> Value {
    let mut manifest = json!({
        "slug": slug,
        "name": "Job Plugin",
        "version": "1.0.0",
        "description": "Job test plugin",
        "author": "Mydia",
        "capabilities": {"events:subscribe": ["media_item.added"]}
    });
    if let (Some(base), Some(extra)) = (manifest.as_object_mut(), extra.as_object()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    manifest
}

#[tokio::test]
async fn plugin_log_cleanup_worker_prunes_by_age_and_invocation_cap() {
    for backend in backends() {
        let runtime = FakeRuntime::new(json!({}));
        let f = fixture(backend, None, runtime).await;
        let slug = "cleanup-plugin";
        // Two invocations: "old" at t0 (to be age-pruned) and "keep"/"drop" at
        // t0+1day and t0+2days (drop is older by invocation timestamp).
        logs::create(
            f.db.db(),
            f.clock.as_ref(),
            NewLog {
                plugin_config_id: None,
                slug: slug.to_owned(),
                invocation_id: "old".to_owned(),
                source: "guest".to_owned(),
                level: "info".to_owned(),
                message: Some("old".to_owned()),
                metadata: None,
                test_run: false,
                instance_id: None,
            },
        )
        .await
        .unwrap();
        f.clock.advance(TimeDelta::days(1));
        logs::create(
            f.db.db(),
            f.clock.as_ref(),
            NewLog {
                plugin_config_id: None,
                slug: slug.to_owned(),
                invocation_id: "drop".to_owned(),
                source: "guest".to_owned(),
                level: "info".to_owned(),
                message: Some("drop".to_owned()),
                metadata: None,
                test_run: false,
                instance_id: None,
            },
        )
        .await
        .unwrap();
        f.clock.advance(TimeDelta::days(1));
        logs::create(
            f.db.db(),
            f.clock.as_ref(),
            NewLog {
                plugin_config_id: None,
                slug: slug.to_owned(),
                invocation_id: "keep".to_owned(),
                source: "guest".to_owned(),
                level: "info".to_owned(),
                message: Some("keep".to_owned()),
                metadata: None,
                test_run: false,
                instance_id: None,
            },
        )
        .await
        .unwrap();

        let workers = jobs::workers(&f.state);
        let worker = worker_by_name(&workers, "Mydia.Jobs.PluginLogCleanup");
        let outcome = worker
            .perform(&job(
                "Mydia.Jobs.PluginLogCleanup",
                json!({"max_age_days": 1, "max_invocations_per_plugin": 1}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let rows = logs::recent(f.db.db(), slug, None, None, 100)
            .await
            .unwrap();
        let invocations: Vec<&str> = rows.iter().map(|r| r.invocation_id.as_str()).collect();
        assert_eq!(invocations, vec!["keep"]);
    }
}

#[tokio::test]
async fn plugin_scheduler_worker_ticks_live_guest_pool_and_records_schedule() {
    for backend in backends() {
        let runtime: Arc<dyn GuestRuntime> = WasmtimeRuntime::new();
        let f = fixture(backend, None, runtime).await;
        let slug = "sched-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "schedule:interval": []
                },
                "schedule": {"interval_minutes": 5}
            }),
        );
        f.service
            .install_sideload(manifest, HOST_FNS.to_vec(), true, None)
            .await
            .unwrap();
        let instance = instances::default_instance(f.db.db(), slug)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(instance.last_scheduled_at, None);

        let workers = jobs::workers(&f.state);
        let worker = worker_by_name(&workers, "Mydia.Jobs.PluginScheduler");
        let outcome = worker
            .perform(&job("Mydia.Jobs.PluginScheduler", json!({})))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let after = instances::get(f.db.db(), instance.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.last_scheduled_at, Some(f.clock.now()));
        assert_eq!(after.schedule_failures, 0);

        // Not due again inside the 5 minute interval.
        f.clock.advance(TimeDelta::minutes(1));
        let outcome = worker
            .perform(&job("Mydia.Jobs.PluginScheduler", json!({})))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let still = instances::get(f.db.db(), instance.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            still.last_scheduled_at,
            Some(DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap())
        );
    }
}

#[tokio::test]
async fn plugin_update_check_worker_runs_without_sources_and_with_unreachable_source() {
    for backend in backends() {
        let runtime = FakeRuntime::new(json!({}));
        let f = fixture(
            backend,
            Some("plugins:\n  index_url: http://127.0.0.1:9/index.json\n"),
            runtime,
        )
        .await;
        let workers = jobs::workers(&f.state);
        let worker = worker_by_name(&workers, "Mydia.Jobs.PluginUpdateCheck");
        // No installed plugins: short-circuits cleanly.
        assert_eq!(
            worker
                .perform(&job("Mydia.Jobs.PluginUpdateCheck", json!({})))
                .await,
            Outcome::Ok
        );

        // Installed plugin + unreachable/blocked official index: the worker logs
        // the failed fetch and still completes successfully.
        let manifest = basic_manifest("update-plugin", json!({"version": "1.0.0"}));
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        assert_eq!(
            worker
                .perform(&job("Mydia.Jobs.PluginUpdateCheck", json!({})))
                .await,
            Outcome::Ok
        );
    }
}

#[tokio::test]
async fn shelf_fill_worker_fills_live_guest_shelf() {
    for backend in backends() {
        let runtime: Arc<dyn GuestRuntime> = WasmtimeRuntime::new();
        let f = fixture(backend, None, runtime).await;
        let slug = "shelf-worker";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {
                    "events:subscribe": ["media_item.added"],
                    "surfaces:shelf": true
                },
                "shelves": [{
                    "key": "rec",
                    "title": "Recommended",
                    "placement": "home",
                    "scope": "user",
                    "ttl_seconds": 7200
                }]
            }),
        );
        f.service
            .install_sideload(manifest, SHELF_V17.to_vec(), true, None)
            .await
            .unwrap();
        let accounts = Accounts::new(f.db.db().clone(), f.clock.clone(), f.state.events.clone());
        let user = accounts
            .create_user(NewUser {
                username: format!("u{}", &Uuid::new_v4().simple().to_string()[..8]),
                email: Some(format!("u{}@example.com", Uuid::new_v4().simple())),
                display_name: None,
                role: Role::User,
                password: Some("password1".to_owned()),
            })
            .await
            .unwrap();
        let views = f.service.shelves_for_user(user.id, "home").await.unwrap();
        assert_eq!(views.len(), 1);
        let shelf_id = views[0].shelf.id;
        assert!(shelves::is_stale(&views[0].shelf, f.clock.now()));

        let workers = jobs::workers(&f.state);
        let worker = worker_by_name(&workers, "Mydia.Jobs.ShelfFill");
        assert_eq!(
            worker
                .perform(&job("Mydia.Jobs.ShelfFill", json!({})))
                .await,
            Outcome::Cancel("missing shelf_id".to_owned())
        );
        assert_eq!(
            worker
                .perform(&job(
                    "Mydia.Jobs.ShelfFill",
                    json!({"shelf_id": Uuid::new_v4().to_string()})
                ))
                .await,
            Outcome::Ok
        );
        assert_eq!(
            worker
                .perform(&job(
                    "Mydia.Jobs.ShelfFill",
                    json!({"shelf_id": shelf_id.to_string()})
                ))
                .await,
            Outcome::Ok
        );
        let filled = shelves::get_shelf(f.db.db(), shelf_id)
            .await
            .unwrap()
            .unwrap();
        assert!(filled.filled_at.is_some());
        assert!(!shelves::is_stale(&filled, f.clock.now()));
    }
}

#[tokio::test]
async fn notifier_delivery_worker_delivers_and_cancels() {
    for backend in backends() {
        let runtime = FakeRuntime::new(json!({"delivered": true}));
        let fake = runtime.clone();
        let f = fixture(backend, None, runtime).await;
        let slug = "notify-plugin";
        let manifest = basic_manifest(
            slug,
            json!({
                "capabilities": {"events:subscribe": ["media_item.added"]},
                "delivery": "durable",
                "settings_schema": [
                    {"key": "webhook_url", "type": "url", "label": "Webhook URL", "required": true}
                ]
            }),
        );
        f.service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
        let instance = instances::default_instance(f.db.db(), slug)
            .await
            .unwrap()
            .unwrap();
        let workers = jobs::workers(&f.state);
        let worker = worker_by_name(&workers, "Mydia.Plugins.Notifier.Delivery");

        // No webhook_url on the instance: cancelled.
        assert_eq!(
            worker
                .perform(&job(
                    "Mydia.Plugins.Notifier.Delivery",
                    json!({
                        "slug": slug,
                        "instance_id": instance.id.to_string(),
                        "payload": {"event": "media_item.added"}
                    })
                ))
                .await,
            Outcome::Cancel("no webhook_url configured".to_owned())
        );
        assert!(!fake.calls.load(Ordering::SeqCst));

        let updated = instances::update(
            f.db.db(),
            &instance,
            InstanceChanges {
                settings: Some(
                    json!({"webhook_url": "http://127.0.0.1/hook"})
                        .as_object()
                        .unwrap()
                        .clone(),
                ),
                ..InstanceChanges::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(updated.id, instance.id);

        assert_eq!(
            worker
                .perform(&job(
                    "Mydia.Plugins.Notifier.Delivery",
                    json!({
                        "slug": slug,
                        "instance_id": instance.id.to_string(),
                        "payload": {"event": "media_item.added"}
                    })
                ))
                .await,
            Outcome::Ok
        );
        assert!(fake.calls.load(Ordering::SeqCst));

        // Missing instance cancels.
        assert!(matches!(
            worker
                .perform(&job(
                    "Mydia.Plugins.Notifier.Delivery",
                    json!({
                        "slug": slug,
                        "instance_id": Uuid::new_v4().to_string(),
                        "payload": {}
                    })
                ))
                .await,
            Outcome::Cancel(_)
        ));
        // Missing slug cancels.
        assert!(matches!(
            worker
                .perform(&job("Mydia.Plugins.Notifier.Delivery", json!({})))
                .await,
            Outcome::Cancel(_)
        ));
    }
}
