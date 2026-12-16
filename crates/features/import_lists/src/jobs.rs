//! Workers, cron and enqueue helpers for `import_lists`.
//!
//! Ports `Mydia.Jobs.ImportListScheduler`, `Mydia.Jobs.ImportListSync` and
//! `Mydia.Jobs.ImportListAutoAdd` with their Oban options.

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Inserted, Job, Jobs, JobsError, Outcome, Unique, Worker, WorkerDef};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::ImportListsError;
use crate::service::ImportListsService;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 1`.
pub const IMPORT_LIST_SCHEDULER: WorkerDef = WorkerDef::new("Mydia.Jobs.ImportListScheduler")
    .queue("maintenance")
    .max_attempts(1);

/// `use Oban.Worker, queue: :import_lists, max_attempts: 3, unique: [period:
/// 60, keys: [:import_list_id]]`.
pub const IMPORT_LIST_SYNC: WorkerDef = WorkerDef::new("Mydia.Jobs.ImportListSync")
    .queue("import_lists")
    .max_attempts(3)
    .unique(Unique::new().period(60).keys(&["import_list_id"]));

/// `use Oban.Worker, queue: :import_lists, max_attempts: 3, unique: [period:
/// 120, keys: [:import_list_id]]`.
pub const IMPORT_LIST_AUTO_ADD: WorkerDef = WorkerDef::new("Mydia.Jobs.ImportListAutoAdd")
    .queue("import_lists")
    .max_attempts(3)
    .unique(Unique::new().period(120).keys(&["import_list_id"]));

/// Options for [`enqueue_sync`] (`ImportListSync.enqueue/2`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncJobOptions {
    /// Per-job override for the list's `auto_add`.
    pub auto_add: Option<bool>,
    /// Schedule the job this many seconds from now (`schedule_in:`).
    pub schedule_in: Option<i64>,
}

/// Options for [`enqueue_auto_add`] (`ImportListAutoAdd.enqueue/2`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoAddJobOptions {
    /// Schedule the job this many seconds from now (`schedule_in:`).
    pub schedule_in: Option<i64>,
}

/// `ImportListSync.enqueue/2`: inserts a unique sync job for `import_list_id`.
pub async fn enqueue_sync(
    jobs: &Jobs,
    import_list_id: Uuid,
    opts: SyncJobOptions,
) -> Result<Inserted, JobsError> {
    let args = json!({
        "import_list_id": import_list_id.to_string(),
        "auto_add": opts.auto_add,
    });
    let mut job = IMPORT_LIST_SYNC.new_job(args);
    if let Some(seconds) = opts.schedule_in {
        job = job.schedule_in(seconds);
    }
    jobs.insert(job).await
}

/// `ImportListAutoAdd.enqueue/2`: inserts a unique auto-add job for
/// `import_list_id`.
pub async fn enqueue_auto_add(
    jobs: &Jobs,
    import_list_id: Uuid,
    opts: AutoAddJobOptions,
) -> Result<Inserted, JobsError> {
    let mut job =
        IMPORT_LIST_AUTO_ADD.new_job(json!({"import_list_id": import_list_id.to_string()}));
    if let Some(seconds) = opts.schedule_in {
        job = job.schedule_in(seconds);
    }
    jobs.insert(job).await
}

/// `ImportListScheduler.enqueue/0`: inserts a scheduler run now.
pub async fn enqueue_scheduler(jobs: &Jobs) -> Result<Inserted, JobsError> {
    jobs.insert(IMPORT_LIST_SCHEDULER.new_job(json!({}))).await
}

/// The app's [`Jobs`] handle, or one over the app database and clock when a
/// test harness did not register the server's handle.
pub(crate) fn jobs_for_state(state: &AppState) -> Arc<Jobs> {
    state
        .services
        .get::<Jobs>()
        .unwrap_or_else(|| Arc::new(Jobs::new(state.db.clone(), state.clock.clone())))
}

fn parse_import_list_id(args: &Value) -> Result<Option<Uuid>, String> {
    match args.get("import_list_id") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => Uuid::parse_str(raw)
            .map(Some)
            .map_err(|_| format!("invalid import_list_id: {raw}")),
        Some(_) => Err("import_list_id must be a string".to_owned()),
    }
}

/// `Mydia.Jobs.ImportListScheduler`: enqueues `ImportListSync` for every due
/// enabled list, when the feature is enabled.
pub struct ImportListSchedulerWorker {
    service: ImportListsService,
    jobs: Arc<Jobs>,
}

impl ImportListSchedulerWorker {
    pub fn new(service: ImportListsService, jobs: Arc<Jobs>) -> Self {
        Self { service, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ImportListSchedulerWorker {
    fn def(&self) -> &WorkerDef {
        &IMPORT_LIST_SCHEDULER
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        if !self.service.is_enabled() {
            tracing::debug!("[ImportListScheduler] skipping - import lists disabled");
            return Outcome::Ok;
        }
        let due = match self.service.list_sync_due_lists().await {
            Ok(due) => due,
            Err(err) => return Outcome::Error(err.to_string()),
        };
        tracing::info!(
            count = due.len(),
            "[ImportListScheduler] import lists due for sync"
        );
        for list in due {
            match enqueue_sync(&self.jobs, list.id, SyncJobOptions::default()).await {
                Ok(_) => tracing::debug!(
                    import_list_id = %list.id,
                    name = %list.name,
                    "[ImportListScheduler] enqueued sync"
                ),
                Err(err) => tracing::warn!(
                    import_list_id = %list.id,
                    %err,
                    "[ImportListScheduler] failed to enqueue sync"
                ),
            }
        }
        Outcome::Ok
    }
}

/// `Mydia.Jobs.ImportListSync`: syncs one list, links matches, records success
/// or failure, publishes [`crate::ImportListSyncCompleted`], and enqueues
/// `ImportListAutoAdd` when requested.
pub struct ImportListSyncWorker {
    service: ImportListsService,
    jobs: Arc<Jobs>,
}

impl ImportListSyncWorker {
    pub fn new(service: ImportListsService, jobs: Arc<Jobs>) -> Self {
        Self { service, jobs }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ImportListSyncWorker {
    fn def(&self) -> &WorkerDef {
        &IMPORT_LIST_SYNC
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let import_list_id = match parse_import_list_id(&job.args) {
            Ok(Some(id)) => id,
            Ok(None) => {
                tracing::warn!("[ImportListSync] missing import_list_id");
                return Outcome::Ok;
            }
            Err(reason) => return Outcome::Error(reason),
        };
        let auto_add_arg = job
            .args
            .get("auto_add")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let list = match self.service.get_import_list(import_list_id).await {
            Ok(list) => list,
            Err(ImportListsError::NotFound) => {
                tracing::warn!(
                    %import_list_id,
                    "[ImportListSync] import list not found"
                );
                return Outcome::Ok;
            }
            Err(err) => return Outcome::Error(err.to_string()),
        };
        if !list.enabled {
            tracing::debug!(
                %import_list_id,
                "[ImportListSync] import list is disabled"
            );
            return Outcome::Ok;
        }

        match self.service.sync_list(import_list_id).await {
            Ok(_) => {
                if auto_add_arg || list.auto_add {
                    match enqueue_auto_add(&self.jobs, import_list_id, AutoAddJobOptions::default())
                        .await
                    {
                        Ok(_) => {}
                        Err(err) => tracing::warn!(
                            %import_list_id,
                            %err,
                            "[ImportListSync] failed to enqueue auto-add"
                        ),
                    }
                }
                Outcome::Ok
            }
            Err(ImportListsError::NotFound) => Outcome::Ok,
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}

/// `Mydia.Jobs.ImportListAutoAdd`: adds every pending item of one list to the
/// library.
pub struct ImportListAutoAddWorker {
    service: ImportListsService,
}

impl ImportListAutoAddWorker {
    pub fn new(service: ImportListsService) -> Self {
        Self { service }
    }
}

#[mydia_jobs::async_trait]
impl Worker for ImportListAutoAddWorker {
    fn def(&self) -> &WorkerDef {
        &IMPORT_LIST_AUTO_ADD
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let import_list_id = match parse_import_list_id(&job.args) {
            Ok(Some(id)) => id,
            Ok(None) => {
                tracing::warn!("[ImportListAutoAdd] missing import_list_id");
                return Outcome::Ok;
            }
            Err(reason) => return Outcome::Error(reason),
        };
        match self.service.auto_add_items(import_list_id).await {
            Ok(stats) => {
                tracing::info!(
                    %import_list_id,
                    added = stats.added,
                    failed = stats.failed,
                    "[ImportListAutoAdd] auto-add completed"
                );
                Outcome::Ok
            }
            Err(ImportListsError::NotFound) => {
                tracing::warn!(
                    %import_list_id,
                    "[ImportListAutoAdd] import list not found"
                );
                Outcome::Ok
            }
            Err(err) => Outcome::Error(err.to_string()),
        }
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let service = ImportListsService::from_state(state);
    let jobs = jobs_for_state(state);
    vec![
        Arc::new(ImportListSchedulerWorker::new(
            service.clone(),
            jobs.clone(),
        )),
        Arc::new(ImportListSyncWorker::new(service.clone(), jobs)),
        Arc::new(ImportListAutoAddWorker::new(service)),
    ]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![CronEntry::new("*/15 * * * *", IMPORT_LIST_SCHEDULER)]
}
