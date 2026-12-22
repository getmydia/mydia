//! Watch-state fields (`PlaybackResolver`, `DiscoveryResolver`'s
//! `continue_watching/3`, `up_next/3` and `unwatched/3`): the progress
//! mutations, the watched marks, `removeFromContinueWatching`, and the
//! `continueWatching`, `upNext` and `unwatched` rails. Thin: the work is in
//! [`Playback`]. Every write first loads its target through the caller's
//! restrictions, so a hidden title reads as unknown.

use async_graphql::{Context, ID, Object, Result, SimpleObject};
use mydia_core::auth::Principal;
use mydia_graphql::{CtxExt as _, GqlDateTime, RequireAuth};
use mydia_library::entities::{episodes, media_items};
use mydia_library::graphql::{
    Artwork, Episode, MediaCategory, MediaFile, MediaType, Movie, Progress, RecentlyAddedItem,
    SortInput, TvShow, arrange, episode, episode_artwork, item_artwork, movie, rail_items, tv_show,
    version_files,
};
use mydia_library::hooks::{ItemKey, ProgressData};
use mydia_library::{Library, LibraryError};
use uuid::Uuid;

use crate::playback::progress::PLAYER;
use crate::playback::{Attr, OnDeckEntry, OnDeckItem, Playback, PlaybackError, to_data};

/// `first` of `continueWatching` and `upNext`.
const RAIL_FIRST: i32 = 10;
/// `first` of `unwatched`.
const UNWATCHED_FIRST: i32 = 50;

fn playback(ctx: &Context<'_>) -> Playback {
    Playback::from_state(&ctx.gql().state)
}

fn library(ctx: &Context<'_>) -> Library {
    Library::from_state(&ctx.gql().state)
}

pub(crate) fn err(e: &PlaybackError) -> async_graphql::Error {
    match e {
        PlaybackError::Invalid(_) => async_graphql::Error::new(e.to_string()),
        other => {
            tracing::error!(error = %other, "playback field failed");
            async_graphql::Error::new("Internal server error")
        }
    }
}

fn lib_err(e: &LibraryError) -> async_graphql::Error {
    tracing::error!(error = %e, "library read failed");
    async_graphql::Error::new("Internal server error")
}

/// `load_media_item/3`: the item `id` when `p` may see it, else `missing`.
async fn load_item(
    ctx: &Context<'_>,
    p: &Principal,
    id: &ID,
    missing: &str,
) -> Result<media_items::Model> {
    let Ok(id) = Uuid::parse_str(id) else {
        return Err(async_graphql::Error::new(missing));
    };
    match library(ctx).item_for(p, id).await {
        Ok(item) => Ok(item),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new(missing)),
        Err(e) => Err(lib_err(&e)),
    }
}

/// `load_episode/2`.
async fn load_episode(ctx: &Context<'_>, p: &Principal, id: &ID) -> Result<episodes::Model> {
    let missing = "Episode not found";
    let Ok(id) = Uuid::parse_str(id) else {
        return Err(async_graphql::Error::new(missing));
    };
    match library(ctx).episode_for(p, id).await {
        Ok(episode) => Ok(episode),
        Err(LibraryError::NotFound) => Err(async_graphql::Error::new(missing)),
        Err(e) => Err(lib_err(&e)),
    }
}

/// `format_progress/1`; no row reads as zeros.
fn progress(data: Option<ProgressData>) -> Progress {
    Progress(data.unwrap_or(ProgressData {
        position_seconds: 0,
        duration_seconds: None,
        completion_percentage: Some(0.0),
        watched: false,
        last_watched_at: None,
    }))
}

/// `put_duration/4`: the client's duration when positive, else the stored
/// one, else none (which the write refuses).
async fn duration(service: &Playback, user: Uuid, key: ItemKey, sent: Option<i32>) -> Result<Attr> {
    if let Some(d) = sent.filter(|d| *d > 0) {
        return Ok(Attr::Int(i64::from(d)));
    }
    Ok(match service.get(user, key).await.map_err(|e| err(&e))? {
        Some(row) => Attr::Int(i64::from(row.duration_seconds)),
        None => Attr::Absent,
    })
}

async fn update_progress(
    ctx: &Context<'_>,
    p: &Principal,
    key: ItemKey,
    position: i32,
    sent_duration: Option<i32>,
) -> Result<Option<Progress>> {
    let service = playback(ctx);
    let duration = duration(&service, p.user_id, key, sent_duration).await?;
    let row = service
        .update(
            p.user_id,
            key,
            Attr::Int(i64::from(position)),
            duration,
            PLAYER,
        )
        .await
        .map_err(|e| err(&e))?;
    Ok(Some(progress(Some(to_data(&row)))))
}

/// `mark_movie_unwatched/3` and friends ignore a missing row.
fn ignore_missing(result: Result<(), PlaybackError>) -> Result<()> {
    match result {
        Ok(()) | Err(PlaybackError::NotFound) => Ok(()),
        Err(e) => Err(err(&e)),
    }
}

/// An item in the continue watching rail
pub struct ContinueWatchingItem(OnDeckEntry);

#[Object]
impl ContinueWatchingItem {
    async fn id(&self) -> ID {
        ID(self.0.id().to_string())
    }

    #[graphql(name = "type")]
    async fn kind(&self) -> MediaType {
        match &self.0.item {
            OnDeckItem::Movie(m) if m.r#type == "tv_show" => MediaType::TvShow,
            OnDeckItem::Movie(_) => MediaType::Movie,
            OnDeckItem::Episode { .. } => MediaType::Episode,
        }
    }

    async fn title(&self) -> String {
        match &self.0.item {
            OnDeckItem::Movie(m) => m.title.clone(),
            OnDeckItem::Episode { episode, .. } => episode
                .title
                .clone()
                .unwrap_or_else(|| format!("Episode {}", episode.episode_number)),
        }
    }

    async fn artwork(&self) -> Option<Artwork> {
        match &self.0.item {
            OnDeckItem::Movie(m) => item_artwork(m),
            OnDeckItem::Episode { episode, show } => episode_artwork(episode, show),
        }
    }

    async fn progress(&self) -> Progress {
        progress(self.0.progress.as_ref().map(to_data))
    }

    /// Why this item is on the rail: continue for a resume point, next for the successor of a finished episode
    async fn state(&self) -> Option<&'static str> {
        Some(self.0.state.as_str())
    }

    /// When the viewer last watched this title; for an episode, the newest watch across its whole show. The rail is ordered by it.
    async fn last_activity_at(&self) -> Option<GqlDateTime> {
        Some(GqlDateTime::secs(self.0.sort_at))
    }

    /// Playable files for this item, used to start playback straight from the rail
    async fn files(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<MediaFile>>>> {
        let key = match &self.0.item {
            OnDeckItem::Movie(m) => ItemKey::Movie(m.id.0),
            OnDeckItem::Episode { episode, .. } => ItemKey::Episode(episode.id.0),
        };
        let files = version_files(ctx, key).await?;
        Ok(Some(files.into_iter().map(Some).collect()))
    }

    /// For episodes, includes show context
    async fn show_id(&self) -> Option<ID> {
        match &self.0.item {
            OnDeckItem::Episode { show, .. } => Some(ID(show.id.0.to_string())),
            OnDeckItem::Movie(_) => None,
        }
    }

    async fn show_title(&self) -> Option<&str> {
        match &self.0.item {
            OnDeckItem::Episode { show, .. } => Some(&show.title),
            OnDeckItem::Movie(_) => None,
        }
    }

    async fn season_number(&self) -> Option<i32> {
        match &self.0.item {
            OnDeckItem::Episode { episode, .. } => Some(episode.season_number),
            OnDeckItem::Movie(_) => None,
        }
    }

    async fn episode_number(&self) -> Option<i32> {
        match &self.0.item {
            OnDeckItem::Episode { episode, .. } => Some(episode.episode_number),
            OnDeckItem::Movie(_) => None,
        }
    }

    /// TMDB id of the movie or show. Null for episodes and collections.
    async fn tmdb_id(&self) -> Option<i32> {
        match &self.0.item {
            OnDeckItem::Movie(m) => m.tmdb_id,
            OnDeckItem::Episode { .. } => None,
        }
    }

    /// TVDB id of the movie or show. Null for episodes and collections.
    async fn tvdb_id(&self) -> Option<i32> {
        match &self.0.item {
            OnDeckItem::Movie(m) => m.tvdb_id,
            OnDeckItem::Episode { .. } => None,
        }
    }

    /// IMDb id of the movie or show. Null for episodes and collections.
    async fn imdb_id(&self) -> Option<&str> {
        match &self.0.item {
            OnDeckItem::Movie(m) => m.imdb_id.as_deref(),
            OnDeckItem::Episode { .. } => None,
        }
    }
}

/// An item in the up next rail (next episode to watch)
pub struct UpNextItem {
    episode: Episode,
    show: TvShow,
    state: &'static str,
}

#[Object]
impl UpNextItem {
    async fn episode(&self) -> &Episode {
        &self.episode
    }

    async fn show(&self) -> &TvShow {
        &self.show
    }

    /// One of: continue, next, start
    async fn progress_state(&self) -> &'static str {
        self.state
    }
}

/// Outcome of hiding a title from Continue Watching
#[derive(SimpleObject)]
pub struct RemoveFromContinueWatchingResult {
    /// ID of the hidden movie or show
    pub media_item_id: ID,
    /// Whether the title is now hidden from Continue Watching
    pub removed: bool,
}

/// `pagination_limit/2`: the rail is built long enough to cover the
/// cursor's offset and the page.
fn rail_page(first: Option<i32>, after: Option<&str>) -> (usize, usize) {
    let first = usize::try_from(first.unwrap_or(RAIL_FIRST)).unwrap_or(0);
    let offset = mydia_graphql::cursor::start_offset(after);
    (offset, first)
}

/// The rails.
#[derive(Default)]
pub struct PlaybackQuery;

#[Object]
impl PlaybackQuery {
    /// Get items the user is currently watching (in-progress)
    async fn continue_watching(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 10)] first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<Vec<Option<ContinueWatchingItem>>>> {
        // No auth middleware in Elixir: an anonymous query answers an empty
        // rail (`discovery_resolver.ex`).
        let Some(p) = ctx.gql().principal.as_ref() else {
            return Ok(Some(Vec::new()));
        };
        let (offset, first) = rail_page(first, after.as_deref());
        let entries = playback(ctx)
            .continue_watching(p, offset.saturating_add(first))
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(
            entries
                .into_iter()
                .skip(offset)
                .take(first)
                .map(|e| Some(ContinueWatchingItem(e)))
                .collect(),
        ))
    }

    /// Get next episodes to watch across all TV shows
    #[graphql(
        deprecation = "Merged into continueWatching, which now carries next episodes as well"
    )]
    async fn up_next(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 10)] first: Option<i32>,
        after: Option<String>,
    ) -> Result<Option<Vec<Option<UpNextItem>>>> {
        let Some(p) = ctx.gql().principal.as_ref() else {
            return Ok(Some(Vec::new()));
        };
        let (offset, first) = rail_page(first, after.as_deref());
        let entries = playback(ctx)
            .continue_watching(p, offset.saturating_add(first))
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(
            entries
                .into_iter()
                .filter_map(|e| match e.item {
                    OnDeckItem::Episode { episode: ep, show } => Some(UpNextItem {
                        episode: episode(ep),
                        show: tv_show(show),
                        state: e.state.as_str(),
                    }),
                    OnDeckItem::Movie(_) => None,
                })
                .skip(offset)
                .take(first)
                .map(Some)
                .collect(),
        ))
    }

    /// Get unwatched items with files
    async fn unwatched(
        &self,
        ctx: &Context<'_>,
        #[graphql(default = 50)] first: Option<i32>,
        after: Option<String>,
        types: Option<Vec<Option<MediaType>>>,
        category: Option<MediaCategory>,
        sort: Option<SortInput>,
    ) -> Result<Option<Vec<Option<RecentlyAddedItem>>>> {
        let Some(p) = ctx.gql().principal.as_ref() else {
            return Ok(Some(Vec::new()));
        };
        let lib = library(ctx);
        let category_str = category.map(MediaCategory::as_str);
        let mut items = lib
            .list_with_files(p, "movie", category_str)
            .await
            .map_err(|e| lib_err(&e))?;
        items.extend(
            lib.list_with_files(p, "tv_show", category_str)
                .await
                .map_err(|e| lib_err(&e))?,
        );
        items.sort_by_key(|m| m.id.0);
        let watched = playback(ctx)
            .watched_items(p.user_id)
            .await
            .map_err(|e| err(&e))?;
        items.retain(|m| !watched.contains(&m.id.0));
        let items = if sort.is_some() {
            arrange(ctx, items, types.as_deref(), None, sort).await?
        } else {
            // `sort_by_arrival/2`: newest content first.
            let mut items = arrange(ctx, items, types.as_deref(), None, None).await?;
            let ids: Vec<Uuid> = items.iter().map(|m| m.id.0).collect();
            let added = lib.added_at(&ids).await.map_err(|e| lib_err(&e))?;
            items.sort_by_key(|m| {
                std::cmp::Reverse(added.get(&m.id.0).copied().unwrap_or(m.inserted_at.get()))
            });
            items
        };
        let offset = mydia_graphql::cursor::start_offset(after.as_deref());
        let first = usize::try_from(first.unwrap_or(UNWATCHED_FIRST)).unwrap_or(0);
        let page: Vec<_> = items.into_iter().skip(offset).take(first).collect();
        Ok(Some(
            rail_items(ctx, page).await?.into_iter().map(Some).collect(),
        ))
    }
}

/// The progress and watched-mark mutations.
#[derive(Default)]
pub struct PlaybackMutation;

#[Object]
impl PlaybackMutation {
    /// Update playback progress for a movie
    #[graphql(guard = "RequireAuth")]
    async fn update_movie_progress(
        &self,
        ctx: &Context<'_>,
        movie_id: ID,
        position_seconds: i32,
        duration_seconds: Option<i32>,
    ) -> Result<Option<Progress>> {
        let p = ctx.user()?;
        let item = load_item(ctx, p, &movie_id, "Movie not found").await?;
        update_progress(
            ctx,
            p,
            ItemKey::Movie(item.id.0),
            position_seconds,
            duration_seconds,
        )
        .await
    }

    /// Update playback progress for an episode
    #[graphql(guard = "RequireAuth")]
    async fn update_episode_progress(
        &self,
        ctx: &Context<'_>,
        episode_id: ID,
        position_seconds: i32,
        duration_seconds: Option<i32>,
    ) -> Result<Option<Progress>> {
        let p = ctx.user()?;
        let ep = load_episode(ctx, p, &episode_id).await?;
        update_progress(
            ctx,
            p,
            ItemKey::Episode(ep.id.0),
            position_seconds,
            duration_seconds,
        )
        .await
    }

    /// Mark a movie as watched
    #[graphql(guard = "RequireAuth")]
    async fn mark_movie_watched(&self, ctx: &Context<'_>, movie_id: ID) -> Result<Option<Movie>> {
        let p = ctx.user()?;
        let item = load_item(ctx, p, &movie_id, "Movie not found").await?;
        playback(ctx)
            .mark_watched(p.user_id, ItemKey::Movie(item.id.0), PLAYER)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(movie(item)))
    }

    /// Mark a movie as unwatched
    #[graphql(guard = "RequireAuth")]
    async fn mark_movie_unwatched(&self, ctx: &Context<'_>, movie_id: ID) -> Result<Option<Movie>> {
        let p = ctx.user()?;
        let item = load_item(ctx, p, &movie_id, "Movie not found").await?;
        ignore_missing(
            playback(ctx)
                .mark_unwatched(p.user_id, ItemKey::Movie(item.id.0), PLAYER)
                .await,
        )?;
        Ok(Some(movie(item)))
    }

    /// Mark an episode as watched
    #[graphql(guard = "RequireAuth")]
    async fn mark_episode_watched(
        &self,
        ctx: &Context<'_>,
        episode_id: ID,
    ) -> Result<Option<Episode>> {
        let p = ctx.user()?;
        let ep = load_episode(ctx, p, &episode_id).await?;
        playback(ctx)
            .mark_watched(p.user_id, ItemKey::Episode(ep.id.0), PLAYER)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(episode(ep)))
    }

    /// Mark an episode as unwatched
    #[graphql(guard = "RequireAuth")]
    async fn mark_episode_unwatched(
        &self,
        ctx: &Context<'_>,
        episode_id: ID,
    ) -> Result<Option<Episode>> {
        let p = ctx.user()?;
        let ep = load_episode(ctx, p, &episode_id).await?;
        ignore_missing(
            playback(ctx)
                .mark_unwatched(p.user_id, ItemKey::Episode(ep.id.0), PLAYER)
                .await,
        )?;
        Ok(Some(episode(ep)))
    }

    /// Mark all episodes in a season as watched
    #[graphql(guard = "RequireAuth")]
    async fn mark_season_watched(
        &self,
        ctx: &Context<'_>,
        show_id: ID,
        season_number: i32,
    ) -> Result<Option<TvShow>> {
        let p = ctx.user()?;
        let show = load_item(ctx, p, &show_id, "Show not found").await?;
        playback(ctx)
            .mark_season(p, show.id.0, season_number, true)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(tv_show(show)))
    }

    /// Mark all episodes in a season as unwatched
    #[graphql(guard = "RequireAuth")]
    async fn mark_season_unwatched(
        &self,
        ctx: &Context<'_>,
        show_id: ID,
        season_number: i32,
    ) -> Result<Option<TvShow>> {
        let p = ctx.user()?;
        let show = load_item(ctx, p, &show_id, "Show not found").await?;
        playback(ctx)
            .mark_season(p, show.id.0, season_number, false)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(tv_show(show)))
    }

    /// Mark an episode and all earlier episodes in its season as watched
    #[graphql(guard = "RequireAuth")]
    async fn mark_episodes_up_to_watched(
        &self,
        ctx: &Context<'_>,
        episode_id: ID,
    ) -> Result<Option<TvShow>> {
        let p = ctx.user()?;
        let ep = load_episode(ctx, p, &episode_id).await?;
        let show_id = ID(ep.media_item_id.0.to_string());
        let show = load_item(ctx, p, &show_id, "Show not found").await?;
        playback(ctx)
            .mark_up_to(p, ep.id.0)
            .await
            .map_err(|e| err(&e))?;
        Ok(Some(tv_show(show)))
    }

    /// Hide a movie or show from Continue Watching until it is played again
    #[graphql(guard = "RequireAuth")]
    async fn remove_from_continue_watching(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
    ) -> Result<Option<RemoveFromContinueWatchingResult>> {
        let p = ctx.user()?;
        let item = load_item(ctx, p, &media_item_id, "Media item not found").await?;
        match playback(ctx).dismiss(p.user_id, item.id.0).await {
            Ok(()) => Ok(Some(RemoveFromContinueWatchingResult {
                media_item_id,
                removed: true,
            })),
            Err(PlaybackError::NotFound) => Err(async_graphql::Error::new("Media item not found")),
            Err(e) => Err(err(&e)),
        }
    }
}
