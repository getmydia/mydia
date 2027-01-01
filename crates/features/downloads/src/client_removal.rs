//! Deferred Remove After Import cleanup and seeding-goal guards
//! (`Mydia.Downloads.ClientRemoval`).
//!
//! A download is kept until its tracker's terms and, for the built-in
//! client, the operator's seeding target are both met
//! ([`crate::seeding_goal`]). After that, a seed-aware client's torrent is
//! kept until the client stops it, unless the client says that no limit ever
//! will ([`never_stops`]). Imports from before the upgrade to 1.0 keep the rule
//! they were made under ([`crate::upgraded_imports`]).

use chrono::{DateTime, Utc};
use mydia_db::types::UtcSeconds;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};

use crate::built_in::config::SeedingTarget;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, ClientType, DownloadState, DownloadStatus};
use crate::service::Downloads;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalResult {
    Removed,
    Skipped,
    StillSeeding,
    Deferred,
}

/// What decides whether a torrent whose goals are met may go.
#[derive(Debug, Clone, Copy)]
struct Rule {
    /// It has goals, and they are met by now.
    guarded: bool,
    /// The operator's target of the built-in client is one of them.
    has_target: bool,
    /// It was imported before the upgrade to 1.0.
    earlier: bool,
}

/// `target` is already the one that applies to this download.
fn goal_applies(download: &downloads::Model, target: Option<&SeedingTarget>) -> bool {
    let metadata = crate::blacklist::download_metadata(download);
    target.is_some() || crate::seeding_goal::goal_applies(&metadata)
}

fn terms_met(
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
        if remove_names.is_empty() {
            return Ok(Vec::new());
        }
        let rows = downloads::Entity::find()
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::ClientRemovedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .filter(|row| {
                row.download_client
                    .as_deref()
                    .is_some_and(|name| remove_names.iter().any(|n| n == name))
                    && row.match_status.as_deref() != Some("unresolved_files")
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
        if !config.remove_completed {
            return Ok(RemovalResult::Skipped);
        }
        self.remove_when_ready(download, config, false).await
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
        self.remove_when_ready(download, config, true).await
    }

    /// Whether a torrent whose known goals are met (`guarded`) or absent may
    /// go: its client stopped it, or never will. An `earlier` import, from
    /// before the upgrade to 1.0, goes only as it did then: once its client
    /// stopped it, or the built-in client's target (`has_target`) is met.
    async fn done_seeding(
        &self,
        download: &downloads::Model,
        config: &ClientConfig,
        client_id: &str,
        status: &DownloadStatus,
        rule: Rule,
    ) -> bool {
        if config.client_type == ClientType::Rqbit {
            // rqbit has no limits of its own, so a stopped torrent says nothing.
            if rule.earlier && config.built_in.is_some() && !rule.has_target {
                return false;
            }
            // The target alone does not cover a private tracker's rules.
            let metadata = crate::blacklist::download_metadata(download);
            return crate::seeding_goal::goal_applies(&metadata)
                || crate::clients::rqbit::is_private(&self.adapter_config(config), client_id)
                    .await
                    == Some(false);
        }
        matches!(
            status.state,
            DownloadState::Paused | DownloadState::Completed
        ) || (!rule.earlier && never_stops(download, status, rule.guarded))
    }

    async fn remove_when_ready(
        &self,
        download: &downloads::Model,
        config: &ClientConfig,
        after_import: bool,
    ) -> Result<RemovalResult, DownloadsError> {
        let Some(client_id) = download.download_client_id.as_deref() else {
            return Ok(RemovalResult::Deferred);
        };
        let adapter = crate::clients::adapter_for(config.client_type);
        let target = crate::seeding_goal::target_for(
            download.download_client.as_deref(),
            self.built_in.seeding_target(),
        );
        let guarded = config.client_type.seeding_guard() && goal_applies(download, target.as_ref());
        let status = if config.client_type.seeding_guard() {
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
        if let Some(status) = status.as_ref() {
            let rule = Rule {
                guarded,
                has_target: target.is_some(),
                earlier: self.imported_before_upgrade(download).await?,
            };
            if !self
                .done_seeding(download, config, client_id, status, rule)
                .await
            {
                return Ok(if after_import {
                    RemovalResult::Deferred
                } else {
                    RemovalResult::StillSeeding
                });
            }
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
