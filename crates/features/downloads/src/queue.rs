//! Download queue lifecycle (`Mydia.Downloads.Queue.Lifecycle`): cancel,
//! reject, pause/resume, clear, retry and re-grab.

use mydia_jobs::{NewJob, Unique, UniqueField, UniqueStates};
use sea_orm::Set;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::history::NewDownload;
use crate::model::{AddOptions, ClientConfig, Protocol, RetryKind, TorrentInput};
use crate::service::Downloads;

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
    /// deletes the row; cancelling a stalled download also blacklists it.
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
        let client_id = download.download_client_id.clone().unwrap_or_default();
        adapter
            .remove_torrent(
                &config.adapter_config(),
                &client_id,
                crate::model::RemoveOptions { delete_files },
            )
            .await?;
        let stalled = Self::soft_stalled(&download);
        self.delete_download(download.id.0).await?;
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
        );
        Ok(download)
    }

    /// `Queue.reject_release/2`: blacklists the release, removes it from its
    /// client (best effort), deletes the row, queues a replacement search and
    /// emits `download.cancelled`.
    /// SIMPLIFIED(queue): replacement search worker selection infers movie vs
    /// `tv_show` from the download's episode id and season-pack metadata
    /// instead of looking up `media_items.type` (owned by the library slice).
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
        self.blacklist_download(&download, failure_reason, ttl_days)
            .await;
        if let (Some(name), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) && let Some((config, adapter)) = self.client_for_name(name).await?
        {
            let _ = adapter
                .remove_torrent(
                    &config.adapter_config(),
                    client_id,
                    crate::model::RemoveOptions { delete_files: true },
                )
                .await;
        }
        let search = Self::replacement_search_job(&download);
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
            );
        }
        Ok(())
    }

    pub(crate) fn replacement_search_job(download: &downloads::Model) -> Option<NewJob> {
        let unique = Unique::new().period(60).fields(&[UniqueField::Args]);
        if let Some(episode_id) = download.episode_id.as_ref() {
            return Some(
                NewJob::new(
                    "Mydia.Jobs.TVShowSearch",
                    json!({"mode": "specific", "episode_id": episode_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            );
        }
        let media_item_id = download.media_item_id.as_ref()?;
        let metadata = crate::blacklist::download_metadata(download);
        let tv_show = metadata.get("season_pack").and_then(Value::as_bool) == Some(true)
            || metadata.get("season_number").is_some()
            || metadata
                .get("episode_ids")
                .and_then(Value::as_array)
                .is_some_and(|ids| !ids.is_empty());
        if tv_show {
            Some(
                NewJob::new(
                    "Mydia.Jobs.TVShowSearch",
                    json!({"mode": "show", "media_item_id": media_item_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            )
        } else {
            Some(
                NewJob::new(
                    "Mydia.Jobs.MovieSearch",
                    json!({"mode": "specific", "media_item_id": media_item_id.0}),
                )
                .queue("search")
                .max_attempts(3)
                .unique(unique),
            )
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
        adapter
            .pause_torrent(
                &config.adapter_config(),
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
        );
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
                &config.adapter_config(),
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
        );
        Ok(download)
    }

    /// `Queue.clear_completed/2`: removes from the client best-effort, always
    /// deletes the row, emits `download.cleared`.
    pub async fn clear_completed(
        &self,
        download: downloads::Model,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<downloads::Model, DownloadsError> {
        if let (Some(name), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) && let Some((config, adapter)) = self.client_for_name(name).await?
        {
            let _ = adapter
                .remove_torrent(
                    &config.adapter_config(),
                    client_id,
                    crate::model::RemoveOptions { delete_files },
                )
                .await;
        }
        self.delete_download(download.id.0).await?;
        self.emit_download_event(
            "download.cleared",
            &download,
            actor_type,
            actor_id,
            mydia_events::activity::Severity::Info,
            json!({}),
        );
        Ok(download)
    }

    /// `Queue.clear_all_completed/1`.
    pub async fn clear_all_completed(
        &self,
        delete_files: bool,
        actor_type: &str,
        actor_id: &str,
    ) -> Result<u64, DownloadsError> {
        let rows = self.list_downloads().await?;
        let mut cleared = 0u64;
        for row in rows.into_iter().filter(|row| row.imported_at.is_some()) {
            if self
                .clear_completed(row, delete_files, actor_type, actor_id)
                .await
                .is_ok()
            {
                cleared += 1;
            }
        }
        Ok(cleared)
    }

    /// `Queue.dismiss_download/1`: delete the row only.
    pub async fn dismiss_download(&self, download: downloads::Model) -> Result<(), DownloadsError> {
        self.delete_download(download.id.0).await?;
        Ok(())
    }

    /// Clears import-failure state and re-runs `Mydia.Jobs.MediaImport`.
    pub async fn requeue_import(
        &self,
        download: downloads::Model,
    ) -> Result<downloads::Model, DownloadsError> {
        let updated = self
            .update_download(download, |active| {
                active.import_retry_count = Set(Some(0));
                active.import_last_error = Set(None);
                active.import_failure_reason = Set(None);
                active.import_reported_path = Set(None);
                active.import_next_retry_at = Set(None);
                active.import_failed_at = Set(None);
                active.path_mapping_remote_prefix = Set(None);
                active.path_mapping_local_prefix = Set(None);
                active.path_mapping_searched_at = Set(None);
            })
            .await?;
        let job = NewJob::new(
            "Mydia.Jobs.MediaImport",
            json!({
                "download_id": updated.id.0,
                "save_path": Value::Null,
                "cleanup_client": true,
                "use_hardlinks": true,
                "partial": false,
            }),
        )
        .queue("default")
        .max_attempts(1000)
        .unique(
            Unique::new()
                .period(600)
                .keys(&["download_id", "partial"])
                .states(UniqueStates::Incomplete),
        );
        self.jobs.insert(job).await?;
        Ok(updated)
    }

    /// `DownloadsLive.Retry.regrab/1`: deletes the row and re-adds the same
    /// release to the same client (or the highest-priority compatible one).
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
        let protocol = if metadata.get("download_protocol").and_then(Value::as_str) == Some("nzb")
            || url.to_ascii_lowercase().ends_with(".nzb")
        {
            Protocol::Nzb
        } else {
            Protocol::Torrent
        };
        let client = if let Some(name) = download.download_client.as_deref() {
            self.enabled_client_by_name(name).await?
        } else {
            None
        };
        let client = match client {
            Some(config) => config,
            None => self
                .list_client_configs()
                .await?
                .into_iter()
                .filter(|config| config.enabled)
                .filter(|config| {
                    let adapter = adapter_for(config.client_type);
                    adapter.supported_protocols().contains(&protocol)
                })
                .min_by(|a, b| {
                    a.priority
                        .cmp(&b.priority)
                        .then_with(|| a.name.cmp(&b.name))
                })
                .ok_or_else(|| DownloadsError::unavailable("no_clients_configured"))?,
        };
        let adapter = adapter_for(client.client_type);
        let input = if url.starts_with("magnet:") {
            TorrentInput::Magnet(url)
        } else {
            TorrentInput::Url(url)
        };
        let media_item_id = download.media_item_id.as_ref().map(|id| id.0);
        let episode_id = download.episode_id.as_ref().map(|id| id.0);
        let library_path_id = download.library_path_id.as_ref().map(|id| id.0);
        let indexer = download.indexer.clone();
        let title = download.title.clone();
        let download_url = download.download_url.clone();
        let metadata_owned = metadata.clone();
        self.delete_download(download.id.0).await?;
        let client_id = adapter
            .add_torrent(
                &client.adapter_config(),
                input,
                &AddOptions {
                    category: client.category.clone(),
                    title: Some(title.clone()),
                    ..AddOptions::default()
                },
            )
            .await?;
        let created = self
            .create_download(NewDownload {
                media_item_id,
                episode_id,
                library_path_id,
                indexer,
                title,
                download_url,
                download_client: Some(client.name.clone()),
                download_client_id: Some(client_id),
                metadata: Some(metadata_owned),
            })
            .await?;
        self.emit_download_event(
            "download.initiated",
            &created,
            "user",
            "downloads_context",
            mydia_events::activity::Severity::Info,
            json!({}),
        );
        Ok(created)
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

    /// `ClientRemoval.import_consumes_source?/1`.
    pub async fn import_consumes_source(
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
            .is_some_and(|config| config.client_type.non_seeding()))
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
