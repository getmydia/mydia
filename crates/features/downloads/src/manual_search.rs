//! Downloads-side context for the manual search dialog
//! (`Mydia.Downloads.Queue.Duplicates.blocking_downloads/2` and
//! `Mydia.Downloads.PriorAttempts.for_results/3`).
//!
//! `downloads` registers [`DownloadsManualSearch`] in `Services` from
//! `DownloadsFeature::provide`; the indexers manual-search endpoint reads both
//! panels through it.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use mydia_indexers::hooks::ManualSearchDownloads;
use mydia_indexers::model::{BlockingDownload, ManualSearchContext, PriorAttempt, SearchResult};
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::Value;

use crate::blacklist::{
    download_metadata, fallback_guid, info_hash_from_url, normalize_indexer, normalize_info_hash,
};
use crate::entities::{downloads, release_blacklist};
use crate::error::DownloadsError;
use crate::history::{public_link, public_metadata};
use crate::service::Downloads;

/// `DownloadsFeature`'s manual-search context hook over `downloads` and
/// `release_blacklist`.
#[derive(Clone)]
pub struct DownloadsManualSearch {
    downloads: Downloads,
}

impl DownloadsManualSearch {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }

    /// `Queue.Duplicates.blocking_downloads_query/4`'s target scope, database
    /// only. A whole-show (TV) context has no blocking target: its grab
    /// dedupes by release URL instead.
    async fn blocking_rows(
        &self,
        target: &ManualSearchContext,
    ) -> Result<Vec<downloads::Model>, DownloadsError> {
        let Some(media_item_id) = target.media_item_id else {
            return Ok(Vec::new());
        };
        if target.episode_id.is_none()
            && target.season_number.is_none()
            && target.media_kind.as_deref() == Some("tv_show")
        {
            return Ok(Vec::new());
        }
        let occupying = Condition::all()
            .add(downloads::Column::ImportedAt.is_null())
            .add(downloads::Column::ErrorMessage.is_null())
            .add(
                Condition::any()
                    .add(downloads::Column::ImportFailedAt.is_null())
                    .add(downloads::Column::ImportNextRetryAt.is_not_null()),
            );
        let mut query = downloads::Entity::find().filter(occupying);
        if let Some(episode_id) = target.episode_id {
            query =
                query.filter(downloads::Column::EpisodeId.eq(mydia_db::types::DbUuid(episode_id)));
        } else {
            query = query
                .filter(downloads::Column::MediaItemId.eq(mydia_db::types::DbUuid(media_item_id)));
        }
        let rows = query
            .order_by_asc(downloads::Column::InsertedAt)
            .order_by_asc(downloads::Column::Id)
            .all(self.downloads.db.conn())
            .await?;
        if target.episode_id.is_some() || target.season_number.is_none() {
            return Ok(rows);
        }
        let season = target.season_number;
        Ok(rows
            .into_iter()
            .filter(|row| {
                let metadata = download_metadata(row);
                metadata.get("season_pack").and_then(Value::as_bool) == Some(true)
                    && metadata
                        .get("season_number")
                        .and_then(Value::as_i64)
                        .and_then(|value| i32::try_from(value).ok())
                        == season
            })
            .collect())
    }

    /// `Downloads.Queue.Duplicates.failed_attempts/3`: failed downloads for
    /// the same target whose download URL is one of `results`, newest per URL.
    async fn failed_attempts(
        &self,
        target: &ManualSearchContext,
        results: &[SearchResult],
    ) -> Result<HashMap<String, PriorAttempt>, DownloadsError> {
        let urls: Vec<String> = results
            .iter()
            .map(|result| result.download_url.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if urls.is_empty() {
            return Ok(HashMap::new());
        }
        let mut query = downloads::Entity::find()
            .filter(downloads::Column::DownloadUrl.is_in(urls))
            .filter(downloads::Column::ErrorMessage.is_not_null());
        if let Some(episode_id) = target.episode_id {
            query =
                query.filter(downloads::Column::EpisodeId.eq(mydia_db::types::DbUuid(episode_id)));
        } else if let Some(season_number) = target.season_number {
            let Some(media_item_id) = target.media_item_id else {
                return Ok(HashMap::new());
            };
            query = query
                .filter(downloads::Column::MediaItemId.eq(mydia_db::types::DbUuid(media_item_id)));
            let rows = query
                .order_by_desc(downloads::Column::UpdatedAt)
                .order_by_desc(downloads::Column::Id)
                .all(self.downloads.db.conn())
                .await?;
            let season = Some(season_number);
            return Ok(failed_map(rows.into_iter().filter(|row| {
                let metadata = download_metadata(row);
                metadata.get("season_pack").and_then(Value::as_bool) == Some(true)
                    && metadata
                        .get("season_number")
                        .and_then(Value::as_i64)
                        .and_then(|value| i32::try_from(value).ok())
                        == season
            })));
        } else if let Some(media_item_id) = target.media_item_id {
            query = query
                .filter(downloads::Column::MediaItemId.eq(mydia_db::types::DbUuid(media_item_id)));
        } else {
            return Ok(HashMap::new());
        }
        let rows = query
            .order_by_desc(downloads::Column::UpdatedAt)
            .order_by_desc(downloads::Column::Id)
            .all(self.downloads.db.conn())
            .await?;
        Ok(failed_map(rows.into_iter()))
    }

    /// `PriorAttempts.blacklisted_attempts/1`: active bans matching the
    /// result's `(indexer, guid)`/fallback keys or infohash; newest wins.
    async fn blacklisted_attempts(
        &self,
        results: &[SearchResult],
    ) -> Result<HashMap<String, PriorAttempt>, DownloadsError> {
        let keyed: Vec<(String, String, Vec<String>, Option<String>)> = results
            .iter()
            .map(|result| {
                let indexer = normalize_indexer(&result.indexer);
                let guids = result_guids(result);
                let hash = info_hash_from_url(Some(&result.download_url));
                (result.download_url.clone(), indexer, guids, hash)
            })
            .collect();
        let indexers: Vec<String> = keyed
            .iter()
            .map(|(_, indexer, _, _)| indexer.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let guids: Vec<String> = keyed
            .iter()
            .flat_map(|(_, _, guids, _)| guids.iter().cloned())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let hashes: Vec<String> = keyed
            .iter()
            .filter_map(|(_, _, _, hash)| hash.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();

        let mut condition = Condition::any();
        let mut any = false;
        if !indexers.is_empty() && !guids.is_empty() {
            let guid_condition = Condition::any()
                .add(release_blacklist::Column::Guid.is_in(guids.clone()))
                .add(release_blacklist::Column::FallbackGuid.is_in(guids));
            condition = condition.add(
                Condition::all()
                    .add(release_blacklist::Column::Indexer.is_in(indexers))
                    .add(guid_condition),
            );
            any = true;
        }
        if !hashes.is_empty() {
            condition = condition.add(release_blacklist::Column::InfoHash.is_in(hashes));
            any = true;
        }
        if !any {
            return Ok(HashMap::new());
        }
        let now = self.downloads.now();
        let rows = release_blacklist::Entity::find()
            .filter(condition)
            .order_by_asc(release_blacklist::Column::InsertedAt)
            .order_by_asc(release_blacklist::Column::Id)
            .all(self.downloads.db.conn())
            .await?;
        let active: Vec<release_blacklist::Model> = rows
            .into_iter()
            .filter(|row| row.expires_at.as_ref().is_none_or(|at| at.get() > now))
            .collect();
        let mut by_key: HashMap<(String, String), &release_blacklist::Model> = HashMap::new();
        let mut by_hash: HashMap<String, &release_blacklist::Model> = HashMap::new();
        for row in &active {
            let indexer = normalize_indexer(&row.indexer);
            by_key.insert((indexer.clone(), row.guid.clone()), row);
            if let Some(fallback) = row.fallback_guid.as_ref() {
                by_key.insert((indexer, fallback.clone()), row);
            }
            if let Some(hash) = row.info_hash.as_ref() {
                by_hash.insert(normalize_info_hash(hash), row);
            }
        }
        let mut attempts = HashMap::new();
        for (url, indexer, guids, hash) in keyed {
            let found = guids
                .iter()
                .find_map(|guid| by_key.get(&(indexer.clone(), guid.clone())))
                .or_else(|| hash.as_ref().and_then(|hash| by_hash.get(hash)));
            if let Some(row) = found {
                attempts.insert(
                    url,
                    PriorAttempt {
                        kind: "blacklisted".to_owned(),
                        reason: Some(row.failure_reason.clone()),
                        at: row.inserted_at.get(),
                    },
                );
            }
        }
        Ok(attempts)
    }
}

fn failed_map(rows: impl Iterator<Item = downloads::Model>) -> HashMap<String, PriorAttempt> {
    let mut attempts = HashMap::new();
    for row in rows {
        let Some(url) = row.download_url.clone() else {
            continue;
        };
        attempts.entry(url).or_insert_with(|| PriorAttempt {
            kind: "failed".to_owned(),
            reason: row.error_message.clone(),
            at: row.updated_at.get(),
        });
    }
    attempts
}

/// `Blacklists.release_guids/1` for a search result: primary guid (else the
/// `sha256:` fallback) plus the legacy fallback key.
fn result_guids(result: &SearchResult) -> Vec<String> {
    let legacy = fallback_guid(
        Some(&result.indexer),
        Some(&result.title),
        Some(result.size),
    );
    let primary = result
        .guid
        .as_deref()
        .filter(|guid| !guid.is_empty())
        .map_or_else(|| legacy.clone(), str::to_owned);
    if legacy == primary {
        vec![primary]
    } else {
        vec![primary, legacy]
    }
}

fn blocking_status(row: &downloads::Model) -> String {
    if row.imported_at.is_some() {
        "imported".to_owned()
    } else if row.completed_at.is_some() {
        "completed".to_owned()
    } else if row.download_client.is_none() && row.download_client_id.is_none() {
        "grabbing".to_owned()
    } else {
        "downloading".to_owned()
    }
}

#[async_trait]
impl ManualSearchDownloads for DownloadsManualSearch {
    async fn blocking_downloads(
        &self,
        target: &ManualSearchContext,
    ) -> Result<Vec<BlockingDownload>, String> {
        let rows = self
            .blocking_rows(target)
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let status = blocking_status(&row);
                let metadata = public_metadata(&download_metadata(&row));
                BlockingDownload {
                    id: row.id.0,
                    title: row.title,
                    indexer: row.indexer,
                    download_url: row.download_url.as_deref().map(public_link),
                    media_item_id: row.media_item_id.map(|id| id.0),
                    episode_id: row.episode_id.map(|id| id.0),
                    library_path_id: row.library_path_id.map(|id| id.0),
                    download_client: row.download_client,
                    download_client_id: row.download_client_id,
                    status,
                    metadata,
                    inserted_at: row.inserted_at.get(),
                    updated_at: row.updated_at.get(),
                }
            })
            .collect())
    }

    async fn prior_attempts(
        &self,
        target: &ManualSearchContext,
        results: &[SearchResult],
    ) -> Result<HashMap<String, PriorAttempt>, String> {
        if results.is_empty() {
            return Ok(HashMap::new());
        }
        let mut attempts = self
            .failed_attempts(target, results)
            .await
            .map_err(|error| error.to_string())?;
        let blacklisted = self
            .blacklisted_attempts(results)
            .await
            .map_err(|error| error.to_string())?;
        // `Map.merge(failed, blacklisted)`: a blacklist entry is the stronger
        // statement for the same URL.
        attempts.extend(blacklisted);
        Ok(attempts)
    }
}
