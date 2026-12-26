//! Queueing an import or a re-match the operator asked for. The job a click
//! describes has to be the one that runs, so it takes the place of a waiting
//! job for the same download instead of being dropped as its duplicate.

use mydia_jobs::{Job, NewJob, Replaced, WorkerDef};
use mydia_library::imports::MEDIA_REMATCH;
use sea_orm::{ActiveModelTrait as _, IntoActiveModel as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

use mydia_db::types::UtcSeconds;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::service::Downloads;

/// Whether `job` handles the whole of download `id`. A partial import runs
/// next to the final one, as in Elixir.
pub(crate) fn is_for_download(job: &Job, id: Uuid) -> bool {
    job.arg("download_id").and_then(Value::as_str) == Some(id.to_string().as_str())
        && job.arg("partial").and_then(Value::as_bool) != Some(true)
}

/// The arguments of an import of the whole download, from `save_path` when the
/// client does not say where the files are.
pub(crate) fn whole_import_args(id: Uuid, save_path: Option<&str>) -> Value {
    json!({
        "download_id": id,
        "save_path": save_path,
        "cleanup_client": true,
        "use_hardlinks": true,
        "partial": false,
    })
}

/// Clears what a failed import or re-match recorded, and its retry state.
pub(crate) fn clear_import_failure(active: &mut downloads::ActiveModel) {
    active.import_retry_count = Set(Some(0));
    active.import_last_error = Set(None);
    active.import_failure_reason = Set(None);
    active.import_next_retry_at = Set(None);
    active.import_failed_at = Set(None);
}

impl Downloads {
    /// Applies `change` to `row` and queues `worker` with `args` in one step,
    /// in place of a waiting job for the same download. While such a job is
    /// running nothing changes and the answer is a conflict: `import_running`
    /// or `rematch_running`.
    pub(crate) async fn replace_download_job(
        &self,
        row: downloads::Model,
        worker: &WorkerDef,
        args: Value,
        change: impl FnOnce(&mut downloads::ActiveModel),
    ) -> Result<downloads::Model, DownloadsError> {
        let id = row.id.0;
        let running = if worker.name == MEDIA_REMATCH.name {
            "rematch_running"
        } else {
            "import_running"
        };
        let job: NewJob = worker.new_job(args);
        let jobs = self.jobs.clone();
        let mut active = row.into_active_model();
        change(&mut active);
        active.updated_at = Set(UtcSeconds::new(self.now()));
        let updated = self
            .db
            .write_txn_with::<_, DownloadsError, _>(move |txn| {
                Box::pin(async move {
                    match jobs
                        .replace_in(txn, job, |other| is_for_download(other, id))
                        .await?
                    {
                        Replaced::Running(_) => Err(DownloadsError::conflict(running)),
                        Replaced::Inserted(_) => Ok(active.update(txn).await?),
                    }
                })
            })
            .await?;
        self.events
            .publish(crate::events::DownloadUpdated::from_row(
                &updated, "updated",
            ));
        Ok(updated)
    }
}
