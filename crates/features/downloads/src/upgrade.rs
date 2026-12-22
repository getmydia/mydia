//! Download-side hooks for `Mydia.Upgrades`, registered in
//! `DownloadsFeature::provide` as `mydia_library::hooks::UpgradeDownloads`:
//! occupying downloads (for eligibility and active season packs), download
//! metadata (release title and season-pack flag), and the upgrade rejection
//! blacklist paths (`Upgrades.maybe_blacklist_download/2`,
//! `Upgrades.blacklist_redundant_upgrade/2`).

use std::collections::HashSet;

use async_trait::async_trait;
use mydia_db::types::DbUuid;
use mydia_library::hooks::{EpisodeSeasonKey, UpgradeDownloadInfo, UpgradeDownloads};
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use serde_json::Value;
use uuid::Uuid;

use crate::blacklist::{download_ban_opts, download_metadata, extract_download_key};
use crate::entities::downloads;
use crate::service::Downloads;

/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// Elixir `Download.occupying/1`: not imported, not errored, and not
/// terminally failed to import (a scheduled retry still occupies).
fn occupying() -> Condition {
    Condition::all()
        .add(downloads::Column::ImportedAt.is_null())
        .add(downloads::Column::ErrorMessage.is_null())
        .add(
            Condition::any()
                .add(downloads::Column::ImportFailedAt.is_null())
                .add(downloads::Column::ImportNextRetryAt.is_not_null()),
        )
}

#[derive(Clone)]
pub struct DownloadsUpgradeHooks {
    downloads: Downloads,
}

impl DownloadsUpgradeHooks {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }

    async fn occuptying_ids(&self, column: downloads::Column) -> Result<HashSet<Uuid>, String> {
        let rows: Vec<DbUuid> = downloads::Entity::find()
            .select_only()
            .column(column)
            .distinct()
            .filter(occupying())
            .filter(column.is_not_null())
            .into_tuple()
            .all(self.downloads.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.into_iter().map(|id| id.0).collect())
    }

    async fn maybe_blacklist_download(
        &self,
        download: &downloads::Model,
        media_file_id: Option<Uuid>,
    ) -> bool {
        let metadata = download_metadata(download);
        if metadata.get("season_pack").and_then(Value::as_bool) == Some(true) {
            tracing::info!(
                download_id = %download.id.0,
                media_file_id = ?media_file_id,
                "Not blacklisting a season pack whose per-episode copy lost the upgrade comparison: a pack can legitimately upgrade some episodes and not others"
            );
            return false;
        }
        self.do_blacklist(download, media_file_id).await
    }

    async fn do_blacklist(&self, download: &downloads::Model, media_file_id: Option<Uuid>) -> bool {
        let Ok((indexer, guid)) = extract_download_key(download) else {
            tracing::error!(
                download_id = %download.id.0,
                media_file_id = ?media_file_id,
                "Could not blacklist rejected upgrade release: no traceable (indexer, guid) for the originating download"
            );
            return false;
        };
        let title = if download.title.is_empty() {
            "Unknown release"
        } else {
            download.title.as_str()
        };
        let opts = download_ban_opts(download);
        match self
            .downloads
            .add_blacklist(&indexer, &guid, title, "upgrade_rejected", &opts)
            .await
        {
            Ok(_) => true,
            Err(error) => {
                tracing::error!(
                    download_id = %download.id.0,
                    media_file_id = ?media_file_id,
                    title = %download.title,
                    %error,
                    "Failed to blacklist rejected upgrade release"
                );
                false
            }
        }
    }

    async fn load_download(&self, download_id: Uuid) -> Result<Option<downloads::Model>, String> {
        self.downloads
            .get_download(download_id)
            .await
            .map_err(|error| error.to_string())
    }
}

#[async_trait]
impl UpgradeDownloads for DownloadsUpgradeHooks {
    async fn occupying_media_item_ids(&self) -> Result<HashSet<Uuid>, String> {
        self.occuptying_ids(downloads::Column::MediaItemId).await
    }

    async fn occupying_episode_ids(&self) -> Result<HashSet<Uuid>, String> {
        self.occuptying_ids(downloads::Column::EpisodeId).await
    }

    async fn episodes_in_active_season_packs(
        &self,
        episodes: &[EpisodeSeasonKey],
    ) -> Result<HashSet<Uuid>, String> {
        if episodes.is_empty() {
            return Ok(HashSet::new());
        }
        let mut media_item_ids: Vec<Uuid> = episodes
            .iter()
            .map(|episode| episode.media_item_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        media_item_ids.sort_unstable();
        let mut covered: HashSet<(Uuid, i32)> = HashSet::new();
        let conn = self.downloads.db.conn();
        for chunk in media_item_ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<(Option<DbUuid>, Option<String>)> = downloads::Entity::find()
                .select_only()
                .column(downloads::Column::MediaItemId)
                .column(downloads::Column::Metadata)
                .filter(occupying())
                .filter(downloads::Column::MediaItemId.is_in(keys))
                .into_tuple()
                .all(conn)
                .await
                .map_err(|error| error.to_string())?;
            for (media_item_id, metadata) in rows {
                let Some(media_item_id) = media_item_id else {
                    continue;
                };
                let metadata = metadata
                    .as_deref()
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .unwrap_or(Value::Null);
                if metadata.get("season_pack").and_then(Value::as_bool) != Some(true) {
                    continue;
                }
                let Some(season_number) = metadata
                    .get("season_number")
                    .and_then(Value::as_i64)
                    .and_then(|number| i32::try_from(number).ok())
                else {
                    continue;
                };
                covered.insert((media_item_id.0, season_number));
            }
        }
        Ok(episodes
            .iter()
            .filter(|episode| covered.contains(&(episode.media_item_id, episode.season_number)))
            .map(|episode| episode.episode_id)
            .collect())
    }

    async fn upgrade_download(
        &self,
        download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String> {
        let Some(row) = self.load_download(download_id).await? else {
            return Ok(None);
        };
        let metadata = download_metadata(&row);
        Ok(Some(UpgradeDownloadInfo {
            title: Some(row.title.clone()),
            season_pack: metadata.get("season_pack").and_then(Value::as_bool) == Some(true),
        }))
    }

    async fn blacklist_upgrade_release(
        &self,
        download_id: Uuid,
        media_file_id: Option<Uuid>,
    ) -> Result<bool, String> {
        let Some(row) = self.load_download(download_id).await? else {
            tracing::error!(
                download_id = %download_id,
                media_file_id = ?media_file_id,
                "Could not blacklist rejected upgrade release: no traceable (indexer, guid) for the originating download"
            );
            return Ok(false);
        };
        Ok(self.maybe_blacklist_download(&row, media_file_id).await)
    }

    async fn blacklist_redundant_upgrade(
        &self,
        download_id: Uuid,
        target_media_file_id: Uuid,
    ) -> Result<bool, String> {
        let row = self.load_download(download_id).await?;
        let title = row
            .as_ref()
            .map_or("Unknown release", |row| row.title.as_str());
        tracing::warn!(
            media_file_id = %target_media_file_id,
            download_id = %download_id,
            title,
            "Upgrade grab imported onto the file it was meant to replace; blacklisting the release"
        );
        let Some(row) = row else {
            tracing::error!(
                download_id = %download_id,
                media_file_id = %target_media_file_id,
                "Could not blacklist rejected upgrade release: no traceable (indexer, guid) for the originating download"
            );
            return Ok(false);
        };
        Ok(self
            .maybe_blacklist_download(&row, Some(target_media_file_id))
            .await)
    }
}
