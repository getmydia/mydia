//! Real [`ImportListAddHook`] implementation for TMDB-backed items.
//!
//! Fetches full TMDB metadata through `mydia_metadata::Metadata`, creates the
//! `media_items` row (and TV episodes from the show's seasons), and adds the
//! new item to a manual target collection when the list names one.
//!
//! `SIMPLIFIED(table:import_lists)`: `mydia-library` does not yet expose the
//! `Mydia.Media.Add.from_provider` add path, so this hook writes
//! `media_items` and `episodes` through `mydia_library::entities` directly. It
//! also fetches only TMDB metadata (not the richer TVDB metadata Elixir
//! resolves by default for TV libraries), does not pick a franchise library
//! when `library_path_id` is unset, and writes `collection_items` through
//! `mydia_collections::entities` because the collections service has no
//! internal add-by-id entry point. Move this hook into the Library add API and
//! the Collections service once those public write APIs exist.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use mydia_collections::entities::{collection_items, collections};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::types::{DbDate, DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_library::entities::{episodes, media_items};
use mydia_metadata::content_rating::min_age;
use mydia_metadata::{FetchOptions, MediaKind, MediaMetadata, Metadata, Ref, SeasonOptions};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set, SqlErr,
};
use uuid::Uuid;

use crate::service::{ImportListAddContext, ImportListAddHook, ImportListAddOutcome};

/// TMDB-backed implementation of [`ImportListAddHook`].
pub struct TmdbImportListAddHook {
    db: Db,
    clock: Arc<dyn Clock>,
    metadata: Metadata,
}

impl std::fmt::Debug for TmdbImportListAddHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TmdbImportListAddHook")
            .finish_non_exhaustive()
    }
}

impl TmdbImportListAddHook {
    /// Builds the hook with a metadata service sharing the given database,
    /// clock and config.
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: ConfigHandle) -> Self {
        let metadata = Metadata::new(db.clone(), clock.clone(), config);
        Self {
            db,
            clock,
            metadata,
        }
    }

    async fn find_existing(&self, kind: MediaKind, tmdb_id: i32) -> Result<Option<Uuid>, DbError> {
        let row = media_items::Entity::find()
            .filter(media_items::Column::Type.eq(kind.as_str()))
            .filter(media_items::Column::TmdbId.eq(tmdb_id))
            .one(self.db.conn())
            .await?;
        Ok(row.map(|r| r.id.0))
    }

    async fn add_to_target_collection(
        &self,
        collection_id: Uuid,
        media_item_id: Uuid,
    ) -> Result<(), DbError> {
        let Some(collection) = collections::Entity::find_by_id(DbUuid(collection_id))
            .one(self.db.conn())
            .await?
        else {
            return Ok(());
        };
        if collection.r#type != "manual" {
            return Ok(());
        }
        let existing = collection_items::Entity::find()
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection_id)))
            .filter(collection_items::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .one(self.db.conn())
            .await?;
        if existing.is_some() {
            return Ok(());
        }
        let last: Option<i32> = collection_items::Entity::find()
            .select_only()
            .column(collection_items::Column::Position)
            .filter(collection_items::Column::CollectionId.eq(DbUuid(collection_id)))
            .order_by_desc(collection_items::Column::Position)
            .limit(1)
            .into_tuple()
            .one(self.db.conn())
            .await?;
        let position = last.unwrap_or(-1).saturating_add(1);
        collection_items::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            collection_id: Set(DbUuid(collection_id)),
            media_item_id: Set(DbUuid(media_item_id)),
            position: Set(position),
            inserted_at: Set(UtcSeconds::new(self.clock.now())),
        }
        .insert(self.db.conn())
        .await?;
        Ok(())
    }
}

#[async_trait]
impl ImportListAddHook for TmdbImportListAddHook {
    #[allow(
        clippy::too_many_lines,
        reason = "one transactional add flow: metadata, episodes, media item and collection"
    )]
    async fn add_from_tmdb(
        &self,
        ctx: &ImportListAddContext,
    ) -> Result<ImportListAddOutcome, String> {
        let kind = match ctx.media_type {
            crate::domain::ImportListMediaType::Movie => MediaKind::Movie,
            crate::domain::ImportListMediaType::TvShow => MediaKind::TvShow,
        };
        let reference = Ref::tmdb(i64::from(ctx.tmdb_id));
        let metadata = self
            .metadata
            .fetch(
                reference,
                &FetchOptions {
                    media_type: Some(kind),
                    ..FetchOptions::default()
                },
            )
            .await
            .map_err(|err| {
                tracing::warn!(
                    tmdb_id = ctx.tmdb_id,
                    %err,
                    "Import list add failed to fetch TMDB metadata"
                );
                "Failed to fetch metadata".to_owned()
            })?;

        let (episodes_to_insert, season_fetch_failed) = if kind == MediaKind::TvShow {
            let mut to_insert = Vec::new();
            let mut seen = HashSet::new();
            let mut failed = false;
            for season in metadata.seasons.clone().unwrap_or_default() {
                let Some(season_number) = season.season_number.and_then(|n| i32::try_from(n).ok())
                else {
                    continue;
                };
                match self
                    .metadata
                    .fetch_season(
                        reference,
                        i64::from(season_number),
                        &SeasonOptions {
                            original_language: metadata.original_language.clone(),
                            ..SeasonOptions::default()
                        },
                    )
                    .await
                {
                    Ok(data) => {
                        for episode in data.episodes {
                            let Some(ep_season) =
                                episode.season_number.and_then(|n| i32::try_from(n).ok())
                            else {
                                continue;
                            };
                            let Some(episode_number) =
                                episode.episode_number.and_then(|n| i32::try_from(n).ok())
                            else {
                                continue;
                            };
                            if seen.insert((ep_season, episode_number)) {
                                to_insert.push((ep_season, episode_number, episode));
                            }
                        }
                    }
                    Err(err) => {
                        failed = true;
                        tracing::warn!(
                            tmdb_id = ctx.tmdb_id,
                            season_number,
                            %err,
                            "Import list add failed to fetch a season"
                        );
                    }
                }
            }
            (to_insert, failed)
        } else {
            (Vec::new(), false)
        };

        let now = UtcSeconds::new(self.clock.now());
        let media_item_id = Uuid::new_v4();
        let title = metadata.title.clone().unwrap_or_else(|| ctx.title.clone());
        let original_title = metadata.original_title.clone();
        let year = metadata
            .year
            .or_else(|| year_from_date(metadata.release_date.as_deref()))
            .or_else(|| year_from_date(metadata.first_air_date.as_deref()))
            .or(ctx.year);
        let imdb_id = metadata.imdb_id.clone().or_else(|| {
            metadata
                .external_ids
                .as_ref()
                .and_then(|ids| ids.imdb.clone())
        });
        let metadata_json = serde_json::to_string(&metadata).ok();
        let category = classify_category(kind, &metadata);
        let content_rating_age = min_age(metadata.content_rating.as_deref());
        let monitored = ctx.monitored;
        let metadata_source = match kind {
            MediaKind::Movie => None,
            MediaKind::TvShow => Some("tmdb".to_owned()),
        };
        let monitor_new_seasons = match kind {
            MediaKind::Movie => None,
            MediaKind::TvShow => Some("all".to_owned()),
        };
        let seasons_refreshed_at = if kind == MediaKind::TvShow && !season_fetch_failed {
            Some(now)
        } else {
            None
        };
        let quality_profile_id = ctx.quality_profile_id.map(DbUuid);
        let library_path_id = ctx.library_path_id.map(DbUuid);
        let tmdb_id = ctx.tmdb_id;
        let kind_str = kind.as_str().to_owned();

        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    media_items::ActiveModel {
                        id: Set(DbUuid(media_item_id)),
                        r#type: Set(kind_str),
                        title: Set(title),
                        original_title: Set(original_title),
                        year: Set(year),
                        tmdb_id: Set(Some(tmdb_id)),
                        imdb_id: Set(imdb_id),
                        metadata: Set(metadata_json),
                        monitored: Set(Some(monitored)),
                        inserted_at: Set(now),
                        updated_at: Set(now),
                        quality_profile_id: Set(quality_profile_id),
                        category: Set(Some(category)),
                        category_override: Set(false),
                        seasons_refreshed_at: Set(seasons_refreshed_at),
                        tvdb_id: Set(None),
                        metadata_source: Set(metadata_source),
                        last_upgrade_check_at: Set(None),
                        library_path_id: Set(library_path_id),
                        monitor_new_seasons: Set(monitor_new_seasons),
                        season_order: Set(None),
                        content_rating_age: Set(content_rating_age),
                        last_language_check_at: Set(None),
                        download_audio_language: Set(None),
                        metadata_source_pinned: Set(false),
                        poster_override: Set(None),
                        minimum_availability: Set(None),
                    }
                    .insert(txn)
                    .await?;

                    for (season_number, episode_number, episode) in episodes_to_insert {
                        episodes::ActiveModel {
                            id: Set(DbUuid(Uuid::new_v4())),
                            media_item_id: Set(DbUuid(media_item_id)),
                            season_number: Set(season_number),
                            episode_number: Set(episode_number),
                            title: Set(episode.name.clone()),
                            air_date: Set(parse_db_date(episode.air_date.as_deref())),
                            metadata: Set(serde_json::to_string(&episode).ok()),
                            monitored: Set(Some(monitored && season_number > 0)),
                            inserted_at: Set(now),
                            updated_at: Set(now),
                            last_upgrade_check_at: Set(None),
                            absolute_number: Set(episode
                                .absolute_number
                                .and_then(|n| i32::try_from(n).ok())),
                            provider_episode_id: Set(episode.provider_episode_id.clone()),
                            last_language_check_at: Set(None),
                        }
                        .insert(txn)
                        .await?;
                    }
                    Ok(())
                })
            })
            .await;

        match result {
            Ok(()) => {
                if let Some(collection_id) = ctx.target_collection_id
                    && let Err(err) = self
                        .add_to_target_collection(collection_id, media_item_id)
                        .await
                {
                    tracing::warn!(
                        %collection_id,
                        %err,
                        "Import list add could not add the new item to its target collection"
                    );
                }
                Ok(ImportListAddOutcome {
                    media_item_id,
                    created: true,
                })
            }
            Err(err) if is_unique_violation(&err) => {
                if let Some(existing) = self
                    .find_existing(kind, ctx.tmdb_id)
                    .await
                    .map_err(|err| format!("Failed to create media item: {err}"))?
                {
                    Ok(ImportListAddOutcome {
                        media_item_id: existing,
                        created: false,
                    })
                } else {
                    Err(format!("Failed to create media item: {err}"))
                }
            }
            Err(err) => Err(format!("Failed to create media item: {err}")),
        }
    }
}

fn is_unique_violation(err: &DbError) -> bool {
    matches!(
        err,
        DbError::Query(query_err)
            if matches!(
                query_err.sql_err(),
                Some(SqlErr::UniqueConstraintViolation(_))
            )
    )
}

fn year_from_date(raw: Option<&str>) -> Option<i32> {
    raw.and_then(|s| s.get(..4)).and_then(|y| y.parse().ok())
}

fn parse_db_date(raw: Option<&str>) -> Option<DbDate> {
    raw.and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .map(DbDate)
}

fn classify_category(kind: MediaKind, metadata: &MediaMetadata) -> String {
    let animated = metadata
        .genres
        .iter()
        .any(|genre| matches!(genre.as_str(), "Animation" | "Anime"));
    let japanese = metadata
        .origin_country
        .iter()
        .any(|country| matches!(country.to_uppercase().as_str(), "JP" | "JPN"))
        || metadata
            .original_language
            .as_deref()
            .is_some_and(|lang| matches!(lang.to_lowercase().as_str(), "ja" | "jpn"))
        || metadata.genres.iter().any(|genre| genre == "Anime");
    let category = match (kind, animated, japanese) {
        (MediaKind::Movie, true, true) => "anime_movie",
        (MediaKind::Movie, true, false) => "cartoon_movie",
        (MediaKind::Movie, false, _) => "movie",
        (MediaKind::TvShow, true, true) => "anime_series",
        (MediaKind::TvShow, true, false) => "cartoon_series",
        (MediaKind::TvShow, false, _) => "tv_show",
    };
    category.to_owned()
}
