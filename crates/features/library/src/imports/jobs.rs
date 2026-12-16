//! Import workers (`Mydia.Jobs.ImportRun`, `ApplyImportCandidates`,
//! `DeleteImportCandidates`, `RematchImportCandidates`).

use std::sync::Arc;

use async_trait::async_trait;
use mydia_http::AppState;
use mydia_jobs::{Job, Outcome, Worker, WorkerDef};
use serde_json::Value;
use uuid::Uuid;

use super::review::{APPLY_IMPORT_CANDIDATES, DELETE_IMPORT_CANDIDATES, REMATCH_IMPORT_CANDIDATES};
use super::runs::{
    IMPORT_RUN, ImportPhaseError, ImportPhaseOutcome, ImportStatus, TERMINAL_STATUSES,
};
use crate::Library;

fn arg_uuid(job: &Job, key: &str) -> Option<Uuid> {
    job.args
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}

/// `Mydia.Jobs.ImportRun`.
pub struct ImportRunWorker {
    lib: Library,
}

impl ImportRunWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }

    async fn fail(&self, run_id: Uuid, reason: &ImportPhaseError, job: &Job) -> Outcome {
        let message = reason.to_string();
        tracing::error!(
            import_run_id = %run_id,
            reason = %message,
            attempt = job.attempt,
            max_attempts = job.max_attempts,
            "Import run failed"
        );
        if job.attempt >= job.max_attempts {
            if let Err(error) = self
                .lib
                .finish_import_run(run_id, ImportStatus::Failed, Some(message.clone()))
                .await
            {
                tracing::error!(import_run_id = %run_id, %error, "Could not record import run failure");
                return Outcome::Error(error.to_string());
            }
        } else {
            tracing::warn!(
                import_run_id = %run_id,
                attempt = job.attempt,
                max_attempts = job.max_attempts,
                "Leaving the import run active for Oban to retry"
            );
        }
        Outcome::Error(message)
    }
}

#[async_trait]
impl Worker for ImportRunWorker {
    fn def(&self) -> &WorkerDef {
        &IMPORT_RUN
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(run_id) = arg_uuid(job, "import_run_id") else {
            return Outcome::Discard("invalid ImportRun args: missing import_run_id".into());
        };
        let run = match self.lib.load_import_run(run_id).await {
            Ok(Some(run)) => run,
            Ok(None) => {
                tracing::warn!(import_run_id = %run_id, "Import run vanished before it could execute");
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error.to_string()),
        };
        if TERMINAL_STATUSES.contains(&run.status.as_str()) {
            tracing::warn!(
                import_run_id = %run_id,
                status = %run.status,
                attempt = job.attempt,
                "Refusing to execute an import run that already finished"
            );
            return Outcome::Ok;
        }

        let outcome: Result<ImportPhaseOutcome, ImportPhaseError> = async {
            let scan = self.lib.run_import_scan_phase(run_id).await?;
            if scan == ImportPhaseOutcome::Stopped {
                return Ok(ImportPhaseOutcome::Stopped);
            }
            let run = self
                .lib
                .load_import_run(run_id)
                .await
                .map_err(|e| ImportPhaseError::Message(e.to_string()))?;
            let Some(run) = run else {
                return Err(ImportPhaseError::Message("not_found".into()));
            };
            if run.status == ImportStatus::Stopping.as_str() {
                return Ok(ImportPhaseOutcome::Stopped);
            }
            self.lib.run_import_match_phase(run_id).await
        }
        .await;

        match outcome {
            Ok(ImportPhaseOutcome::Completed) => {
                if let Err(error) = self
                    .lib
                    .finish_import_run(run_id, ImportStatus::Done, None)
                    .await
                {
                    return Outcome::Error(error.to_string());
                }
                Outcome::Ok
            }
            Ok(ImportPhaseOutcome::Stopped) => {
                if let Err(error) = self
                    .lib
                    .finish_import_run(run_id, ImportStatus::Stopped, None)
                    .await
                {
                    return Outcome::Error(error.to_string());
                }
                Outcome::Ok
            }
            Err(reason) => self.fail(run_id, &reason, job).await,
        }
    }
}

/// `Mydia.Jobs.ApplyImportCandidates`.
pub struct ApplyImportCandidatesWorker {
    lib: Library,
}

impl ApplyImportCandidatesWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[async_trait]
impl Worker for ApplyImportCandidatesWorker {
    fn def(&self) -> &WorkerDef {
        &APPLY_IMPORT_CANDIDATES
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(library_path_id) = arg_uuid(job, "library_path_id") else {
            return Outcome::Discard(
                "invalid ApplyImportCandidates args: missing library_path_id".into(),
            );
        };
        let final_attempt = job.attempt >= job.max_attempts;
        match self
            .lib
            .drain_accepted_candidates(library_path_id, true, final_attempt)
            .await
        {
            Ok(stats) if stats.remaining == 0 || final_attempt => Outcome::Ok,
            Ok(stats) => Outcome::Error(format!(
                "{} queued candidate(s) did not import",
                stats.remaining
            )),
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

/// `Mydia.Jobs.DeleteImportCandidates`.
pub struct DeleteImportCandidatesWorker {
    lib: Library,
}

impl DeleteImportCandidatesWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[async_trait]
impl Worker for DeleteImportCandidatesWorker {
    fn def(&self) -> &WorkerDef {
        &DELETE_IMPORT_CANDIDATES
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(library_path_id) = arg_uuid(job, "library_path_id") else {
            return Outcome::Discard(
                "invalid DeleteImportCandidates args: missing library_path_id".into(),
            );
        };
        match self.lib.drain_delete_candidates(library_path_id).await {
            Ok(stats) => {
                if stats.failed > 0 {
                    tracing::warn!(
                        %library_path_id,
                        deleted = stats.deleted,
                        failed = stats.failed,
                        skipped = stats.skipped,
                        "Some queued import files could not be deleted from disk"
                    );
                }
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

/// `Mydia.Jobs.RematchImportCandidates`.
pub struct RematchImportCandidatesWorker {
    lib: Library,
}

impl RematchImportCandidatesWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[async_trait]
impl Worker for RematchImportCandidatesWorker {
    fn def(&self) -> &WorkerDef {
        &REMATCH_IMPORT_CANDIDATES
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(library_path_id) = arg_uuid(job, "library_path_id") else {
            return Outcome::Discard(
                "invalid RematchImportCandidates args: missing library_path_id".into(),
            );
        };
        match self.lib.drain_rematch_candidates(library_path_id).await {
            Ok(stats) => {
                if stats.failures > 0 {
                    tracing::warn!(
                        %library_path_id,
                        processed_files = stats.files,
                        failed_files = stats.failures,
                        "Import candidate re-match completed with file failures"
                    );
                }
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let lib = Library::from_state(state);
    let jobs = state.services.get::<mydia_jobs::Jobs>().map_or_else(
        || mydia_jobs::Jobs::new(state.db.clone(), state.clock.clone()),
        |jobs| (*jobs).clone(),
    );
    vec![
        Arc::new(ImportRunWorker::new(lib.clone())),
        Arc::new(ApplyImportCandidatesWorker::new(lib.clone())),
        Arc::new(DeleteImportCandidatesWorker::new(lib.clone())),
        Arc::new(RematchImportCandidatesWorker::new(lib.clone())),
        Arc::new(super::media_import::MediaImportWorker::new(lib.clone()).with_jobs(jobs)),
        Arc::new(super::media_rematch::MediaRematchWorker::new(lib)),
    ]
}
