//! `DownloadsActivity`: the library's [`DownloadActivity`] hook over the
//! `downloads` table, registered in `DownloadsFeature::provide`.

use std::collections::HashSet;

use async_trait::async_trait;
use mydia_db::Db;
use mydia_db::types::DbUuid;
use mydia_library::hooks::{ActiveDownloads, ClientTorrentRef, DownloadActivity};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use crate::entities::downloads;

/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// Elixir `LibraryListing.active_downloads/0` (`Media.download_active?/1`
/// in SQL): neither completed nor errored.
fn active() -> Condition {
    Condition::all()
        .add(downloads::Column::CompletedAt.is_null())
        .add(downloads::Column::ErrorMessage.is_null())
}

/// Elixir `Downloads.Queries.in_flight/1`: not imported, errored, queued
/// for removal or gone from the client, and not terminally failed to import
/// (a scheduled retry keeps it in flight).
fn in_flight() -> Condition {
    Condition::all()
        .add(downloads::Column::ImportedAt.is_null())
        .add(downloads::Column::ErrorMessage.is_null())
        .add(downloads::Column::RemovalRequestedAt.is_null())
        .add(downloads::Column::ClientRemovedAt.is_null())
        .add(
            Condition::any()
                .add(downloads::Column::ImportFailedAt.is_null())
                .add(downloads::Column::ImportNextRetryAt.is_not_null()),
        )
}

/// Download state for the library, read from `downloads`.
#[derive(Clone)]
pub struct DownloadsActivity {
    db: Db,
}

impl DownloadsActivity {
    pub fn new(db: Db) -> Self {
        Self { db }
    }

    async fn ids(
        &self,
        column: downloads::Column,
        cond: Condition,
    ) -> Result<HashSet<Uuid>, String> {
        let rows: Vec<DbUuid> = downloads::Entity::find()
            .select_only()
            .column(column)
            .distinct()
            .filter(cond)
            .filter(column.is_not_null())
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        Ok(rows.into_iter().map(|u| u.0).collect())
    }

    async fn chunked(
        &self,
        column: downloads::Column,
        ids: &[Uuid],
        cond: fn() -> Condition,
    ) -> Result<HashSet<Uuid>, String> {
        let mut out = HashSet::new();
        for chunk in ids.chunks(ID_CHUNK) {
            let chunk = chunk.iter().copied().map(DbUuid);
            out.extend(self.ids(column, cond().add(column.is_in(chunk))).await?);
        }
        Ok(out)
    }
}

#[async_trait]
impl DownloadActivity for DownloadsActivity {
    async fn active(&self, media_item_ids: &[Uuid]) -> Result<ActiveDownloads, String> {
        Ok(ActiveDownloads {
            items: self
                .chunked(downloads::Column::MediaItemId, media_item_ids, active)
                .await?,
            episodes: self.ids(downloads::Column::EpisodeId, active()).await?,
        })
    }

    async fn in_flight_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        self.chunked(downloads::Column::EpisodeId, episode_ids, in_flight)
            .await
    }

    async fn in_flight_items(&self, media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        self.chunked(downloads::Column::MediaItemId, media_item_ids, in_flight)
            .await
    }

    async fn occupying_episodes(&self, episode_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        self.chunked(downloads::Column::EpisodeId, episode_ids, occupying)
            .await
    }

    async fn occupying_items(&self, media_item_ids: &[Uuid]) -> Result<HashSet<Uuid>, String> {
        self.chunked(downloads::Column::MediaItemId, media_item_ids, occupying)
            .await
    }

    async fn item_downloads(&self, media_item_id: Uuid) -> Result<HashSet<Uuid>, String> {
        self.ids(
            downloads::Column::Id,
            Condition::all().add(downloads::Column::MediaItemId.eq(DbUuid(media_item_id))),
        )
        .await
    }

    /// `Deletion.in_use?/2`'s downloads query: any row attached to
    /// `media_item_id` or one of `episode_ids`, in any state.
    async fn references_item(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<bool, String> {
        let item = downloads::Entity::find()
            .filter(downloads::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .limit(1)
            .one(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        if item.is_some() {
            return Ok(true);
        }
        for chunk in episode_ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let row = downloads::Entity::find()
                .filter(downloads::Column::EpisodeId.is_in(keys))
                .limit(1)
                .one(self.db.conn())
                .await
                .map_err(|e| e.to_string())?;
            if row.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `Deletion.client_torrents/1`'s downloads-table half: rows attached to
    /// `media_item_id` or any of `episode_ids` whose client pair is set.
    async fn client_torrents(
        &self,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<Vec<ClientTorrentRef>, String> {
        let not_null = Condition::all()
            .add(downloads::Column::DownloadClient.is_not_null())
            .add(downloads::Column::DownloadClientId.is_not_null());
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut push = |client: String, client_id: String| {
            if client.is_empty() || client_id.is_empty() {
                return;
            }
            if seen.insert((client.clone(), client_id.clone())) {
                out.push(ClientTorrentRef { client, client_id });
            }
        };

        let item_rows: Vec<(Option<String>, Option<String>)> = downloads::Entity::find()
            .select_only()
            .column(downloads::Column::DownloadClient)
            .column(downloads::Column::DownloadClientId)
            .filter(not_null.clone())
            .filter(downloads::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .order_by_asc(downloads::Column::Id)
            .into_tuple()
            .all(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        for (client, client_id) in item_rows {
            if let (Some(client), Some(client_id)) = (client, client_id) {
                push(client, client_id);
            }
        }
        for chunk in episode_ids.chunks(ID_CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let rows: Vec<(Option<String>, Option<String>)> = downloads::Entity::find()
                .select_only()
                .column(downloads::Column::DownloadClient)
                .column(downloads::Column::DownloadClientId)
                .filter(not_null.clone())
                .filter(downloads::Column::EpisodeId.is_in(keys))
                .order_by_asc(downloads::Column::Id)
                .into_tuple()
                .all(self.db.conn())
                .await
                .map_err(|e| e.to_string())?;
            for (client, client_id) in rows {
                if let (Some(client), Some(client_id)) = (client, client_id) {
                    push(client, client_id);
                }
            }
        }
        Ok(out)
    }
}

/// Elixir `Download.occupying/1`: not imported, not errored, and not
/// terminally failed to import (a scheduled retry still occupies).
pub(crate) fn occupying() -> Condition {
    Condition::all()
        .add(downloads::Column::ImportedAt.is_null())
        .add(downloads::Column::ErrorMessage.is_null())
        .add(
            Condition::any()
                .add(downloads::Column::ImportFailedAt.is_null())
                .add(downloads::Column::ImportNextRetryAt.is_not_null()),
        )
}

fn occupying_show() -> Condition {
    occupying().add(downloads::Column::EpisodeId.is_null())
}

/// What Smart Space must not touch while a download occupies it
/// (`SmartSpace.Loader.load_in_flight/1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Occupied {
    /// Of the asked episodes, those with an occupying download.
    pub episodes: HashSet<Uuid>,
    /// Of the asked media items, those with an occupying download for the
    /// whole item (no episode).
    pub items: HashSet<Uuid>,
}

impl DownloadsActivity {
    /// Occupying downloads on `episode_ids` and, without an episode, on
    /// `media_item_ids`.
    pub async fn occupied(
        &self,
        media_item_ids: &[Uuid],
        episode_ids: &[Uuid],
    ) -> Result<Occupied, String> {
        Ok(Occupied {
            episodes: self
                .chunked(downloads::Column::EpisodeId, episode_ids, occupying)
                .await?,
            items: self
                .chunked(
                    downloads::Column::MediaItemId,
                    media_item_ids,
                    occupying_show,
                )
                .await?,
        })
    }
}
