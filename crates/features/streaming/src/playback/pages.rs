//! Keyset page reads over `playback_progress` for the plugin host
//! (`Playback.list_user_progress_page/2` and `Playback.list_user_history/2`):
//! each row is enriched with the movie's external ids or the episode's
//! coordinates and its show's external ids, as Elixir's `preload:
//! [:media_item, episode: :media_item]` supplies.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _,
};
use uuid::Uuid;

use super::{Playback, PlaybackError};
use crate::entities::playback_progress::{self, Model};

/// One enriched progress row (`to_playback_progress/2`'s dimensions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackPageRow {
    /// The `playback_progress` row id, the cursor tie-breaker.
    pub id: Uuid,
    pub user_id: Uuid,
    /// `movie` or `episode` (`episode_id` present).
    pub item_type: String,
    /// The movie row's media item, or an episode history row's show.
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    /// The movie's external ids, or the episode's show's.
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    /// The episode's coordinates; `None` for a movie row or an episode whose
    /// row no longer exists.
    pub season_number: Option<i32>,
    pub episode_number: Option<i32>,
    pub watched: bool,
    pub position_seconds: Option<i32>,
    pub duration_seconds: Option<i32>,
    pub last_watched_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
    /// The row's `last_write_origin` (the `origin` field for 1.5 guests).
    pub last_write_origin: Option<String>,
}

/// Elixir's `preload: [:media_item, episode: :media_item]` reads the
/// associations unscoped; an unrestricted principal gives `Library` that
/// same view (the plugin host already applies its own consent scope).
fn all_items_principal() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::ApiKey,
    )
}

fn limit_u64(limit: usize) -> u64 {
    u64::try_from(limit).unwrap_or(u64::MAX)
}

impl Playback {
    /// `Playback.list_user_progress_page/2`: one keyset page of progress rows
    /// for `user_ids`, ordered by `(updated_at, id)`, with Elixir's rows
    /// enriched with external ids and episode coordinates. `updated_since`
    /// keeps rows updated at or after it; `after` is the last row of the
    /// previous page (`updated_at`, `id`), strictly after.
    pub async fn list_user_progress_page(
        &self,
        user_ids: &[Uuid],
        after: Option<(DateTime<Utc>, Uuid)>,
        updated_since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<PlaybackPageRow>, PlaybackError> {
        if user_ids.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let mut query = playback_progress::Entity::find()
            .filter(playback_progress::Column::UserId.is_in(user_ids.iter().copied().map(DbUuid)))
            .order_by_asc(playback_progress::Column::UpdatedAt)
            .order_by_asc(playback_progress::Column::Id);
        if let Some(since) = updated_since {
            query = query.filter(playback_progress::Column::UpdatedAt.gte(UtcSeconds::new(since)));
        }
        if let Some((ts, id)) = after {
            let ts = UtcSeconds::new(ts);
            query = query.filter(
                Condition::any()
                    .add(playback_progress::Column::UpdatedAt.gt(ts))
                    .add(
                        Condition::all()
                            .add(playback_progress::Column::UpdatedAt.eq(ts))
                            .add(playback_progress::Column::Id.gt(DbUuid(id))),
                    ),
            );
        }
        let rows = query.limit(limit_u64(limit)).all(self.db.conn()).await?;
        self.enrich(rows, false).await
    }

    /// `Playback.list_user_history/2`: one user's progress rows newest first
    /// by `(last_watched_at, id)`, never-watched rows excluded. `since`
    /// bounds `last_watched_at` at or after it. Rows carry the same enriched
    /// shape; an episode row's `media_item_id` is its show's id
    /// (`PageReads.watch_history/4`).
    pub async fn list_user_history(
        &self,
        user_id: Uuid,
        since: Option<DateTime<Utc>>,
        limit: usize,
    ) -> Result<Vec<PlaybackPageRow>, PlaybackError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut query = playback_progress::Entity::find()
            .filter(playback_progress::Column::UserId.eq(DbUuid(user_id)))
            .filter(playback_progress::Column::LastWatchedAt.is_not_null())
            .order_by_desc(playback_progress::Column::LastWatchedAt)
            .order_by_desc(playback_progress::Column::Id);
        if let Some(since) = since {
            query =
                query.filter(playback_progress::Column::LastWatchedAt.gte(UtcSeconds::new(since)));
        }
        let rows = query.limit(limit_u64(limit)).all(self.db.conn()).await?;
        self.enrich(rows, true).await
    }

    /// Loads the episodes, shows and movies a page of progress rows refers
    /// to, then projects each row. `episode_show_as_media_item` replaces an
    /// episode row's `media_item_id` with its show's id (`watch_history`).
    async fn enrich(
        &self,
        rows: Vec<Model>,
        episode_show_as_media_item: bool,
    ) -> Result<Vec<PlaybackPageRow>, PlaybackError> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let episode_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.episode_id)
            .map(|id| id.0)
            .collect();
        let episodes = self.library.episodes_by_id(&episode_ids).await?;

        let mut item_ids: Vec<Uuid> = Vec::new();
        for row in &rows {
            if let Some(episode_id) = row.episode_id {
                if let Some(episode) = episodes.get(&episode_id.0) {
                    item_ids.push(episode.media_item_id.0);
                }
            } else if let Some(media_item_id) = row.media_item_id {
                item_ids.push(media_item_id.0);
            }
        }
        let items: HashMap<Uuid, _> = self
            .library
            .visible_items(&all_items_principal(), &item_ids)
            .await?
            .into_iter()
            .map(|item| (item.id.0, item))
            .collect();

        Ok(rows
            .into_iter()
            .map(|row| {
                let episode = row
                    .episode_id
                    .and_then(|episode_id| episodes.get(&episode_id.0));
                let item = if row.episode_id.is_some() {
                    episode.and_then(|episode| items.get(&episode.media_item_id.0))
                } else {
                    row.media_item_id.and_then(|id| items.get(&id.0))
                };
                let media_item_id = match (episode, episode_show_as_media_item) {
                    (Some(episode), true) => Some(episode.media_item_id.0),
                    _ => row.media_item_id.map(|id| id.0),
                };
                PlaybackPageRow {
                    id: row.id.0,
                    user_id: row.user_id.0,
                    item_type: if row.episode_id.is_some() {
                        "episode".to_owned()
                    } else {
                        "movie".to_owned()
                    },
                    media_item_id,
                    episode_id: row.episode_id.map(|id| id.0),
                    tmdb_id: item.and_then(|item| item.tmdb_id),
                    tvdb_id: item.and_then(|item| item.tvdb_id),
                    imdb_id: item.and_then(|item| item.imdb_id.clone()),
                    season_number: episode.map(|episode| episode.season_number),
                    episode_number: episode.map(|episode| episode.episode_number),
                    watched: row.watched == Some(true),
                    position_seconds: Some(row.position_seconds),
                    duration_seconds: Some(row.duration_seconds),
                    last_watched_at: row.last_watched_at.map(UtcSeconds::get),
                    updated_at: row.updated_at.get(),
                    last_write_origin: row.last_write_origin,
                }
            })
            .collect())
    }
}
