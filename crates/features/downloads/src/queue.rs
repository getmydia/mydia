//! Download queue lifecycle (`Mydia.Downloads.Queue.Lifecycle`): cancel,
//! reject, pause/resume, clear, retry and re-grab.

use std::collections::HashSet;

use mydia_jobs::{NewJob, Unique, UniqueField};
use mydia_library::Library;
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::client_removal::RemoveTorrentError;
use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::history::ListDownloads;
use crate::import_history::needs_attention;
use crate::import_jobs::{clear_import_failure, whole_import_args};
use crate::model::{ClientConfig, RetryKind};
use crate::service::Downloads;

/// What `Downloads::clear_all_completed` did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClearedCompleted {
    pub cleared: u64,
    /// Rows kept because their client did not remove the torrent.
    pub failed: u64,
}

/// The `:event` option of `Queue.reject_release/2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectEvent {
    /// `:cancelled` (the default): emit `download.cancelled`.
    Cancelled,
    /// `:none`: emit nothing; the caller emits its own more specific event
    /// (the download monitor's stall escalation emits `download.failed`).
    None,
}

impl Downloads {
    pub(crate) async fn client_for_name(
        &self,
        name: &str,
    ) -> Result<Option<(ClientConfig, &'static dyn crate::clients::DownloadClient)>, DownloadsError>
    {
        match self.enabled_client_by_name(name).await? {
            Some(config) => {
                let adapter = adapter_for(config.client_type);
                Ok(Some((config, adapter)))
            }
            None => Ok(None),
        }
    }

    fn soft_stalled(download: &downloads::Model) -> bool {
        download.stalled_since.is_some()
            && download.import_failed_at.is_none()
            && download.completed_at.is_none()
    }

    /// `Queue.cancel_download/2`: removes the torrent from its client and
    /// deletes the row, or keeps the record of an import; cancelling a stalled
    /// download also blacklists it.
    /// `actor_type`/`actor_id` are the activity attribution
    /// (`Queue.cancel_download/2`'s `:actor_type`/`:actor_id` options).
    pub async fn cancel_download(
        &self,
        download: downloads::Model,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        let client_name = download
            .download_client
            .as_deref()
            .ok_or_else(|| DownloadsError::unavailable("no_client"))?;
        let (config, adapter) = self.client_for_name(client_name).await?.ok_or_else(|| {
            DownloadsError::unavailable(format!("client_not_found: {client_name}"))
        })?;
        let client_id = download
            .download_client_id
            .clone()
            .ok_or_else(|| DownloadsError::unavailable("no_client"))?;
        adapter
            .remove_torrent(
                &self.adapter_config(&config),
                &client_id,
                crate::model::RemoveOptions { delete_files },
            )
            .await?;
        let stalled = Self::soft_stalled(&download);
        self.retire_download(&download).await?;
        if stalled {
            self.blacklist_download(&download, "cancelled_stalled", None)
                .await;
        }
        self.emit_download_event(
            "download.cancelled",
            &download,
            actor_type,
            actor_id,
            mydia_events::activity::Severity::Info,
            json!({}),
        )
        .await;
        Ok(download)
    }

    /// `Queue.reject_release/2`: blacklists the release, removes it from its
    /// client (best effort), deletes the row, queues a replacement search and
    /// emits `download.cancelled`.
    pub async fn reject_release(
        &self,
        download: downloads::Model,
        failure_reason: &str,
        ttl_days: Option<i64>,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<(), DownloadsError> {
        self.reject_release_with_event(
            download,
            failure_reason,
            ttl_days,
            actor_type,
            actor_id,
            RejectEvent::Cancelled,
        )
        .await
    }

    /// `Queue.reject_release/2` with its `:event` option: `RejectEvent::None`
    /// suppresses `download.cancelled` so callers that emit their own more
    /// specific event (the download monitor's `download.failed`) do not write
    /// two activity entries for one rejection.
    pub async fn reject_release_with_event(
        &self,
        download: downloads::Model,
        failure_reason: &str,
        ttl_days: Option<i64>,
        actor_type: &str,
        actor_id: &str,
        event: RejectEvent,
    ) -> Result<(), DownloadsError> {
        crate::blacklist::check_reason(failure_reason)?;
        self.blacklist_download(&download, failure_reason, ttl_days)
            .await;
        if let (Some(name), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) && let Some((config, adapter)) = self.client_for_name(name).await?
        {
            let _ = adapter
                .remove_torrent(
                    &self.adapter_config(&config),
                    client_id,
                    crate::model::RemoveOptions { delete_files: true },
                )
                .await;
        }
        let search = self.replacement_search_job(&download).await?;
        self.delete_download(download.id.0).await?;
        if let Some(job) = search {
            self.jobs.insert(job).await?;
        }
        if event == RejectEvent::Cancelled {
            self.emit_download_event(
                "download.cancelled",
                &download,
                actor_type,
                actor_id,
                mydia_events::activity::Severity::Info,
                json!({}),
            )
            .await;
        }
        Ok(())
    }

    /// `Queue.ClientSelection.replacement_search/1`: an episode's specific
    /// search, else the media item's search by its library type; a deleted
    /// item yields no search.
    pub(crate) async fn replacement_search_job(
        &self,
        download: &downloads::Model,
    ) -> Result<Option<NewJob>, DownloadsError> {
        let unique = Unique::new().period(60).fields(&[UniqueField::Args]);
        if let Some(episode_id) = download.episode_id.as_ref() {
            return Ok(Some(
                NewJob::new(
                    "Mydia.Jobs.TVShowSearch",
                    json!({"mode": "specific", "episode_id": episode_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            ));
        }
        let Some(media_item_id) = download.media_item_id.as_ref() else {
            return Ok(None);
        };
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        let item = library
            .api_items(&[media_item_id.0])
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?
            .into_iter()
            .next();
        match item.as_ref().map(|item| item.kind.as_str()) {
            Some("movie") => Ok(Some(
                NewJob::new(
                    "Mydia.Jobs.MovieSearch",
                    json!({"mode": "specific", "media_item_id": media_item_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            )),
            Some("tv_show") => Ok(Some(
                NewJob::new(
                    "Mydia.Jobs.TVShowSearch",
                    json!({"mode": "show", "media_item_id": media_item_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            )),
            _ => Ok(None),
        }
    }

    /// `Queue.pause_download/2`.
    pub async fn pause_download(
        &self,
        download: downloads::Model,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        let client_name = download
            .download_client
            .as_deref()
            .ok_or_else(|| DownloadsError::unavailable("no_client"))?;
        let (config, adapter) = self.client_for_name(client_name).await?.ok_or_else(|| {
            DownloadsError::unavailable(format!("client_not_found: {client_name}"))
        })?;
        if download.imported_at.is_some() && config.removes_stopped() {
            return Err(DownloadsError::conflict("pause_removes_download"));
        }
        adapter
            .pause_torrent(
                &self.adapter_config(&config),
                download.download_client_id.as_deref().unwrap_or_default(),
            )
            .await?;
        self.emit_download_event(
            "download.paused",
            &download,
            actor_type,
            actor_id,
            mydia_events::activity::Severity::Info,
            json!({}),
        )
        .await;
        Ok(download)
    }

    /// `Queue.resume_download/2`.
    pub async fn resume_download(
        &self,
        download: downloads::Model,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        let client_name = download
            .download_client
            .as_deref()
            .ok_or_else(|| DownloadsError::unavailable("no_client"))?;
        let (config, adapter) = self.client_for_name(client_name).await?.ok_or_else(|| {
            DownloadsError::unavailable(format!("client_not_found: {client_name}"))
        })?;
        adapter
            .resume_torrent(
                &self.adapter_config(&config),
                download.download_client_id.as_deref().unwrap_or_default(),
            )
            .await?;
        self.emit_download_event(
            "download.resumed",
            &download,
            actor_type,
            actor_id,
            mydia_events::activity::Severity::Info,
            json!({}),
        )
        .await;
        Ok(download)
    }

    /// Removes an imported download's torrent from its client, keeps its record
    /// and emits `download.cleared`. Unlike `Queue.clear_completed/2`, a row whose
    /// client refuses stays: its torrent still takes up space there.
    async fn clear_completed(
        &self,
        download: &downloads::Model,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<(), DownloadsError> {
        self.remove_client_torrent(
            download.download_client.as_deref().unwrap_or_default(),
            download.download_client_id.as_deref().unwrap_or_default(),
            delete_files,
        )
        .await
        .map_err(|error| match error {
            RemoveTorrentError::Downloads(error) => error,
            error => DownloadsError::unavailable(error.to_string()),
        })?;
        self.retire_download(download).await?;
        self.emit_download_event(
            "download.cleared",
            download,
            actor_type,
            actor_id,
            mydia_events::activity::Severity::Info,
            json!({}),
        )
        .await;
        Ok(())
    }

    /// Clears the imported downloads that are still in a client, the ones the
    /// page's Imported view lists. `Queue.clear_all_completed/1` also deletes
    /// the rows of imports that left their client; those are history here.
    pub async fn clear_all_completed(
        &self,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<ClearedCompleted, DownloadsError> {
        let options = ListDownloads {
            bounded: true,
            ..ListDownloads::default()
        };
        let in_client: HashSet<Uuid> = self
            .list_downloads_with_status(&options)
            .await?
            .into_iter()
            .filter(|view| {
                view.imported_at.is_some()
                    && view.in_client == Some(true)
                    && view.removal_requested_at.is_none()
            })
            .map(|view| view.id)
            .collect();
        let mut result = ClearedCompleted::default();
        for row in self.list_downloads().await? {
            if !in_client.contains(&row.id.0) {
                continue;
            }
            match self
                .clear_completed(&row, delete_files, actor_type, actor_id)
                .await
            {
                Ok(()) => result.cleared += 1,
                Err(error) => {
                    tracing::warn!(download_id = %row.id.0, %error, "Could not clear a completed download");
                    result.failed += 1;
                }
            }
        }
        Ok(result)
    }

    /// `Queue.dismiss_download/1`: delete the row only. An import with a problem
    /// loses the problem and keeps its record; one without loses the record.
    pub async fn dismiss_download(&self, download: downloads::Model) -> Result<(), DownloadsError> {
        if download.imported_at.is_some() && needs_attention(&download) {
            return self.settle_import(download).await;
        }
        self.delete_download(download.id.0).await?;
        Ok(())
    }

    /// Clears the import-failure state and re-runs `Mydia.Jobs.MediaImport`. A
    /// failure on a download that was imported in full is its re-match's, so
    /// `Mydia.Jobs.MediaRematch` runs again instead (Elixir imports it anew).
    pub async fn requeue_import(
        &self,
        download: downloads::Model,
    ) -> Result<downloads::Model, DownloadsError> {
        let id = download.id.0;
        if download.imported_at.is_some() && download.match_status.is_none() {
            if download.import_failed_at.is_none() {
                return Err(DownloadsError::conflict("already_imported"));
            }
            let args = json!({ "download_id": id });
            return self
                .replace_download_job(download, &MEDIA_REMATCH, args, clear_import_failure)
                .await;
        }
        let args = whole_import_args(id, None);
        self.replace_download_job(download, &MEDIA_IMPORT, args, |active| {
            clear_import_failure(active);
            active.import_reported_path = Set(None);
            active.path_mapping_remote_prefix = Set(None);
            active.path_mapping_local_prefix = Set(None);
            active.path_mapping_searched_at = Set(None);
        })
        .await
    }

    /// `DownloadsLive.Retry.regrab/1`: deletes the row and re-runs the same
    /// release through `Queue.initiate_download/2` against the same client
    /// (no silent fallback), with the duplicate checks and per-content-type
    /// category resolution the normal grab path applies. An imported
    /// download is never re-grabbed.
    pub async fn regrab_download(
        &self,
        download: downloads::Model,
    ) -> Result<downloads::Model, DownloadsError> {
        if download.imported_at.is_some() {
            return Err(DownloadsError::conflict("already_imported"));
        }
        let url = download
            .download_url
            .clone()
            .ok_or_else(|| DownloadsError::invalid("download has no download_url"))?;
        let metadata = crate::blacklist::download_metadata(&download);
        let indexer = download
            .indexer
            .clone()
            .or_else(|| {
                metadata
                    .get("indexer")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let size = metadata.get("size").and_then(Value::as_i64).unwrap_or(0);
        let seeders = metadata.get("seeders").and_then(Value::as_i64);
        let leechers = metadata.get("leechers").and_then(Value::as_i64);
        let mut result = mydia_indexers::model::SearchResult::new(
            download.title.clone(),
            size,
            seeders,
            leechers,
            url,
            indexer,
        );
        result.quality = metadata
            .get("quality")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok());
        let options = crate::grab::InitiateDownloadOptions {
            media_item_id: download.media_item_id.as_ref().map(|id| id.0),
            episode_id: download.episode_id.as_ref().map(|id| id.0),
            client_name: download.download_client.clone(),
            ..crate::grab::InitiateDownloadOptions::default()
        };
        self.delete_download(download.id.0).await?;
        self.initiate_download(&result, &options).await
    }

    /// `POST /downloads/{id}/retry`: import retry or re-grab.
    pub async fn retry_download(
        &self,
        id: Uuid,
        kind: Option<RetryKind>,
    ) -> Result<downloads::Model, DownloadsError> {
        let download = self
            .get_download(id)
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download"))?;
        let kind = kind.unwrap_or_else(|| {
            if download.import_failed_at.is_some() {
                RetryKind::Import
            } else {
                RetryKind::Regrab
            }
        });
        match kind {
            RetryKind::Import => self.requeue_import(download).await,
            RetryKind::Regrab => self.regrab_download(download).await,
        }
    }

    /// `ClientRemoval.job_folder_client?/1`.
    pub async fn job_folder_client(
        &self,
        download: &downloads::Model,
    ) -> Result<bool, DownloadsError> {
        let Some(name) = download.download_client.as_deref() else {
            return Ok(false);
        };
        Ok(self
            .list_client_configs()
            .await?
            .into_iter()
            .find(|config| config.name == name)
            .is_some_and(|config| config.client_type.job_folder()))
    }
}
