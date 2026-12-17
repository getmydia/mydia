//! Real [`ImportListAddHook`] implementation for TMDB-backed items.
//!
//! Fetches full TMDB metadata through `mydia_metadata::Metadata`, adds the
//! item and its TMDB episodes through [`mydia_library::Library::add_media`],
//! stores the fetched content rating, stamps `seasons_refreshed_at` when every
//! season loaded, and appends a created item to a manual target collection.
//!
//! `SIMPLIFIED(table:import_lists)`: the hook still fetches only TMDB metadata
//! (not the richer TVDB enrichment Elixir resolves by default for TV
//! libraries) and does not pick a franchise library when `library_path_id` is
//! unset (its `Library` has no `LibraryPathDirectory` hook). The target
//! collection is appended through `mydia_collections::entities` because the
//! collections service has no internal add-by-id entry point; move that part
//! to the Collections service once that public write API exists.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use mydia_collections::entities::{collection_items, collections};
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add::{AddMediaInput, AddMediaOutcome};
use mydia_library::hooks::ProviderEpisode;
use mydia_metadata::content_rating::min_age;
use mydia_metadata::{FetchOptions, MediaKind, Metadata, Ref, SeasonOptions};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    QuerySelect as _, Set,
};
use uuid::Uuid;

use crate::service::{ImportListAddContext, ImportListAddHook, ImportListAddOutcome};

/// TMDB-backed implementation of [`ImportListAddHook`].
pub struct TmdbImportListAddHook {
    db: Db,
    clock: Arc<dyn Clock>,
    metadata: Metadata,
    library: Library,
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
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: ConfigHandle, events: EventBus) -> Self {
        let metadata = Metadata::new(db.clone(), clock.clone(), config);
        let library = Library::new(db.clone(), clock.clone(), events);
        Self {
            db,
            clock,
            metadata,
            library,
        }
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
            let mut to_insert: Vec<ProviderEpisode> = Vec::new();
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
                            if !seen.insert((ep_season, episode_number)) {
                                continue;
                            }
                            let air_date = episode
                                .air_date
                                .as_deref()
                                .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
                            to_insert.push(ProviderEpisode {
                                season_number: ep_season,
                                episode_number,
                                title: episode.name.clone(),
                                air_date,
                                absolute_number: episode
                                    .absolute_number
                                    .and_then(|n| i32::try_from(n).ok()),
                                provider_episode_id: episode.provider_episode_id.clone(),
                                metadata_json: serde_json::to_string(&episode).ok(),
                            });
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
        let monitored = ctx.monitored;
        let metadata_source = match kind {
            MediaKind::Movie => None,
            MediaKind::TvShow => Some("tmdb".to_owned()),
        };
        let monitor_new_seasons = match kind {
            MediaKind::Movie => None,
            MediaKind::TvShow => Some("all".to_owned()),
        };
        let input = AddMediaInput {
            media_type: kind.as_str().to_owned(),
            title,
            original_title,
            year,
            tmdb_id: Some(ctx.tmdb_id),
            tvdb_id: None,
            imdb_id,
            metadata_json,
            metadata_source,
            monitored,
            quality_profile_id: ctx.quality_profile_id,
            library_path_id: ctx.library_path_id,
            monitor_new_seasons,
            episodes: episodes_to_insert,
            actor_type: "system".to_owned(),
            actor_id: "import_list_auto_add".to_owned(),
        };
        let outcome = self
            .library
            .add_media_trusting_library_path(input)
            .await
            .map_err(|err| format!("Failed to create media item: {err}"))?;
        let (media_item_id, created) = match outcome {
            AddMediaOutcome::Created(id) => (id, true),
            AddMediaOutcome::AlreadyInLibrary(id) => (id, false),
        };
        if let Some(rating) = metadata
            .content_rating
            .as_deref()
            .filter(|r| !r.trim().is_empty())
            && let Err(err) = self
                .library
                .set_content_rating(media_item_id, rating, min_age(Some(rating)))
                .await
        {
            tracing::warn!(
                %media_item_id,
                %err,
                "Import list add could not store the content rating"
            );
        }
        if kind == MediaKind::TvShow
            && !season_fetch_failed
            && created
            && let Err(err) = self.library.mark_seasons_refreshed(media_item_id).await
        {
            tracing::warn!(
                %media_item_id,
                %err,
                "Import list add could not stamp seasons_refreshed_at"
            );
        }
        if created
            && let Some(collection_id) = ctx.target_collection_id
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
            created,
        })
    }
}

fn year_from_date(raw: Option<&str>) -> Option<i32> {
    raw.and_then(|s| s.get(..4)).and_then(|y| y.parse().ok())
}
