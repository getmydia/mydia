//! Root mutation fields (`MydiaWeb.LibrarySchema.MutationTypes` and
//! resolvers). Each monitoring mutation calls the `library` edit the media
//! page's own toggle calls; the ones that need slices not ported yet
//! (adding, removing, searching, download control) answer
//! `... is not available yet`.

use async_graphql::{Context, ID, Object, Result};
use mydia_library::LibraryError;
use mydia_library::edits::MonitoringPreset;
use uuid::Uuid;

use super::types::{
    AddMediaPayload, AddMovieInput, AddTvShowInput, Episode, EpisodeMonitoringPreset,
    EpisodePayload, MediaItemPayload, RemoveDownloadPayload, RemoveMediaItemInput,
    RemoveMediaItemPayload, SearchPayload, UserError, UserErrorCode,
};
use super::{Action, LibCtx, internal, non_null, not_available};

/// `Ecto.UUID.cast/1` on a string: the 36-character hyphenated form, any
/// case.
pub(crate) fn cast_uuid(s: &str) -> Option<Uuid> {
    if s.len() != 36 {
        return None;
    }
    Uuid::try_parse(s).ok()
}

/// An item id argument: malformed, naming nothing, or the item's type.
async fn load_item(
    lib: &LibCtx,
    id: &str,
    field: &[&str],
) -> Result<Result<(Uuid, bool), UserError>> {
    let Some(id) = cast_uuid(id) else {
        return Ok(Err(UserError::invalid_id(field)));
    };
    let items = lib.library().api_items(&[id]).await.map_err(internal)?;
    Ok(match items.first() {
        Some(item) => Ok((id, item.kind == "tv_show")),
        None => Err(UserError::not_found("media item", field)),
    })
}

/// `item_payload/1`: the freshly reloaded item (null if deleted meanwhile).
async fn item_payload(lib: &LibCtx, id: Uuid) -> Result<MediaItemPayload> {
    Ok(MediaItemPayload {
        media_item: lib.item(id).await?,
        user_errors: Vec::new(),
    })
}

fn item_failure(error: UserError) -> MediaItemPayload {
    MediaItemPayload {
        media_item: None,
        user_errors: vec![error],
    }
}

/// A library edit's failure: a refused value is `INVALID_INPUT` (`The
/// change could not be saved` when it has no message of its own); a
/// vanished item is `NOT_FOUND`; anything else is internal.
fn edit_failure(err: LibraryError, field: &[&str]) -> Result<UserError> {
    match err {
        LibraryError::NotFound => Ok(UserError::not_found("media item", field)),
        LibraryError::Invalid(message) => {
            Ok(UserError::new(UserErrorCode::InvalidInput, message, field))
        }
        other => Err(internal(other)),
    }
}

pub struct Mutation;

// Root mutation fields.
#[allow(clippy::unused_async, reason = "async-graphql resolvers are async")]
#[Object(name = "RootMutationType")]
impl Mutation {
    /// Turn monitoring on or off for a movie or show
    async fn set_media_item_monitored(
        &self,
        ctx: &Context<'_>,
        id: ID,
        monitored: bool,
    ) -> Result<MediaItemPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let id = match load_item(lib, &id, &["id"]).await? {
                Ok((id, _)) => id,
                Err(e) => return Ok(item_failure(e)),
            };
            if let Err(err) = lib
                .library()
                .set_monitored(&lib.principal, id, monitored)
                .await
            {
                return Ok(item_failure(edit_failure(err, &["id"])?));
            }
            item_payload(lib, id).await
        };
        run.await.map_err(non_null)
    }

    /// Turn monitoring on or off for every episode of one season
    async fn set_season_monitored(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
        season: i32,
        monitored: bool,
    ) -> Result<MediaItemPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let field = &["mediaItemId"];
            let id = match load_item(lib, &media_item_id, field).await? {
                Ok((id, true)) => id,
                Ok((_, false)) => return Ok(item_failure(not_a_show(field))),
                Err(e) => return Ok(item_failure(e)),
            };
            match lib
                .library()
                .set_season_monitored(&lib.principal, id, season, monitored)
                .await
            {
                // Zero rows means the season has no episodes: succeeding
                // silently would hide a typo.
                Ok(0) => Ok(item_failure(UserError::new(
                    UserErrorCode::NotFound,
                    format!("Season {season} has no episodes"),
                    &["season"],
                ))),
                Ok(_) => item_payload(lib, id).await,
                Err(err) => Ok(item_failure(edit_failure(err, field)?)),
            }
        };
        run.await.map_err(non_null)
    }

    /// Turn monitoring on or off for one episode
    async fn set_episode_monitored(
        &self,
        ctx: &Context<'_>,
        id: ID,
        monitored: bool,
    ) -> Result<EpisodePayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let failure = |e: UserError| EpisodePayload {
                episode: None,
                user_errors: vec![e],
            };
            let Some(id) = cast_uuid(&id) else {
                return Ok(failure(UserError::invalid_id(&["id"])));
            };
            let library = lib.library();
            let Some(show) = library.episode_show(id).await.map_err(internal)? else {
                return Ok(failure(UserError::not_found("episode", &["id"])));
            };
            match library
                .set_episode_monitored(&lib.principal, id, monitored)
                .await
            {
                Ok(()) => {}
                Err(LibraryError::NotFound) => {
                    return Ok(failure(UserError::not_found("episode", &["id"])));
                }
                Err(err) => return Ok(failure(edit_failure(err, &["id"])?)),
            }
            let episode = library
                .api_items(&[show])
                .await
                .map_err(internal)?
                .into_iter()
                .flat_map(|item| item.episodes)
                .find(|e| e.id == id);
            match episode {
                Some(e) => Ok(EpisodePayload {
                    episode: Some(Episode::from(&e)),
                    user_errors: Vec::new(),
                }),
                None => Ok(failure(UserError::not_found("episode", &["id"]))),
            }
        };
        run.await.map_err(non_null)
    }

    /// Apply a monitoring preset to a show's episodes
    async fn apply_episode_monitoring(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
        preset: EpisodeMonitoringPreset,
    ) -> Result<MediaItemPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let field = &["mediaItemId"];
            let id = match load_item(lib, &media_item_id, field).await? {
                Ok((id, _)) => id,
                Err(e) => return Ok(item_failure(e)),
            };
            let preset = match preset {
                EpisodeMonitoringPreset::All => MonitoringPreset::All,
                EpisodeMonitoringPreset::Missing => MonitoringPreset::Missing,
                EpisodeMonitoringPreset::Existing => MonitoringPreset::Existing,
                EpisodeMonitoringPreset::Future => MonitoringPreset::Future,
                EpisodeMonitoringPreset::None => MonitoringPreset::None,
            };
            match lib
                .library()
                .apply_episode_monitoring(&lib.principal, id, preset)
                .await
            {
                Ok(_) => item_payload(lib, id).await,
                Err(err) => Ok(item_failure(edit_failure(err, field)?)),
            }
        };
        run.await.map_err(non_null)
    }

    /// Add a movie by its TMDB id
    async fn add_movie(&self, ctx: &Context<'_>, input: AddMovieInput) -> Result<AddMediaPayload> {
        let _ = input;
        unavailable(ctx, Action::ManageLibrary, "Adding media")
    }

    /// Add a TV show by its TVDB or TMDB id
    async fn add_tv_show(
        &self,
        ctx: &Context<'_>,
        input: AddTvShowInput,
    ) -> Result<AddMediaPayload> {
        let _ = input;
        unavailable(ctx, Action::ManageLibrary, "Adding media")
    }

    /// Remove a movie or show from the library
    async fn remove_media_item(
        &self,
        ctx: &Context<'_>,
        input: RemoveMediaItemInput,
    ) -> Result<RemoveMediaItemPayload> {
        let _ = input;
        unavailable(ctx, Action::ManageLibrary, "Removing media")
    }

    /// Queue an automatic search for a movie, or for a whole show
    async fn search_media_item(&self, ctx: &Context<'_>, id: ID) -> Result<SearchPayload> {
        let _ = id;
        unavailable(ctx, Action::Search, "Searching")
    }

    /// Queue a search for one season of a show, preferring a season pack
    async fn search_season(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
        season: i32,
    ) -> Result<SearchPayload> {
        let _ = (media_item_id, season);
        unavailable(ctx, Action::Search, "Searching")
    }

    /// Queue a search for one episode
    async fn search_episode(&self, ctx: &Context<'_>, id: ID) -> Result<SearchPayload> {
        let _ = id;
        unavailable(ctx, Action::Search, "Searching")
    }

    /// Stop a download and remove it from its client and the queue
    async fn cancel_download(&self, ctx: &Context<'_>, id: ID) -> Result<RemoveDownloadPayload> {
        let _ = id;
        unavailable(ctx, Action::ManageDownloads, "Download control")
    }

    /// Remove a download, blocklist its release, and search again
    async fn reject_release(
        &self,
        ctx: &Context<'_>,
        id: ID,
        #[graphql(desc = "Days to blocklist the release. Defaults to the configured period.")]
        blocklist_days: Option<i32>,
    ) -> Result<RemoveDownloadPayload> {
        let _ = (id, blocklist_days);
        unavailable(ctx, Action::ManageDownloads, "Download control")
    }
}

fn not_a_show(field: &[&str]) -> UserError {
    UserError::new(
        UserErrorCode::InvalidInput,
        "Only TV shows have seasons and episodes",
        field,
    )
}

/// Authorizes, then refuses: the slices this mutation needs are not ported.
fn unavailable<T>(ctx: &Context<'_>, action: Action, what: &str) -> Result<T> {
    LibCtx::of(ctx).authorize(action).map_err(non_null)?;
    Err(non_null(not_available(what)))
}
