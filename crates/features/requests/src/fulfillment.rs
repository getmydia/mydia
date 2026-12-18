//! Library request fulfillment: `MediaRequests.approve_request/4` +
//! `Media.create_media_item/3`.
//!
//! Resolves the requested title's provider metadata through the `metadata`
//! slice's [`MetadataLookup`] hook and adds or links it with
//! [`Library::add_media`], carrying the approval's quality profile, library
//! path, monitored flag and audit actor. A failure (metadata unavailable or
//! the add refused) leaves the request untouched for the admin to retry.

use std::sync::Arc;

use async_trait::async_trait;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_events::EventBus;
use mydia_indexers::jobs::{MOVIE_SEARCH, TV_SHOW_SEARCH};
use mydia_library::Library;
use mydia_library::add::{AddMediaError, AddMediaInput, AddMediaOutcome};
use mydia_library::hooks::{
    LibraryPathDirectory, MetadataLookup, ProviderEpisode, ProviderMetadata,
};
use mydia_metadata::content_rating::min_age;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::service::{
    FulfillmentContext, FulfillmentOutcome, RequestFulfillmentHook, RequestMediaType,
};

/// `Settings.derive_tv_metadata_source/0`: series/mixed libraries'
/// `tv_metadata_source` values, unique; none means `tvdb`, one value wins,
/// conflicting values mean `None`.
pub(crate) async fn derive_tv_metadata_source(
    paths: Option<&dyn LibraryPathDirectory>,
) -> Option<String> {
    let Some(paths) = paths else {
        return Some("tvdb".to_owned());
    };
    let Ok(list) = paths.list().await else {
        return Some("tvdb".to_owned());
    };
    let mut sources: Vec<String> = list
        .into_iter()
        .filter(|p| matches!(p.r#type.as_str(), "series" | "mixed"))
        .filter_map(|p| p.tv_metadata_source)
        .collect();
    sources.sort();
    sources.dedup();
    match sources.len() {
        0 => Some("tvdb".to_owned()),
        1 => sources.into_iter().next(),
        _ => None,
    }
}

/// `Add.build_media_item_attrs/3`'s season-monitoring mapping: `first` and
/// `none` mean new seasons arrive unmonitored.
fn monitor_new_seasons(season_monitoring: &str) -> &'static str {
    match season_monitoring {
        "first" | "none" => "none",
        _ => "all",
    }
}

fn metadata_error(error: impl std::fmt::Display) -> String {
    format!("metadata: {error}")
}

fn add_error(error: &AddMediaError) -> String {
    match error {
        AddMediaError::Validation(errors) => {
            let joined = errors
                .iter()
                .map(|e| format!("{}: {}", e.field, e.message))
                .collect::<Vec<_>>()
                .join("; ");
            format!("media item is invalid: {joined}")
        }
        AddMediaError::Library(err) => err.to_string(),
    }
}

fn content_rating(metadata_json: Option<&str>) -> Option<String> {
    let value: Value = metadata_json.and_then(|raw| serde_json::from_str(raw).ok())?;
    value
        .get("content_rating")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

#[derive(Debug, Clone)]
struct ResolvedMetadata {
    provider_type: String,
    provider_id: i64,
    media_type: RequestMediaType,
    title: String,
    original_title: Option<String>,
    year: Option<i32>,
    imdb_id: Option<String>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    metadata_json: Option<String>,
    metadata_source: Option<String>,
    episodes: Vec<ProviderEpisode>,
    inline_episodes: bool,
}

impl ResolvedMetadata {
    #[allow(
        clippy::similar_names,
        clippy::too_many_arguments,
        reason = "one field per resolved metadata slot; TMDB and TVDB ids"
    )]
    fn from_meta(
        meta: ProviderMetadata,
        media_type: RequestMediaType,
        title_fallback: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        metadata_source: Option<String>,
        episodes: Vec<ProviderEpisode>,
        inline_episodes: bool,
    ) -> Self {
        let title = if meta.title.trim().is_empty() {
            title_fallback.to_owned()
        } else {
            meta.title.clone()
        };
        Self {
            provider_type: meta.provider_type,
            provider_id: meta.provider_id,
            media_type,
            title,
            original_title: meta.original_title,
            year: meta.year,
            imdb_id: meta.imdb_id,
            tmdb_id,
            tvdb_id,
            metadata_json: meta.metadata_json,
            metadata_source,
            episodes,
            inline_episodes,
        }
    }

    fn into_input(self, ctx: &FulfillmentContext) -> AddMediaInput {
        let monitor_new_seasons = match self.media_type {
            RequestMediaType::Movie => None,
            RequestMediaType::TvShow => {
                Some(monitor_new_seasons(&ctx.season_monitoring).to_owned())
            }
        };
        AddMediaInput {
            media_type: self.media_type.as_str().to_owned(),
            title: self.title,
            original_title: self.original_title,
            year: self.year,
            tmdb_id: self.tmdb_id,
            tvdb_id: self.tvdb_id,
            imdb_id: self.imdb_id,
            metadata_json: self.metadata_json,
            metadata_source: self.metadata_source,
            monitored: ctx.monitored,
            quality_profile_id: ctx.quality_profile_id,
            library_path_id: ctx.library_path_id,
            monitor_new_seasons,
            episodes: self.episodes,
            actor_type: "user".to_owned(),
            actor_id: ctx.approved_by_id.to_string(),
        }
    }
}

async fn fetch_metadata(
    metadata: &dyn MetadataLookup,
    provider_type: &str,
    provider_id: i64,
    media_type: RequestMediaType,
    fetch_episodes: bool,
) -> Result<ProviderMetadata, String> {
    metadata
        .fetch_by_ref(
            provider_type,
            provider_id,
            media_type.as_str(),
            fetch_episodes,
            None,
        )
        .await
        .map_err(metadata_error)
}

async fn tmdb_show_with_episodes(
    metadata: &dyn MetadataLookup,
    tmdb_id: i32,
    inline_episodes: bool,
    episodes_already_fetched: bool,
    cached: ProviderMetadata,
) -> ProviderMetadata {
    if inline_episodes && !episodes_already_fetched {
        match fetch_metadata(
            metadata,
            "tmdb",
            i64::from(tmdb_id),
            RequestMediaType::TvShow,
            true,
        )
        .await
        {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(
                    tmdb_id,
                    %error,
                    "Could not fetch inline TV episodes for approved request; keeping TMDB details"
                );
                cached
            }
        }
    } else {
        cached
    }
}

// SIMPLIFIED(table:media_requests): approval resolves metadata through the
// metadata slice's `MetadataLookup` hook (its cached `fetch_by_ref`) instead of
// `Add.resolve_attrs/4`'s uncached fetch; a TMDB TV show without a
// cross-referenced TVDB id keeps TMDB metadata (no TVDB title-search
// fallback), and a movie with no library path gets no franchise-library pick.
#[allow(
    clippy::similar_names,
    clippy::too_many_lines,
    reason = "TMDB and TVDB ids; provider resolution mirrors Add.resolve_attrs/4"
)]
async fn resolve_metadata(
    metadata: &dyn MetadataLookup,
    ctx: &FulfillmentContext,
) -> Result<ResolvedMetadata, String> {
    let request = &ctx.request;
    let tmdb_id = request.tmdb_id;
    let tvdb_id = request.tvdb_id;
    if tmdb_id.is_none() && tvdb_id.is_none() {
        return Err(metadata_error("no_provider_id"));
    }

    match request.media_type {
        RequestMediaType::Movie => {
            let Some(tmdb_id) = tmdb_id else {
                return Err(metadata_error("tvdb_ref_for_movie"));
            };
            let meta = fetch_metadata(
                metadata,
                "tmdb",
                i64::from(tmdb_id),
                RequestMediaType::Movie,
                false,
            )
            .await?;
            Ok(ResolvedMetadata::from_meta(
                meta,
                RequestMediaType::Movie,
                &request.title,
                Some(tmdb_id),
                None,
                None,
                Vec::new(),
                false,
            ))
        }
        RequestMediaType::TvShow => {
            let inline_episodes = ctx.jobs.is_none();
            if tmdb_id.is_none() {
                let Some(tvdb_id) = tvdb_id else {
                    return Err(metadata_error("no_provider_id"));
                };
                let meta = fetch_metadata(
                    metadata,
                    "tvdb",
                    i64::from(tvdb_id),
                    RequestMediaType::TvShow,
                    inline_episodes,
                )
                .await?;
                let episodes = if inline_episodes {
                    meta.episodes.clone()
                } else {
                    Vec::new()
                };
                return Ok(ResolvedMetadata::from_meta(
                    meta,
                    RequestMediaType::TvShow,
                    &request.title,
                    None,
                    Some(tvdb_id),
                    Some("tvdb".to_owned()),
                    episodes,
                    inline_episodes,
                ));
            }
            let tmdb_id = tmdb_id.unwrap_or_default();
            let derived = derive_tv_metadata_source(ctx.library_paths.as_deref()).await;
            let primary = derived.as_deref().unwrap_or("tvdb");
            let tmdb_is_primary = primary == "tmdb";
            let episodes_fetched = inline_episodes && tmdb_is_primary;
            let tmdb_meta = fetch_metadata(
                metadata,
                "tmdb",
                i64::from(tmdb_id),
                RequestMediaType::TvShow,
                episodes_fetched,
            )
            .await?;

            let fallback_source = derived.clone();
            let tmdb_content = |meta: ProviderMetadata| {
                let episodes = if inline_episodes {
                    meta.episodes.clone()
                } else {
                    Vec::new()
                };
                let meta_tvdb_id = meta.tvdb_id;
                ResolvedMetadata::from_meta(
                    meta,
                    RequestMediaType::TvShow,
                    &request.title,
                    Some(tmdb_id),
                    meta_tvdb_id,
                    fallback_source.clone(),
                    episodes,
                    inline_episodes,
                )
            };

            if tmdb_is_primary {
                return Ok(tmdb_content(tmdb_meta));
            }
            let Some(tvdb_id) = tmdb_meta.tvdb_id else {
                let meta = tmdb_show_with_episodes(
                    metadata,
                    tmdb_id,
                    inline_episodes,
                    episodes_fetched,
                    tmdb_meta,
                )
                .await;
                return Ok(tmdb_content(meta));
            };
            match fetch_metadata(
                metadata,
                "tvdb",
                i64::from(tvdb_id),
                RequestMediaType::TvShow,
                inline_episodes,
            )
            .await
            {
                Ok(meta) => {
                    let episodes = if inline_episodes {
                        meta.episodes.clone()
                    } else {
                        Vec::new()
                    };
                    Ok(ResolvedMetadata::from_meta(
                        meta,
                        RequestMediaType::TvShow,
                        &request.title,
                        Some(tmdb_id),
                        Some(tvdb_id),
                        derived,
                        episodes,
                        inline_episodes,
                    ))
                }
                Err(error) => {
                    tracing::warn!(
                        tvdb_id,
                        %error,
                        "Could not fetch TVDB metadata for approved request; using TMDB details"
                    );
                    let meta = tmdb_show_with_episodes(
                        metadata,
                        tmdb_id,
                        inline_episodes,
                        episodes_fetched,
                        tmdb_meta,
                    )
                    .await;
                    Ok(tmdb_content(meta))
                }
            }
        }
    }
}

/// The fulfillment hook the `requests` slice registers in `Services`.
pub struct LibraryRequestFulfillment {
    db: Db,
    clock: Arc<dyn Clock>,
    events: EventBus,
}

impl std::fmt::Debug for LibraryRequestFulfillment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryRequestFulfillment")
            .finish_non_exhaustive()
    }
}

impl LibraryRequestFulfillment {
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self { db, clock, events }
    }

    fn library(&self, paths: Option<Arc<dyn LibraryPathDirectory>>) -> Library {
        let library = Library::new(self.db.clone(), self.clock.clone(), self.events.clone());
        match paths {
            Some(paths) => library.with_library_paths(paths),
            None => library,
        }
    }

    /// `Search.maybe_queue_search/2` for a newly created item: `MovieSearch`
    /// in `specific` mode or `TVShowSearch` in `show` mode, both with
    /// `bypass_delay`. A failure leaves the approval standing (Elixir logs
    /// and returns `:ok`).
    async fn queue_search(&self, ctx: &FulfillmentContext, media_item_id: Uuid, is_show: bool) {
        let Some(jobs) = &ctx.jobs else {
            tracing::warn!(
                media_item_id = %media_item_id,
                "Approved request could not queue the search on add: no job queue"
            );
            return;
        };
        let id = media_item_id.to_string();
        let job = if is_show {
            TV_SHOW_SEARCH.new_job(json!({
                "mode": "show",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        } else {
            MOVIE_SEARCH.new_job(json!({
                "mode": "specific",
                "media_item_id": id,
                "bypass_delay": true,
            }))
        };
        if let Err(error) = jobs.insert(job).await {
            tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Approved request failed to queue the search on add"
            );
        }
    }

    async fn fetch_episodes_inline(
        &self,
        metadata: &dyn MetadataLookup,
        library: &Library,
        provider_type: &str,
        provider_id: i64,
        media_item_id: Uuid,
        season_monitoring: &str,
    ) {
        let fetched = match fetch_metadata(
            metadata,
            provider_type,
            provider_id,
            RequestMediaType::TvShow,
            true,
        )
        .await
        {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(
                    media_item_id = %media_item_id,
                    %error,
                    "Approved request could not fetch TV episodes inline"
                );
                return;
            }
        };
        if let Err(error) = library
            .upsert_episodes(media_item_id, &fetched.episodes)
            .await
        {
            tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Approved request could not persist TV episodes"
            );
            return;
        }
        if let Err(error) = library
            .apply_initial_season_monitoring(media_item_id, season_monitoring)
            .await
        {
            tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Approved request could not apply initial season monitoring"
            );
        }
        if let Err(error) = library.mark_seasons_refreshed(media_item_id).await {
            tracing::warn!(
                media_item_id = %media_item_id,
                %error,
                "Approved request could not stamp seasons_refreshed_at"
            );
        }
    }
}

#[async_trait]
impl RequestFulfillmentHook for LibraryRequestFulfillment {
    async fn fulfill(&self, ctx: &FulfillmentContext) -> Result<FulfillmentOutcome, String> {
        let Some(metadata) = ctx.metadata.as_deref() else {
            return Err(metadata_error("metadata lookup unavailable"));
        };
        let resolved = resolve_metadata(metadata, ctx).await?;
        let provider_type = resolved.provider_type.clone();
        let provider_id = resolved.provider_id;
        let rating = content_rating(resolved.metadata_json.as_deref());
        let episodes_inline = resolved.inline_episodes;
        let inline_episodes_present = !resolved.episodes.is_empty();
        let media_type = resolved.media_type;
        let input = resolved.into_input(ctx);
        let library = self.library(ctx.library_paths.clone());
        let outcome = if ctx.library_paths.is_some() {
            library.add_media(input).await
        } else {
            library.add_media_trusting_library_path(input).await
        }
        .map_err(|error| {
            let message = add_error(&error);
            tracing::warn!(%message, "Approved request could not add the media item");
            message
        })?;

        let (media_item_id, created) = match outcome {
            AddMediaOutcome::Created(id) => (id, true),
            AddMediaOutcome::AlreadyInLibrary(id) => (id, false),
        };

        if created {
            if let Some(rating) = rating.as_deref()
                && let Err(error) = library
                    .set_content_rating(media_item_id, rating, min_age(Some(rating)))
                    .await
            {
                tracing::warn!(
                    media_item_id = %media_item_id,
                    %error,
                    "Approved request could not store the content rating"
                );
            }
            if media_type == RequestMediaType::TvShow {
                if episodes_inline {
                    if inline_episodes_present
                        && let Err(error) = library.mark_seasons_refreshed(media_item_id).await
                    {
                        tracing::warn!(
                            media_item_id = %media_item_id,
                            %error,
                            "Approved request could not stamp seasons_refreshed_at"
                        );
                    }
                } else if let Some(jobs) = &ctx.jobs
                    && let Err(error) = mydia_metadata::jobs::enqueue_episode_fetch(
                        jobs,
                        media_item_id,
                        Some(ctx.season_monitoring.as_str()),
                        ctx.search_on_add,
                    )
                    .await
                {
                    tracing::warn!(
                        media_item_id = %media_item_id,
                        %error,
                        "Approved request could not enqueue EpisodeFetch; fetching inline"
                    );
                    self.fetch_episodes_inline(
                        metadata,
                        &library,
                        &provider_type,
                        provider_id,
                        media_item_id,
                        &ctx.season_monitoring,
                    )
                    .await;
                    if ctx.search_on_add {
                        self.queue_search(ctx, media_item_id, true).await;
                    }
                }
            } else if ctx.search_on_add {
                self.queue_search(ctx, media_item_id, false).await;
            }
        }

        Ok(FulfillmentOutcome {
            media_item_id,
            created,
        })
    }
}
