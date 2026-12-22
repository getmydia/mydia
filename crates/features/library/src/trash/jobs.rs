//! Trash workers: `Mydia.Jobs.TrashCleanup` (cron `0 5 * * *`) and
//! `Mydia.Jobs.TrashAction`.

use std::sync::Arc;

use mydia_config::ConfigHandle;
use mydia_events::EventBus;
use mydia_http::AppState;
use mydia_jobs::{CronEntry, Job, Outcome, Worker, WorkerDef};
use serde::Deserialize;
use uuid::Uuid;

use super::{BulkAction, ReasonFilter, Selection, TrashActionDone, TrashActionProgress};
use crate::Library;

/// `use Oban.Worker, queue: :maintenance, max_attempts: 3`.
pub const TRASH_CLEANUP: WorkerDef = WorkerDef::new("Mydia.Jobs.TrashCleanup")
    .queue("maintenance")
    .max_attempts(3);

/// `use Oban.Worker, queue: :maintenance, max_attempts: 1`.
pub const TRASH_ACTION: WorkerDef = WorkerDef::new("Mydia.Jobs.TrashAction")
    .queue("maintenance")
    .max_attempts(1);

/// `Mydia.Jobs.TrashCleanup`: purges trashed files beyond `media.trash_retention_days`.
pub struct TrashCleanupWorker {
    lib: Library,
    config: ConfigHandle,
}

impl TrashCleanupWorker {
    pub fn new(lib: Library, config: ConfigHandle) -> Self {
        Self { lib, config }
    }
}

#[mydia_jobs::async_trait]
impl Worker for TrashCleanupWorker {
    fn def(&self) -> &WorkerDef {
        &TRASH_CLEANUP
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        match self.lib.trash_cleanup(&self.config.current()).await {
            Ok(_) => Outcome::Ok,
            Err(e) => Outcome::Error(e.to_string()),
        }
    }
}

#[derive(Debug, Deserialize)]
struct TrashActionArgs {
    action: BulkAction,
    selection: TrashActionSelection,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TrashActionSelection {
    Ids { ids: Vec<String> },
    AllMatching { reason: Option<String> },
}

/// `Mydia.Jobs.TrashAction`: restores or purges a batch of trashed files.
pub struct TrashActionWorker {
    lib: Library,
    events: EventBus,
}

impl TrashActionWorker {
    pub fn new(lib: Library, events: EventBus) -> Self {
        Self { lib, events }
    }
}

#[mydia_jobs::async_trait]
impl Worker for TrashActionWorker {
    fn def(&self) -> &WorkerDef {
        &TRASH_ACTION
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let parsed: TrashActionArgs = match serde_json::from_value(job.args.clone()) {
            Ok(args) => args,
            Err(e) => return Outcome::Discard(format!("invalid TrashAction args: {e}")),
        };
        let selection = match parsed.selection {
            TrashActionSelection::Ids { ids } => {
                let uuids = ids
                    .into_iter()
                    .filter_map(|s| Uuid::parse_str(&s).ok())
                    .collect();
                Selection::Ids(uuids)
            }
            TrashActionSelection::AllMatching { reason } => Selection::AllMatching(
                ReasonFilter::parse(reason.as_deref().filter(|r| !r.is_empty())),
            ),
        };
        let action = parsed.action;
        match self
            .lib
            .bulk_trash_action_with_progress(action, selection, |done, total| {
                self.events.publish(TrashActionProgress { done, total });
            })
            .await
        {
            Ok(result) => {
                self.events.publish(TrashActionDone { action, result });
                Outcome::Ok
            }
            Err(e) => Outcome::Error(e.to_string()),
        }
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let lib = Library::from_state(state);
    vec![
        Arc::new(TrashCleanupWorker::new(lib.clone(), state.config.clone())),
        Arc::new(TrashActionWorker::new(lib, state.events.clone())),
    ]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![CronEntry::new("0 5 * * *", TRASH_CLEANUP)]
}
