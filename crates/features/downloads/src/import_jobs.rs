//! Queueing an import or a re-match the operator asked for. The job a click
//! describes has to be the one that runs, so it takes the place of a waiting
//! job for the same download instead of being dropped as its duplicate.

use mydia_jobs::{Job, NewJob, Replaced, WorkerDef};
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, IntoActiveModel as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

use mydia_db::types::{DbUuid, UtcSeconds};

use crate::client_removal::RELEASED;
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

/// Someone wants the torrent's files again, so it no longer goes because its
/// library files were deleted.
fn keep_torrent(active: &mut downloads::ActiveModel) {
    let metadata = active.metadata.try_as_ref().and_then(Option::as_deref);
    if let Some(Ok(Value::Object(mut metadata))) = metadata.map(serde_json::from_str)
        && metadata.remove(RELEASED).is_some()
    {
        active.metadata = Set(Some(Value::Object(metadata).to_string()));
    }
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
        keep_torrent(&mut active);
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
    /// Applies `change` to `row` and queues its import again, as the lost job
    /// described it when a stopped server left one behind. `None`, with nothing
    /// changed, when an import waits or runs, or the download changed since
    /// `row` was read: someone else is handling it.
    pub(crate) async fn revive_import(
        &self,
        row: downloads::Model,
        change: impl FnOnce(&mut downloads::ActiveModel),
    ) -> Result<Option<downloads::Model>, DownloadsError> {
        let id = row.id.0;
        let job = MEDIA_IMPORT.new_job(whole_import_args(id, None));
        let jobs = self.jobs.clone();
        let mut active = row.clone().into_active_model();
        change(&mut active);
        active.updated_at = Set(UtcSeconds::new(self.now()));
        let updated = self
            .db
            .write_txn_with::<_, DownloadsError, _>(move |txn| {
                Box::pin(async move {
                    // The jobs are locked first, so an operator's request is
                    // either seen here or waits for this one.
                    let revived = jobs
                        .revive_in(txn, job, |other| is_for_download(other, id))
                        .await?;
                    if revived.is_none() {
                        return Ok(None);
                    }
                    let fresh = downloads::Entity::find_by_id(DbUuid(id)).one(txn).await?;
                    if fresh.as_ref() != Some(&row) {
                        return Err(DownloadsError::conflict("download_changed"));
                    }
                    Ok(Some(active.update(txn).await?))
                })
            })
            .await;
        let updated = match updated {
            Err(DownloadsError::Conflict(_)) => None,
            updated => updated?,
        };
        if let Some(updated) = &updated {
            self.events
                .publish(crate::events::DownloadUpdated::from_row(updated, "updated"));
        }
        Ok(updated)
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use mydia_config::{ConfigHandle, LoadOptions, load};
    use mydia_core::clock::SystemClock;
    use mydia_db::harness::{TestDb, backends};
    use mydia_events::EventBus;
    use mydia_jobs::Jobs;

    use super::*;
    use crate::history::NewDownload;

    #[tokio::test]
    async fn a_lost_import_is_revived_only_while_nothing_else_happened() {
        for backend in backends() {
            let test_db = TestDb::migrated(backend).await;
            let db = test_db.db().clone();
            let opts = LoadOptions {
                config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
                env: HashMap::new(),
            };
            let config = ConfigHandle::new(load(&opts, &db).await.unwrap(), opts);
            let clock = Arc::new(SystemClock);
            let jobs = Jobs::new(db.clone(), clock.clone());
            let service =
                Downloads::new(db, config, clock, EventBus::new(8)).with_jobs(jobs.clone());
            let new = NewDownload {
                title: "Paper Lanterns".to_owned(),
                ..Default::default()
            };
            let seen = service.create_download(new).await.unwrap();
            let id = seen.id.0;
            let stalled = |active: &mut downloads::ActiveModel| {
                active.import_last_error = Set(Some("stalled".to_owned()));
            };

            // The operator's import, queued after the row was read, is kept.
            let mut args = whole_import_args(id, None);
            args["target_files"] = json!([{"path": "/dl/chosen.mkv", "episode_id": null}]);
            let asked = jobs.insert(MEDIA_IMPORT.new_job(args)).await.unwrap().job;
            let revived = service.revive_import(seen.clone(), stalled).await.unwrap();
            assert_eq!(revived, None, "{backend:?}");
            let live = jobs.live_jobs(MEDIA_IMPORT.name).await.unwrap();
            assert_eq!(live, std::slice::from_ref(&asked), "{backend:?}");

            // It ran and changed the row: there is nothing to revive either.
            assert!(jobs.cancel(asked.id).await.unwrap());
            let imported = service
                .update_download(seen.clone(), |active| {
                    active.match_status = Set(Some("partial_pack".to_owned()));
                })
                .await
                .unwrap();
            let revived = service.revive_import(seen, stalled).await.unwrap();
            assert_eq!(revived, None, "{backend:?}");
            let live = jobs.live_jobs(MEDIA_IMPORT.name).await.unwrap();
            assert!(live.is_empty(), "{backend:?}");
            let row = service.get_download(id).await.unwrap().unwrap();
            assert_eq!(row, imported, "{backend:?}");

            let revived = service.revive_import(imported, stalled).await.unwrap();
            assert_eq!(
                revived.unwrap().import_last_error.as_deref(),
                Some("stalled")
            );
            let live = jobs.live_jobs(MEDIA_IMPORT.name).await.unwrap();
            assert_eq!(live.len(), 1, "{backend:?}");
        }
    }
}
