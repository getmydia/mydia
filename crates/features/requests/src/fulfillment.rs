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
use mydia_metadata::add::{ResolveOptions, ResolvedAttrs, resolve_attrs};
use mydia_metadata::content_rating::min_age;
use mydia_metadata::{MediaKind, Ref};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::service::{
    FulfillmentContext, FulfillmentOutcome, RequestFulfillmentHook, RequestMediaType,
};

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
    library_path_id: Option<Uuid>,
}

impl ResolvedMetadata {
    fn from_resolved(
        resolved: ResolvedAttrs,
        media_type: RequestMediaType,
        title_fallback: &str,
        inline_episodes: bool,
    ) -> Self {
        let meta = resolved.metadata;
        let title = if meta.title.trim().is_empty() {
            title_fallback.to_owned()
        } else {
            meta.title.clone()
        };
        let episodes = if inline_episodes {
            meta.episodes.clone()
        } else {
            Vec::new()
        };
        Self {
            provider_type: meta.provider_type,
            provider_id: meta.provider_id,
            media_type,
            title,
            original_title: meta.original_title,
            year: meta.year,
            imdb_id: meta.imdb_id,
            tmdb_id: resolved.tmdb_id,
            tvdb_id: resolved.tvdb_id,
            metadata_json: meta.metadata_json,
            metadata_source: resolved.metadata_source,
            episodes,
            inline_episodes,
            library_path_id: resolved.library_path_id,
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
            library_path_id: self.library_path_id.or(ctx.library_path_id),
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

// `Media.Add.resolve_attrs/4` through the metadata slice's shared add
// resolution.
#[allow(clippy::similar_names, reason = "TMDB and TVDB ids")]
async fn resolve_metadata(
    metadata: &dyn MetadataLookup,
    library: &Library,
    ctx: &FulfillmentContext,
) -> Result<ResolvedMetadata, String> {
    let request = &ctx.request;
    let reference = match (request.tmdb_id, request.tvdb_id) {
        (Some(tmdb), _) => Some(Ref::tmdb(i64::from(tmdb))),
        (None, Some(tvdb)) => Some(Ref::tvdb(i64::from(tvdb))),
        (None, None) => None,
    };
    let kind = match request.media_type {
        RequestMediaType::Movie => MediaKind::Movie,
        RequestMediaType::TvShow => MediaKind::TvShow,
    };
    let inline_episodes = request.media_type == RequestMediaType::TvShow && ctx.jobs.is_none();
    let resolved = resolve_attrs(
        metadata,
        library,
        reference,
        kind,
        &ResolveOptions {
            library_path_id: ctx.library_path_id,
            fetch_episodes: inline_episodes,
            lookup_franchise: true,
        },
    )
    .await
    .map_err(metadata_error)?;
    Ok(ResolvedMetadata::from_resolved(
        resolved,
        request.media_type,
        &request.title,
        inline_episodes,
    ))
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
        let library = self.library(ctx.library_paths.clone());
        let resolved = resolve_metadata(metadata, &library, ctx).await?;
        let provider_type = resolved.provider_type.clone();
        let provider_id = resolved.provider_id;
        let rating = content_rating(resolved.metadata_json.as_deref());
        let episodes_inline = resolved.inline_episodes;
        let inline_episodes_present = !resolved.episodes.is_empty();
        let media_type = resolved.media_type;
        let input = resolved.into_input(ctx);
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
