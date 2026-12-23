//! Real [`ImportListAddHook`] implementation for TMDB-backed items.
//!
//! Resolves TMDB metadata through the shared add resolution
//! (`mydia_metadata::add::resolve_attrs`, Elixir's `Media.Add.resolve_attrs/4`),
//! adds the item and its episodes through
//! [`mydia_library::Library::add_media_trusting_library_path`], stores the
//! fetched content rating, stamps `seasons_refreshed_at` when every season
//! loaded, and appends a created item to a manual target collection through
//! the collections service.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::NaiveDate;
use mydia_collections::Collections;
use mydia_config::ConfigHandle;
use mydia_core::clock::Clock;
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::add::{AddMediaInput, AddMediaOutcome};
use mydia_library::hooks::ProviderEpisode;
use mydia_metadata::add::{ResolveOptions, resolve_attrs};
use mydia_metadata::content_rating::min_age;
use mydia_metadata::lookup::MetadataLookupImpl;
use mydia_metadata::{MediaKind, Metadata, Ref, SeasonOptions};

use crate::service::{ImportListAddContext, ImportListAddHook, ImportListAddOutcome};

/// TMDB-backed implementation of [`ImportListAddHook`].
pub struct TmdbImportListAddHook {
    metadata: Metadata,
    library: Library,
    collections: Collections,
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
    pub fn new(
        db: mydia_db::Db,
        clock: Arc<dyn Clock>,
        config: ConfigHandle,
        events: EventBus,
    ) -> Self {
        let paths = mydia_settings::library_path_directory(
            db.clone(),
            config.clone(),
            events.clone(),
            clock.clone(),
        );
        let library = Library::from_parts(db.clone(), clock.clone(), events, &config)
            .with_library_paths(paths);
        let collections = Collections::new(db.clone(), clock.clone(), library.clone());
        let metadata = Metadata::new(db, clock, config);
        Self {
            metadata,
            library,
            collections,
        }
    }
}

#[async_trait]
impl ImportListAddHook for TmdbImportListAddHook {
    #[expect(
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
        let lookup = MetadataLookupImpl::new(self.metadata.clone(), self.library.clone());
        let resolved = resolve_attrs(
            &lookup,
            &self.library,
            Some(reference),
            kind,
            &ResolveOptions {
                library_path_id: ctx.library_path_id,
                fetch_episodes: false,
                lookup_franchise: true,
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

        let media_metadata = resolved.media_metadata();
        let (episodes_to_insert, season_fetch_failed) = if kind == MediaKind::TvShow {
            let mut to_insert: Vec<ProviderEpisode> = Vec::new();
            let mut seen = HashSet::new();
            let mut failed = false;
            let seasons = media_metadata
                .as_ref()
                .and_then(|meta| meta.seasons.clone())
                .unwrap_or_default();
            let original_language = media_metadata
                .as_ref()
                .and_then(|meta| meta.original_language.clone());
            let primary = resolved.reference().unwrap_or(reference);
            for season in seasons {
                let Some(season_number) = season.season_number.and_then(|n| i32::try_from(n).ok())
                else {
                    continue;
                };
                match self
                    .metadata
                    .fetch_season(
                        primary,
                        i64::from(season_number),
                        &SeasonOptions {
                            tvdb_season_id: season.tvdb_season_id,
                            original_language: original_language.clone(),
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

        let title = if resolved.metadata.title.trim().is_empty() {
            ctx.title.clone()
        } else {
            resolved.metadata.title.clone()
        };
        let original_title = resolved.metadata.original_title.clone();
        let year = resolved.metadata.year.or(ctx.year);
        let imdb_id = resolved
            .metadata
            .imdb_id
            .clone()
            .filter(|id| !id.is_empty());
        let metadata_json = resolved.metadata_json().map(str::to_owned);
        let content_rating = resolved.content_rating();
        let monitored = ctx.monitored;
        let metadata_source = resolved.metadata_source.clone();
        let monitor_new_seasons = match kind {
            MediaKind::Movie => None,
            MediaKind::TvShow => Some("all".to_owned()),
        };
        let input = AddMediaInput {
            media_type: kind.as_str().to_owned(),
            title,
            original_title,
            year,
            tmdb_id: resolved.tmdb_id,
            tvdb_id: resolved.tvdb_id,
            imdb_id,
            metadata_json,
            metadata_source,
            monitored,
            quality_profile_id: ctx.quality_profile_id,
            library_path_id: resolved.library_path_id.or(ctx.library_path_id),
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
        if let Some(rating) = content_rating.as_deref().filter(|r| !r.trim().is_empty())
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
                .collections
                .append_item(collection_id, media_item_id)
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
