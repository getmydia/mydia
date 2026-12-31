//! Deferred Remove After Import cleanup and seeding-goal guards
//! (`Mydia.Downloads.ClientRemoval`).
//!
//! A download is kept until its tracker's terms and, for the built-in
//! client, the operator's seeding target are both met
//! ([`crate::seeding_goal`]). After that, a seed-aware client's torrent is
//! kept until the client stops it, unless the client says that no limit ever
//! will ([`never_stops`]).
//!
//! A torrent of the built-in client whose library files were all deleted for
//! good is released ([`Downloads::release_torrent`]): it goes the same way
//! with Remove After Import off too, held to its tracker's terms only. When those
//! are unknown it goes only if it is known to be public.

use chrono::{DateTime, Utc};
use mydia_db::types::UtcSeconds;
use mydia_library::Library;
use mydia_library::hooks::ClientTorrentRef;
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, Set};
use serde_json::json;

use crate::built_in::config::SeedingTarget;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, DownloadState, DownloadStatus};
use crate::service::Downloads;
use crate::settings::BUILT_IN_NAME;

/// When the last library file of a built-in client's download was deleted for
/// good (download metadata).
pub(crate) const RELEASED: &str = "library_files_deleted_at";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalResult {
    Removed,
    Skipped,
    StillSeeding,
    Deferred,
}

/// `target` is already the one that applies to this download.
fn goal_applies(download: &downloads::Model, target: Option<&SeedingTarget>) -> bool {
    let metadata = crate::blacklist::download_metadata(download);
    target.is_some() || crate::seeding_goal::goal_applies(&metadata)
}

pub(crate) fn terms_met(
    download: &downloads::Model,
    status: Option<&DownloadStatus>,
    target: Option<&SeedingTarget>,
    now: DateTime<Utc>,
) -> bool {
    let metadata = crate::blacklist::download_metadata(download);
    let terms = metadata.get("tracker_terms");
    let Some(status) = status else {
        return target.is_none() && crate::seeding_goal::met(terms, None, None);
    };
    let status = crate::observed_upload::overlay_status(status, &metadata);
    let counted = status
        .seeding_time
        .or_else(|| crate::observed_seed_time::seconds(&metadata));
    let seeding_time = crate::seeding_goal::seeding_time(
        counted,
        status.state == DownloadState::Seeding,
        status.completed_at,
        download
            .completed_at
            .as_ref()
            .map(|completed| completed.get()),
        now,
    );
    crate::seeding_goal::met(terms, Some(status.ratio), seeding_time)
        && crate::seeding_goal::target_met(target, Some(status.ratio), counted)
}

/// Whether waiting for the client to stop this torrent would keep it forever.
/// Without recorded tracker terms (`guarded` has them, met by now) only a
/// torrent the client says is public counts: a private one, or one that may be,
/// has rules Mydia does not know, and removing it early can be a hit and run.
/// A torrent added after the import is not the one that was imported: someone
/// added it again, to keep it.
fn never_stops(download: &downloads::Model, status: &DownloadStatus, guarded: bool) -> bool {
    let imported_at = download.imported_at.as_ref().map(|imported| imported.get());
    let added_again =
        matches!((status.added_at, imported_at), (Some(added), Some(imported)) if added > imported);
    status.seeds_without_limit && !added_again && (guarded || status.private == Some(false))
}

fn released(download: &downloads::Model) -> bool {
    download.download_client.as_deref() == Some(BUILT_IN_NAME)
        && crate::blacklist::download_metadata(download)
            .get(RELEASED)
            .is_some_and(serde_json::Value::is_string)
}

async fn stamp_removed(
    downloads: &Downloads,
    download: &downloads::Model,
) -> Result<(), DownloadsError> {
    let row = downloads
        .get_download(download.id.0)
        .await?
        .unwrap_or_else(|| download.clone());
    let _ = downloads
        .update_download(row, |active| {
            active.client_removed_at = Set(Some(UtcSeconds::new(downloads.now())));
        })
        .await?;
    Ok(())
}

impl Downloads {
    fn config_for<'a>(
        configs: &'a [ClientConfig],
        download: &downloads::Model,
    ) -> Option<&'a ClientConfig> {
        let name = download.download_client.as_deref()?;
        configs.iter().find(|config| config.name == name)
    }

    /// `ClientRemoval.remove_torrent/3`: a torrent with no download row.
    pub async fn remove_client_torrent(
        &self,
        client_name: &str,
        client_id: &str,
        delete_files: bool,
    ) -> Result<(), RemoveTorrentError> {
        let Some((config, adapter)) = self
            .client_for_name(client_name)
            .await
            .map_err(RemoveTorrentError::Downloads)?
        else {
            return Err(RemoveTorrentError::NoClient);
        };
        match adapter
            .remove_torrent(
                &self.adapter_config(&config),
                client_id,
                crate::model::RemoveOptions { delete_files },
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(RemoveTorrentError::Client(error)),
        }
    }

    /// `ClientRemoval.list_pending_removals/1`.
    pub async fn list_pending_client_removals(
        &self,
        configs: &[ClientConfig],
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let remove_names: Vec<String> = configs
            .iter()
            .filter(|config| config.remove_completed)
            .map(|config| config.name.clone())
            .collect();
        let mut wanted =
            Condition::any().add(downloads::Column::DownloadClient.is_in(remove_names.clone()));
        if configs.iter().any(|config| config.name == BUILT_IN_NAME) {
            wanted = wanted.add(
                Condition::all()
                    .add(downloads::Column::DownloadClient.eq(BUILT_IN_NAME))
                    .add(downloads::Column::Metadata.contains(RELEASED)),
            );
        }
        let rows = downloads::Entity::find()
            .filter(wanted)
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::ClientRemovedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                let listed = row
                    .download_client
                    .as_deref()
                    .is_some_and(|name| remove_names.iter().any(|n| n == name));
                (listed || released(row)) && row.match_status.as_deref() != Some("unresolved_files")
            })
            .collect())
    }

    /// `ClientRemoval.finish_pending_removals/0`.
    pub async fn pending_client_removals(&self) -> Result<Vec<downloads::Model>, DownloadsError> {
        let configs = self.list_client_configs().await?;
        self.list_pending_client_removals(&configs).await
    }

    /// `ClientRemoval.finish_pending_removal/2`.
    pub async fn finish_pending_client_removal(
        &self,
        download: &downloads::Model,
        configs: &[ClientConfig],
    ) -> Result<RemovalResult, DownloadsError> {
        if download.match_status.as_deref() == Some("unresolved_files") {
            return Ok(RemovalResult::Skipped);
        }
        let Some(config) = Self::config_for(configs, download) else {
            tracing::warn!(
                download_id = %download.id.0,
                client = download.download_client.as_deref().unwrap_or(""),
                "Deferring client removal; download client not found"
            );
            return Ok(RemovalResult::Deferred);
        };
        // Read again: the release may have been imported once more since.
        if released(download) {
            if !self.in_library(download).await? {
                if !self.tracker_rules_known(download, config).await {
                    return Ok(RemovalResult::StillSeeding);
                }
                return self.remove_when_ready(download, config, None, false).await;
            }
            self.put_metadata_key(download.id.0, RELEASED, serde_json::Value::Null)
                .await?;
        }
        if !config.remove_completed {
            return Ok(RemovalResult::Skipped);
        }
        self.remove_when_ready(download, config, self.target_of(download), false)
            .await
    }

    /// The operator's seeding target for this download, if any.
    fn target_of(&self, download: &downloads::Model) -> Option<SeedingTarget> {
        crate::seeding_goal::target_for(
            download.download_client.as_deref(),
            self.built_in.seeding_target(),
        )
    }

    /// Whether [`terms_met`] can be trusted for a built-in client's torrent:
    /// its terms were recorded, or it is public. One that was adopted, or that
    /// an indexer said nothing about, may be private with rules of its own.
    pub(crate) async fn tracker_rules_known(
        &self,
        download: &downloads::Model,
        config: &ClientConfig,
    ) -> bool {
        let metadata = crate::blacklist::download_metadata(download);
        let public = metadata
            .pointer("/tracker_terms/private")
            .and_then(serde_json::Value::as_bool)
            == Some(false);
        if public || crate::seeding_goal::goal_applies(&metadata) {
            return true;
        }
        let Some(client_id) = download.download_client_id.as_deref() else {
            return false;
        };
        crate::clients::rqbit::is_private(&self.adapter_config(config), client_id).await
            == Some(false)
    }

    /// Whether a released torrent's files are needed after all: a library file
    /// came from it again, or an import or re-match of it waits or runs.
    async fn wanted_again(&self, download: &downloads::Model) -> Result<bool, DownloadsError> {
        for worker in [MEDIA_IMPORT.name, MEDIA_REMATCH.name] {
            let live = self.jobs.live_jobs(worker).await?;
            if live
                .iter()
                .any(|job| crate::import_jobs::is_for_download(job, download.id.0))
            {
                return Ok(true);
            }
        }
        // After the jobs: one that ended in between left its file here.
        self.in_library(download).await
    }

    /// Whether a library file, in the trash or not, came from this download's
    /// torrent.
    async fn in_library(&self, download: &downloads::Model) -> Result<bool, DownloadsError> {
        let (Some(client), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) else {
            return Ok(false);
        };
        Library::new(self.db.clone(), self.clock.clone(), self.events.clone())
            .torrent_already_imported(client, client_id)
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))
    }

    /// Library files from `torrent` were deleted for good. Once none is left,
    /// its download is marked, and [`Self::list_pending_client_removals`]
    /// lists it until the torrent is removed with its files. Only the
    /// built-in client's: other clients are the operator's to clean up.
    pub(crate) async fn release_torrent(
        &self,
        torrent: &ClientTorrentRef,
    ) -> Result<(), DownloadsError> {
        if torrent.client != BUILT_IN_NAME {
            return Ok(());
        }
        let Some(download) = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(&torrent.client))
            .filter(downloads::Column::DownloadClientId.eq(&torrent.client_id))
            .filter(downloads::Column::ImportedAt.is_not_null())
            .one(self.db.conn())
            .await?
        else {
            return Ok(());
        };
        if self.in_library(&download).await? {
            return Ok(());
        }
        self.put_metadata_key(download.id.0, RELEASED, json!(self.now().to_rfc3339()))
            .await
    }

    /// `ClientRemoval.maybe_remove_after_import/1`.
    pub async fn maybe_remove_after_import(
        &self,
        download: &downloads::Model,
    ) -> Result<RemovalResult, DownloadsError> {
        if download.match_status.as_deref() == Some("unresolved_files") {
            return Ok(RemovalResult::Skipped);
        }
        let configs = self.list_client_configs().await?;
        let Some(config) = Self::config_for(&configs, download) else {
            return Ok(RemovalResult::Deferred);
        };
        if !config.remove_completed {
            return Ok(RemovalResult::Skipped);
        }
        self.remove_when_ready(download, config, self.target_of(download), true)
            .await
    }

    async fn remove_when_ready(
        &self,
        download: &downloads::Model,
        config: &ClientConfig,
        target: Option<SeedingTarget>,
        after_import: bool,
    ) -> Result<RemovalResult, DownloadsError> {
        let Some(client_id) = download.download_client_id.as_deref() else {
            return Ok(RemovalResult::Deferred);
        };
        let adapter = crate::clients::adapter_for(config.client_type);
        let guarded = config.client_type.seeding_guard() && goal_applies(download, target.as_ref());
        let read_status = guarded || config.client_type.seed_aware();
        let status = if read_status {
            match adapter
                .get_status(&self.adapter_config(config), client_id)
                .await
            {
                Ok(status) => Some(status),
                Err(error) if error.is_not_found() => {
                    stamp_removed(self, download).await?;
                    return Ok(RemovalResult::Removed);
                }
                Err(error) => {
                    if after_import {
                        tracing::warn!(
                            download_id = %download.id.0,
                            %error,
                            "Could not read status for post-import removal"
                        );
                        return Ok(RemovalResult::Deferred);
                    }
                    return Err(error.into());
                }
            }
        } else {
            None
        };
        if guarded && !terms_met(download, status.as_ref(), target.as_ref(), self.now()) {
            return Ok(RemovalResult::StillSeeding);
        }
        if config.client_type.seed_aware()
            && let Some(status) = status.as_ref()
            && !matches!(
                status.state,
                DownloadState::Paused | DownloadState::Completed
            )
            && !never_stops(download, status, guarded)
        {
            return Ok(if after_import {
                RemovalResult::Deferred
            } else {
                RemovalResult::StillSeeding
            });
        }
        // Last, so an import asked for during the checks above is seen.
        if released(download) && self.wanted_again(download).await? {
            return Ok(RemovalResult::Skipped);
        }
        match adapter
            .remove_torrent(
                &self.adapter_config(config),
                client_id,
                crate::model::RemoveOptions { delete_files: true },
            )
            .await
        {
            Ok(()) => {
                stamp_removed(self, download).await?;
                Ok(RemovalResult::Removed)
            }
            Err(error) if error.is_not_found() => {
                stamp_removed(self, download).await?;
                Ok(RemovalResult::Removed)
            }
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Debug)]
pub enum RemoveTorrentError {
    NoClient,
    Client(crate::clients::ClientError),
    Downloads(DownloadsError),
}

impl std::fmt::Display for RemoveTorrentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoClient => f.write_str("no_client"),
            Self::Client(error) => write!(f, "{error}"),
            Self::Downloads(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RemoveTorrentError {}
