//! Deferred Remove After Import cleanup and seeding-goal guards
//! (`Mydia.Downloads.ClientRemoval`).
//!
//! `SIMPLIFIED(client_removal)`: the built-in client's operator seeding target
//! is not ported, so only the tracker terms frozen in
//! `download.metadata["tracker_terms"]` are checked. The observed seeding
//! time/upload counters are not tracked either; only the client-reported
//! `ratio/seeding_time` and the `completed_at` wall-clock fallback are used.

use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};

use crate::clients::helpers;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, DownloadState, DownloadStatus};
use crate::service::Downloads;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalResult {
    Removed,
    Skipped,
    StillSeeding,
    Deferred,
}

fn terms(download: &downloads::Model) -> Option<serde_json::Value> {
    let metadata = crate::blacklist::download_metadata(download);
    metadata.get("tracker_terms").cloned()
}

fn terms_apply(terms: Option<&serde_json::Value>) -> bool {
    let Some(terms) = terms else {
        return false;
    };
    terms.get("private").and_then(serde_json::Value::as_bool) == Some(true)
        || terms
            .get("minimum_ratio")
            .and_then(serde_json::Value::as_f64)
            .is_some()
        || terms
            .get("minimum_seed_time")
            .and_then(serde_json::Value::as_f64)
            .is_some()
}

fn goal_applies(download: &downloads::Model) -> bool {
    terms_apply(terms(download).as_ref())
}

fn reached(value: Option<f64>, required: Option<f64>) -> bool {
    matches!((value, required), (Some(v), Some(r)) if v >= r)
}

fn terms_met(download: &downloads::Model, status: Option<&DownloadStatus>) -> bool {
    let Some(terms) = terms(download) else {
        return true;
    };
    if !terms_apply(Some(&terms)) {
        return true;
    }
    let ratio = status.map(|s| s.ratio);
    let minimum_ratio = terms
        .get("minimum_ratio")
        .and_then(serde_json::Value::as_f64);
    let minimum_seed_time = terms
        .get("minimum_seed_time")
        .and_then(serde_json::Value::as_f64);
    let now = chrono::Utc::now();
    let seeding_time = status
        .and_then(|s| s.seeding_time.map(|v| v as f64))
        .or_else(|| {
            if status.is_some_and(|s| s.state == DownloadState::Seeding) {
                download
                    .completed_at
                    .as_ref()
                    .map(|completed| (now - completed.get()).num_seconds().max(0) as f64)
            } else {
                None
            }
        });
    let ratio_met = reached(ratio, minimum_ratio);
    let time_met = reached(seeding_time, minimum_seed_time);
    match (minimum_ratio, minimum_seed_time) {
        (None, None) => false,
        (Some(_), None) => ratio_met,
        (None, Some(_)) => time_met,
        (Some(_), Some(_)) => ratio_met || time_met,
    }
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
                &config.adapter_config(),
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
    pub async fn pending_client_removals(
        &self,
    ) -> Result<(Vec<ClientConfig>, Vec<downloads::Model>), DownloadsError> {
        let configs = self.list_client_configs().await?;
        let pending = self.list_pending_client_removals(&configs).await?;
        Ok((configs, pending))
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
        let guarded = config.client_type.seeding_guard() && goal_applies(download);
        let read_status = guarded || config.client_type.seed_aware();
        let status = if read_status {
            match adapter
                .get_status(&config.adapter_config(), client_id)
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
        if guarded && !terms_met(download, status.as_ref()) {
            return Ok(RemovalResult::StillSeeding);
        }
        if config.client_type.seed_aware()
            && let Some(status) = status.as_ref()
            && !matches!(
                status.state,
                DownloadState::Paused | DownloadState::Completed
            )
        {
            return Ok(if after_import {
                RemovalResult::Deferred
            } else {
                RemovalResult::StillSeeding
            });
        }
        match adapter
            .remove_torrent(
                &config.adapter_config(),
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

    /// Whether the client's type never seeds (used by import cleanup).
    pub async fn client_non_seeding(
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

// Keep the shared helpers import used for future volume-factor display.
const _: fn(&str) -> String = helpers::redact_url;
const _: fn(&downloads::Model) -> bool = |_| true;
#[allow(dead_code, reason = "used by tests for direct row setup")]
fn _db_uuid(value: uuid::Uuid) -> DbUuid {
    DbUuid(value)
}
