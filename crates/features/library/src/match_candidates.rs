//! Library items the downloads matcher reads: the movies and TV shows a
//! release name can match (`Mydia.Downloads.TorrentMatcher`), each with the
//! episodes its `TargetContext` binding and episode lookup need.

use std::collections::HashMap;

use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::{episodes, media_items};
use crate::{Library, LibraryError};

const CHUNK: usize = 500;

/// One movie or TV show a release name can match (`MediaItem` with its
/// `:episodes` association loaded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchCandidate {
    pub id: Uuid,
    /// `movie` or `tv_show`.
    pub kind: String,
    pub title: String,
    /// `media_items.original_title`.
    pub original_title: Option<String>,
    /// Strings from `metadata.alternative_titles`, in stored order.
    pub alternative_titles: Vec<String>,
    pub year: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    /// Ordered by season, number and id. Empty for a movie.
    pub episodes: Vec<MatchEpisode>,
}

/// One episode a candidate carries (`id`, season and episode number).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchEpisode {
    pub id: Uuid,
    pub media_item_id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
}

impl Library {
    /// `Media.list_media_items(Scope.system(), type: kind, [monitored: true])`
    /// with each show's episodes: the candidates
    /// `Mydia.Downloads.TorrentMatcher` scores.
    pub async fn match_candidates(
        &self,
        kind: &str,
        monitored_only: bool,
    ) -> Result<Vec<MatchCandidate>, LibraryError> {
        let mut query = media_items::Entity::find().filter(media_items::Column::Type.eq(kind));
        if monitored_only {
            query = query.filter(media_items::Column::Monitored.eq(true));
        }
        let rows = query
            .order_by_asc(media_items::Column::InsertedAt)
            .order_by_asc(media_items::Column::Id)
            .all(self.db.conn())
            .await?;
        let show_ids: Vec<Uuid> = rows
            .iter()
            .filter(|item| item.r#type == "tv_show")
            .map(|item| item.id.0)
            .collect();
        let mut episodes_by_show = self.match_episodes_by_show(&show_ids).await?;
        Ok(rows
            .into_iter()
            .map(|item| MatchCandidate {
                episodes: episodes_by_show.remove(&item.id.0).unwrap_or_default(),
                id: item.id.0,
                kind: item.r#type,
                title: item.title,
                original_title: item.original_title,
                alternative_titles: metadata_alternative_titles(item.metadata.as_deref()),
                year: item.year,
                tmdb_id: item.tmdb_id,
                tvdb_id: item.tvdb_id,
                imdb_id: item.imdb_id,
            })
            .collect())
    }

    /// The episodes of each show of `shows`, ordered by season, number and id.
    async fn match_episodes_by_show(
        &self,
        shows: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<MatchEpisode>>, LibraryError> {
        let mut by_show: HashMap<Uuid, Vec<MatchEpisode>> = HashMap::new();
        for chunk in shows.chunks(CHUNK) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            for episode in episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.is_in(keys))
                .order_by_asc(episodes::Column::SeasonNumber)
                .order_by_asc(episodes::Column::EpisodeNumber)
                .order_by_asc(episodes::Column::Id)
                .all(self.db.conn())
                .await?
            {
                by_show
                    .entry(episode.media_item_id.0)
                    .or_default()
                    .push(MatchEpisode {
                        id: episode.id.0,
                        media_item_id: episode.media_item_id.0,
                        season_number: episode.season_number,
                        episode_number: episode.episode_number,
                    });
            }
        }
        Ok(by_show)
    }
}

/// `metadata.alternative_titles`: the stored strings, non-string entries
/// dropped (`MediaMetadata.alternative_titles`).
fn metadata_alternative_titles(metadata: Option<&str>) -> Vec<String> {
    let Some(metadata) = metadata else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(metadata) else {
        return Vec::new();
    };
    value
        .get("alternative_titles")
        .and_then(Value::as_array)
        .map(|titles| {
            titles
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
