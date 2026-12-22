//! Import list workers, cron registration, scheduling, sync/auto-add and
//! enqueue helpers on SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use chrono::TimeDelta;
use common::{Env, insert_movie, now, trending_movies};
use mydia_db::harness::backends;
use mydia_http::Feature as _;
use mydia_import_lists::domain::{ImportListMediaType, ItemStatusFilter};
use mydia_import_lists::jobs::{
    AutoAddJobOptions, IMPORT_LIST_AUTO_ADD, IMPORT_LIST_SCHEDULER, IMPORT_LIST_SYNC,
    ImportListAutoAddWorker, ImportListSchedulerWorker, ImportListSyncWorker, SyncJobOptions,
    enqueue_auto_add, enqueue_scheduler, enqueue_sync,
};
use mydia_import_lists::{
    CreateImportListInput, ImportListSyncCompleted, ImportListView, ImportListsFeature,
    ImportListsService,
};
use mydia_jobs::{CronExpr, JobState, Outcome, Worker as _, WorkerDef};
use serde_json::json;
use uuid::Uuid;

fn list_input(name: &str, list_type: &str, enabled: bool, auto_add: bool) -> CreateImportListInput {
    CreateImportListInput {
        name: name.to_owned(),
        list_type: list_type.to_owned(),
        media_type: ImportListMediaType::Movie,
        enabled: Some(enabled),
        sync_interval: None,
        auto_add: Some(auto_add),
        monitored: None,
        list_url: None,
        config: None,
        quality_profile_id: None,
        library_path_id: None,
        target_collection_id: None,
    }
}

async fn create_list(
    svc: &ImportListsService,
    name: &str,
    list_type: &str,
    enabled: bool,
    auto_add: bool,
) -> ImportListView {
    svc.create_import_list(list_input(name, list_type, enabled, auto_add))
        .await
        .unwrap()
}

fn assert_worker_def(
    def: &WorkerDef,
    name: &str,
    queue: &str,
    attempts: i32,
    unique: Option<(u64, &[&str])>,
) {
    assert_eq!(def.name, name);
    assert_eq!(def.queue, queue);
    assert_eq!(def.max_attempts, attempts);
    match unique {
        None => assert_eq!(def.unique, None),
        Some((period, keys)) => {
            let opts = def.unique.unwrap();
            assert_eq!(opts.period, mydia_jobs::Period::Seconds(period));
            assert_eq!(opts.keys, keys);
        }
    }
}

#[tokio::test]
async fn registers_workers_cron_and_hook() {
    let env = Env::new(mydia_db::Backend::Sqlite).await;
    assert!(env.has_hook());

    let names: Vec<&str> = env.workers().iter().map(|w| w.def().name).collect();
    assert_eq!(
        names,
        [
            "Mydia.Jobs.ImportListScheduler",
            "Mydia.Jobs.ImportListSync",
            "Mydia.Jobs.ImportListAutoAdd",
        ]
    );
    assert_worker_def(
        &IMPORT_LIST_SCHEDULER,
        "Mydia.Jobs.ImportListScheduler",
        "maintenance",
        1,
        None,
    );
    assert_worker_def(
        &IMPORT_LIST_SYNC,
        "Mydia.Jobs.ImportListSync",
        "import_lists",
        3,
        Some((60, &["import_list_id"])),
    );
    assert_worker_def(
        &IMPORT_LIST_AUTO_ADD,
        "Mydia.Jobs.ImportListAutoAdd",
        "import_lists",
        3,
        Some((120, &["import_list_id"])),
    );

    let crons = ImportListsFeature.cron();
    assert_eq!(crons.len(), 1);
    assert_eq!(crons[0].expr, "*/15 * * * *");
    assert_eq!(crons[0].worker.name, "Mydia.Jobs.ImportListScheduler");
    CronExpr::parse(&crons[0].expr).unwrap();
    let _engine = env.engine();
}

#[tokio::test]
async fn scheduler_enqueues_only_due_enabled_lists_and_respects_flag() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let svc = env.service();
        let due = create_list(&svc, "Due", "tmdb_trending", true, false).await;
        let not_due = create_list(&svc, "Not due", "tmdb_popular", true, false).await;
        let disabled = create_list(&svc, "Disabled", "tmdb_upcoming", false, false).await;
        svc.mark_sync_success(not_due.id).await.unwrap();
        let _ = disabled;

        let worker = ImportListSchedulerWorker::new(svc.clone(), env.jobs.clone());
        assert_eq!(
            worker
                .perform(&Env::job(IMPORT_LIST_SCHEDULER.name, json!({})))
                .await,
            Outcome::Ok
        );
        let jobs = env.jobs_for(IMPORT_LIST_SYNC.name).await;
        assert_eq!(jobs.len(), 1, "{backend:?}");
        assert_eq!(jobs[0].queue, "import_lists");
        assert_eq!(jobs[0].max_attempts, 3);
        assert_eq!(jobs[0].state, JobState::Available);
        assert_eq!(
            jobs[0].args["import_list_id"],
            json!(due.id.to_string()),
            "{backend:?}"
        );
        assert_eq!(jobs[0].args["auto_add"], serde_json::Value::Null);

        // Unique on import_list_id for 60 seconds: a second tick does not
        // enqueue the still-due list again.
        assert_eq!(
            worker
                .perform(&Env::job(IMPORT_LIST_SCHEDULER.name, json!({})))
                .await,
            Outcome::Ok
        );
        assert_eq!(env.jobs_for(IMPORT_LIST_SYNC.name).await.len(), 1);

        // Feature off: no sync is enqueued.
        let off = Env::with_env(backend, &[("ENABLE_IMPORT_LISTS", "false")]).await;
        let off_svc = off.service();
        assert!(off_svc.ensure_enabled().is_err());
        let _ = create_list(&off_svc, "Due", "tmdb_trending", true, false).await;
        let worker = ImportListSchedulerWorker::new(off_svc, off.jobs.clone());
        assert_eq!(
            worker
                .perform(&Env::job(IMPORT_LIST_SCHEDULER.name, json!({})))
                .await,
            Outcome::Ok
        );
        assert!(off.jobs_for(IMPORT_LIST_SYNC.name).await.is_empty());
    }
}

#[tokio::test]
async fn sync_worker_syncs_links_publishes_and_enqueues_auto_add() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.relay.stub("/tmdb/movies/trending", trending_movies());
        env.relay.stub("/tmdb/movies/popular", trending_movies());
        env.relay
            .stub("/tmdb/movies/now_playing", trending_movies());
        let existing = insert_movie(&env, "Inception", Some(2010), None).await;
        let svc = env.service();
        let list = create_list(&svc, "Trending", "tmdb_trending", true, false).await;

        let mut events = env.state.events.subscribe::<ImportListSyncCompleted>();
        let worker = ImportListSyncWorker::new(svc.clone(), env.jobs.clone());
        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": list.id, "auto_add": true}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let event = events.try_recv().unwrap();
        assert_eq!(event.import_list_id, list.id);
        assert!(event.ok);
        assert_eq!(event.new_items, 2);
        assert_eq!(event.updated_items, 0);
        assert_eq!(event.total_items, 2);
        assert_eq!(event.error, None);

        let reloaded = svc.get_import_list(list.id).await.unwrap();
        assert!(reloaded.last_synced_at.is_some());
        assert_eq!(reloaded.sync_error, None);
        let items = svc
            .list_import_list_items(list.id, ItemStatusFilter::All, None, 0)
            .await
            .unwrap();
        assert_eq!(items.len(), 2);
        let matrix = items.iter().find(|i| i.tmdb_id == 603).unwrap();
        assert!(!matrix.in_library);
        let inception = items.iter().find(|i| i.tmdb_id == 27205).unwrap();
        assert!(inception.in_library);
        assert_eq!(inception.media_item_id, Some(existing));

        // `auto_add` in the args enqueued the auto-add worker.
        let auto_jobs = env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await;
        assert_eq!(auto_jobs.len(), 1, "{backend:?}");
        assert_eq!(
            auto_jobs[0].args["import_list_id"],
            json!(list.id.to_string())
        );
        assert_eq!(auto_jobs[0].queue, "import_lists");
        assert_eq!(auto_jobs[0].max_attempts, 3);

        // The list's own auto_add flag also enqueues it, with no arg override.
        let list_auto = create_list(&svc, "Popular", "tmdb_popular", true, true).await;
        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": list_auto.id}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let _ = events.try_recv().unwrap();
        let auto_jobs = env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await;
        assert_eq!(auto_jobs.len(), 2);
        assert!(
            auto_jobs
                .iter()
                .any(|j| j.args["import_list_id"] == json!(list_auto.id.to_string()))
        );

        // Neither flag: no auto-add job.
        let manual = create_list(&svc, "Now Playing", "tmdb_now_playing", true, false).await;
        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": manual.id, "auto_add": false}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let _ = events.try_recv().unwrap();
        assert_eq!(env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await.len(), 2);

        // A re-sync updates in place instead of duplicating items.
        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": list.id, "auto_add": false}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok);
        let event = events.try_recv().unwrap();
        assert_eq!(event.new_items, 0);
        assert_eq!(event.updated_items, 2);
        assert_eq!(
            svc.list_import_list_items(list.id, ItemStatusFilter::All, None, 0)
                .await
                .unwrap()
                .len(),
            2
        );
    }
}

#[tokio::test]
async fn sync_worker_records_failure_backoff_and_skips_missing_or_disabled() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.relay.fail("/tmdb/movies/trending", 400);
        let svc = env.service();
        let list = create_list(&svc, "Trending", "tmdb_trending", true, false).await;
        let mut events = env.state.events.subscribe::<ImportListSyncCompleted>();
        let worker = ImportListSyncWorker::new(svc.clone(), env.jobs.clone());

        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": list.id, "auto_add": true}),
            ))
            .await;
        assert!(matches!(outcome, Outcome::Error(_)), "{backend:?}");
        let event = events.try_recv().unwrap();
        assert_eq!(event.import_list_id, list.id);
        assert!(!event.ok);
        assert!(event.error.is_some());
        let reloaded = svc.get_import_list(list.id).await.unwrap();
        assert!(reloaded.last_synced_at.is_none());
        assert!(reloaded.sync_error.is_some());
        assert_eq!(reloaded.config["consecutive_failures"], 1);
        assert!(env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await.is_empty());

        let outcome = worker
            .perform(&Env::job(
                IMPORT_LIST_SYNC.name,
                json!({"import_list_id": list.id}),
            ))
            .await;
        assert!(matches!(outcome, Outcome::Error(_)));
        let reloaded = svc.get_import_list(list.id).await.unwrap();
        assert_eq!(reloaded.config["consecutive_failures"], 2);
        let _ = events.try_recv().unwrap();

        // Missing list is Ok and touches nothing.
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_SYNC.name,
                    json!({"import_list_id": Uuid::new_v4()}),
                ))
                .await,
            Outcome::Ok
        );
        // Missing arg also skips cleanly.
        assert_eq!(
            worker
                .perform(&Env::job(IMPORT_LIST_SYNC.name, json!({})))
                .await,
            Outcome::Ok
        );
        // Invalid id is a job error so a bad enqueue is visible.
        assert!(matches!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_SYNC.name,
                    json!({"import_list_id": "not-a-uuid"}),
                ))
                .await,
            Outcome::Error(_)
        ));

        // Disabled list: Ok and no provider call, item write, or auto-add.
        let disabled = create_list(&svc, "Popular", "tmdb_popular", false, true).await;
        let hits_before = env.relay.all_hits().len();
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_SYNC.name,
                    json!({"import_list_id": disabled.id, "auto_add": true}),
                ))
                .await,
            Outcome::Ok
        );
        assert_eq!(env.relay.all_hits().len(), hits_before);
        let reloaded = svc.get_import_list(disabled.id).await.unwrap();
        assert!(reloaded.last_synced_at.is_none());
        assert_eq!(reloaded.sync_error, None);
        assert!(
            svc.list_import_list_items(disabled.id, ItemStatusFilter::All, None, 0)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await.is_empty());
    }
}

#[tokio::test]
async fn auto_add_worker_handles_missing_list_and_processes_pending() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.relay.stub(
            "/tmdb/movies/424242",
            common::movie_metadata(424_242, "Halcyon Fields"),
        );
        let svc = env.service();
        let list = create_list(&svc, "Auto", "tmdb_trending", true, true).await;
        let (item, _) = svc
            .upsert_import_list_item(list.id, 424_242, "Halcyon Fields", Some(2024), None, now())
            .await
            .unwrap();
        let worker = ImportListAutoAddWorker::new(svc.clone());

        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_AUTO_ADD.name,
                    json!({"import_list_id": Uuid::new_v4()}),
                ))
                .await,
            Outcome::Ok
        );
        assert_eq!(
            worker
                .perform(&Env::job(
                    IMPORT_LIST_AUTO_ADD.name,
                    json!({"import_list_id": list.id}),
                ))
                .await,
            Outcome::Ok
        );
        let reloaded = svc.get_import_list_item(item.id).await.unwrap();
        assert_eq!(
            reloaded.status,
            mydia_import_lists::domain::ImportListItemStatus::Added
        );
        assert!(reloaded.media_item_id.is_some());
        assert_eq!(
            reloaded.effective_status,
            mydia_import_lists::domain::EffectiveItemStatus::InLibrary
        );
    }
}

#[tokio::test]
async fn enqueue_helpers_apply_unique_and_scheduling_options() {
    let env = Env::new(mydia_db::Backend::Sqlite).await;
    let id = Uuid::new_v4();

    let first = enqueue_sync(
        &env.jobs,
        id,
        SyncJobOptions {
            auto_add: Some(true),
            schedule_in: Some(30),
        },
    )
    .await
    .unwrap();
    assert!(!first.conflict);
    assert_eq!(first.job.worker, IMPORT_LIST_SYNC.name);
    assert_eq!(first.job.queue, "import_lists");
    assert_eq!(first.job.max_attempts, 3);
    assert_eq!(
        first.job.args,
        json!({"import_list_id": id.to_string(), "auto_add": true})
    );
    assert_eq!(first.job.scheduled_at, now() + TimeDelta::seconds(30));
    assert_eq!(first.job.state, JobState::Scheduled);

    let second = enqueue_sync(
        &env.jobs,
        id,
        SyncJobOptions {
            auto_add: Some(false),
            schedule_in: None,
        },
    )
    .await
    .unwrap();
    assert!(second.conflict);
    assert_eq!(second.job.id, first.job.id);
    assert_eq!(env.jobs_for(IMPORT_LIST_SYNC.name).await.len(), 1);

    let auto_first = enqueue_auto_add(
        &env.jobs,
        id,
        AutoAddJobOptions {
            schedule_in: Some(10),
        },
    )
    .await
    .unwrap();
    assert!(!auto_first.conflict);
    assert_eq!(auto_first.job.worker, IMPORT_LIST_AUTO_ADD.name);
    assert_eq!(auto_first.job.queue, "import_lists");
    assert_eq!(auto_first.job.max_attempts, 3);
    assert_eq!(
        auto_first.job.args,
        json!({"import_list_id": id.to_string()})
    );
    assert_eq!(auto_first.job.scheduled_at, now() + TimeDelta::seconds(10));
    let auto_second = enqueue_auto_add(&env.jobs, id, AutoAddJobOptions::default())
        .await
        .unwrap();
    assert!(auto_second.conflict);
    assert_eq!(auto_second.job.id, auto_first.job.id);
    assert_eq!(env.jobs_for(IMPORT_LIST_AUTO_ADD.name).await.len(), 1);

    let scheduler = enqueue_scheduler(&env.jobs).await.unwrap();
    assert_eq!(scheduler.job.worker, IMPORT_LIST_SCHEDULER.name);
    assert_eq!(scheduler.job.queue, "maintenance");
    assert_eq!(scheduler.job.max_attempts, 1);
}

#[tokio::test]
async fn tmdb_provider_retries_transient_errors() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.relay.stub("/tmdb/movies/popular", trending_movies());
        env.relay.fail_times("/tmdb/movies/popular", 503, 2);
        let config = env.state.config.current();
        let net = mydia_net::Client::new(&config);
        let items = mydia_import_lists::provider::tmdb::fetch_items(
            &net,
            &config,
            "tmdb_popular",
            "movie",
            None,
        )
        .await
        .unwrap();
        assert!(!items.is_empty());
        assert_eq!(env.relay.hits("/tmdb/movies/popular"), 3);
    }
}
