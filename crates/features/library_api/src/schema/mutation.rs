//! Root mutation fields (`MydiaWeb.LibrarySchema.MutationTypes` and
//! resolvers). Monitoring mutations call the `library` edits the media page's
//! own toggle calls; adding, removing, searching and download control call
//! the library, metadata, indexers and downloads service APIs.

use async_graphql::{Context, Error, ID, Object, Result};
use mydia_core::auth::AuthMethod;
use mydia_downloads::Downloads;
use mydia_http::AppState;
use mydia_indexers::jobs::{MOVIE_SEARCH, TV_SHOW_SEARCH};
use mydia_jobs::{Inserted, Jobs, JobsError};
use mydia_library::LibraryError;
use mydia_library::add::{AddFieldError, AddMediaError, AddMediaInput, AddMediaOutcome};
use mydia_library::add_defaults::AddDefaultsOptions;
use mydia_library::edits::MonitoringPreset;
use mydia_metadata::content_rating::min_age;
use serde_json::{Value, json};
use uuid::Uuid;

use super::types::{
    AddMediaPayload, AddMovieInput, AddTvShowInput, Episode, EpisodeMonitoringPreset,
    EpisodePayload, MediaItemPayload, RemoveDownloadPayload, RemoveMediaItemInput,
    RemoveMediaItemPayload, SearchPayload, UserError, UserErrorCode,
};
use super::{Action, LibCtx, internal, non_null};
use crate::writes::{self, AddBase};

/// `Ecto.UUID.cast/1` on a string: the 36-character hyphenated form, any
/// case.
pub(crate) fn cast_uuid(s: &str) -> Option<Uuid> {
    if s.len() != 36 {
        return None;
    }
    Uuid::try_parse(s).ok()
}

/// `Mydia.LibraryApi.Principal.actor_opts/1`: a database key acts as its
/// owner; the environment key acts as `system`/`library_api_key`.
fn actor_opts(lib: &LibCtx) -> (&'static str, String) {
    if lib.principal.method == AuthMethod::LibraryEnvKey {
        ("system", "library_api_key".to_owned())
    } else {
        ("user", lib.principal.user_id.to_string())
    }
}

fn jobs(state: &AppState) -> Jobs {
    state.services.get::<Jobs>().map_or_else(
        || Jobs::new(state.db.clone(), state.clock.clone()),
        |jobs| (*jobs).clone(),
    )
}

/// `Search.queue_auto_searches/2` for one media item: movie queues
/// `MovieSearch` in `specific` mode, show `TVShowSearch` in `show` mode,
/// both with `bypass_delay`. `ignore_availability` (the GraphQL Search
/// action) is only added for movies, as Elixir's `auto_search_job/2` does.
async fn queue_media_search(
    state: &AppState,
    media_item_id: Uuid,
    is_show: bool,
    ignore_availability: bool,
) -> Result<Inserted, JobsError> {
    let id = media_item_id.to_string();
    let job = if is_show {
        TV_SHOW_SEARCH.new_job(json!({
            "mode": "show",
            "media_item_id": id,
            "bypass_delay": true,
        }))
    } else {
        let mut args = json!({
            "mode": "specific",
            "media_item_id": id,
            "bypass_delay": true,
        });
        if ignore_availability {
            args["ignore_availability"] = Value::Bool(true);
        }
        MOVIE_SEARCH.new_job(args)
    };
    jobs(state).insert(job).await
}

/// `searchSeason`: `TVShowSearch` in `season` mode.
async fn queue_season_search(
    state: &AppState,
    media_item_id: Uuid,
    season: i32,
) -> Result<Inserted, JobsError> {
    let job = TV_SHOW_SEARCH.new_job(json!({
        "mode": "season",
        "media_item_id": media_item_id.to_string(),
        "season_number": season,
        "bypass_delay": true,
    }));
    jobs(state).insert(job).await
}

/// `searchEpisode`: `TVShowSearch` in `specific` mode.
async fn queue_episode_search(state: &AppState, episode_id: Uuid) -> Result<Inserted, JobsError> {
    let job = TV_SHOW_SEARCH.new_job(json!({
        "mode": "specific",
        "episode_id": episode_id.to_string(),
        "bypass_delay": true,
    }));
    jobs(state).insert(job).await
}

/// `UserError.from_changeset/2`'s field spelling: `snake_case` -> `camelCase`.
fn camelize(field: &str) -> String {
    let mut parts = field.split('_');
    let Some(first) = parts.next() else {
        return String::new();
    };
    let mut out = first.to_owned();
    for part in parts {
        let mut chars = part.chars();
        if let Some(c) = chars.next() {
            out.push(c.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn add_field_errors(errors: Vec<AddFieldError>) -> Vec<UserError> {
    errors
        .into_iter()
        .map(|error| {
            let path = ["input".to_owned(), camelize(&error.field)];
            let fields: Vec<&str> = path.iter().map(String::as_str).collect();
            UserError::new(
                UserErrorCode::InvalidInput,
                format!("{} {}", error.field, error.message),
                &fields,
            )
        })
        .collect()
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

fn add_failure(errors: Vec<UserError>) -> AddMediaPayload {
    AddMediaPayload {
        media_item: None,
        user_errors: errors,
    }
}

fn metadata_unavailable() -> UserError {
    UserError::new(
        UserErrorCode::MetadataUnavailable,
        "The metadata relay could not provide this title",
        &[],
    )
}

fn optional_id(value: Option<ID>, field: &[&str]) -> Result<Option<Uuid>, UserError> {
    match value {
        None => Ok(None),
        Some(id) => cast_uuid(&id)
            .map(Some)
            .ok_or_else(|| UserError::invalid_id(field)),
    }
}

fn add_base(
    lib: &LibCtx,
    quality_profile_id: Option<ID>,
    library_path_id: Option<ID>,
    monitored: bool,
    monitor_new_seasons: Option<String>,
) -> Result<AddBase, UserError> {
    let quality_profile_id = optional_id(quality_profile_id, &["input", "qualityProfileId"])?;
    let library_path_id = optional_id(library_path_id, &["input", "libraryPathId"])?;
    let (actor_type, actor_id) = actor_opts(lib);
    Ok(AddBase {
        quality_profile_id,
        library_path_id,
        monitored,
        monitor_new_seasons,
        actor_type: actor_type.to_owned(),
        actor_id,
    })
}

async fn created_payload(lib: &LibCtx, id: Uuid) -> Result<AddMediaPayload> {
    Ok(AddMediaPayload {
        media_item: lib.item(id).await?,
        user_errors: Vec::new(),
    })
}

async fn already_payload(lib: &LibCtx, id: Uuid) -> Result<AddMediaPayload> {
    let item = lib.item(id).await?;
    let title = item
        .as_ref()
        .map_or_else(String::new, |item| item.title.clone());
    Ok(AddMediaPayload {
        media_item: item,
        user_errors: vec![UserError::new(
            UserErrorCode::AlreadyInLibrary,
            format!("{title} is already in the library"),
            &[],
        )],
    })
}

fn not_queued(error: UserError) -> SearchPayload {
    SearchPayload {
        queued: false,
        user_errors: vec![error],
    }
}

fn queue_failure() -> Error {
    Error::new("Could not queue the search")
}

fn removed_download(id: Uuid) -> RemoveDownloadPayload {
    RemoveDownloadPayload {
        removed_id: Some(ID(id.to_string())),
        user_errors: Vec::new(),
    }
}

fn not_removed_download(error: UserError) -> RemoveDownloadPayload {
    RemoveDownloadPayload {
        removed_id: None,
        user_errors: vec![error],
    }
}

pub struct Mutation;

// Root mutation fields.
#[allow(
    clippy::unused_async,
    clippy::too_many_lines,
    reason = "async-graphql resolvers are async; the add mutations mirror one Elixir resolver"
)]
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
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let search_now = input.search_now.unwrap_or(false);
            let user_id = (lib.principal.method != AuthMethod::LibraryEnvKey)
                .then_some(lib.principal.user_id);
            let defaults = lib
                .library()
                .resolve_add_defaults(user_id, "movie", AddDefaultsOptions::default())
                .await;
            let monitored = input.monitored.unwrap_or(defaults.monitored);
            let mut base = match add_base(
                lib,
                input.quality_profile_id.clone(),
                input.library_path_id.clone(),
                monitored,
                None,
            ) {
                Ok(base) => base,
                Err(error) => return Ok(add_failure(vec![error])),
            };
            base.quality_profile_id = base.quality_profile_id.or(defaults.quality_profile_id);
            let Ok(mut resolved) = writes::resolve_movie(&lib.state, input.tmdb_id, &base).await
            else {
                return Ok(add_failure(vec![metadata_unavailable()]));
            };
            if resolved.library_path_id.is_none() {
                resolved.library_path_id = defaults
                    .library_path_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok());
            }
            let rating = content_rating_for(&resolved);
            match lib.library().add_media(resolved).await {
                Ok(AddMediaOutcome::Created(id)) => {
                    if let Some(rating) = rating.as_deref()
                        && let Err(error) = lib
                            .library()
                            .set_content_rating(id, rating, min_age(Some(rating)))
                            .await
                    {
                        tracing::warn!(
                            media_item_id = %id,
                            %error,
                            "addMovie could not store the content rating"
                        );
                    }
                    if search_now
                        && let Err(error) = queue_media_search(&lib.state, id, false, false).await
                    {
                        tracing::warn!(
                            media_item_id = %id,
                            %error,
                            "addMovie failed to queue the search on add"
                        );
                    }
                    created_payload(lib, id).await
                }
                Ok(AddMediaOutcome::AlreadyInLibrary(id)) => already_payload(lib, id).await,
                Err(AddMediaError::Validation(errors)) => Ok(add_failure(add_field_errors(errors))),
                Err(AddMediaError::Library(error)) => Err(internal(error)),
            }
        };
        run.await.map_err(non_null)
    }

    /// Add a TV show by its TVDB or TMDB id
    async fn add_tv_show(
        &self,
        ctx: &Context<'_>,
        input: AddTvShowInput,
    ) -> Result<AddMediaPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            if input.tvdb_id.is_none() && input.tmdb_id.is_none() {
                return Ok(add_failure(vec![UserError::new(
                    UserErrorCode::InvalidInput,
                    "Give tvdbId or tmdbId",
                    &["input"],
                )]));
            }
            let season_monitoring = input.season_monitoring;
            let search_now = input.search_now.unwrap_or(false);
            let user_id = (lib.principal.method != AuthMethod::LibraryEnvKey)
                .then_some(lib.principal.user_id);
            let defaults = lib
                .library()
                .resolve_add_defaults(
                    user_id,
                    "tv_show",
                    AddDefaultsOptions {
                        season_monitoring: season_monitoring
                            .map(|preset| preset.as_str().to_owned()),
                        ..AddDefaultsOptions::default()
                    },
                )
                .await;
            let monitored = input.monitored.unwrap_or(defaults.monitored);
            let mut base = match add_base(
                lib,
                input.quality_profile_id.clone(),
                input.library_path_id.clone(),
                monitored,
                Some(defaults.monitor_new_seasons().to_owned()),
            ) {
                Ok(base) => base,
                Err(error) => return Ok(add_failure(vec![error])),
            };
            base.quality_profile_id = base.quality_profile_id.or(defaults.quality_profile_id);
            base.library_path_id = base.library_path_id.or_else(|| {
                defaults
                    .library_path_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok())
            });
            let Ok(mut resolved) =
                writes::resolve_tv_show(&lib.state, input.tvdb_id, input.tmdb_id, &base).await
            else {
                return Ok(add_failure(vec![metadata_unavailable()]));
            };
            if resolved.library_path_id.is_none() {
                resolved.library_path_id = defaults
                    .library_path_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok());
            }
            let rating = content_rating_for(&resolved);
            match lib.library().add_media(resolved).await {
                Ok(AddMediaOutcome::Created(id)) => {
                    if let Some(rating) = rating.as_deref()
                        && let Err(error) = lib
                            .library()
                            .set_content_rating(id, rating, min_age(Some(rating)))
                            .await
                    {
                        tracing::warn!(
                            media_item_id = %id,
                            %error,
                            "addTvShow could not store the content rating"
                        );
                    }
                    let jobs = jobs(&lib.state);
                    if let Err(error) = mydia_metadata::jobs::enqueue_episode_fetch(
                        &jobs,
                        id,
                        Some(defaults.season_monitoring.as_str()),
                        search_now,
                    )
                    .await
                    {
                        tracing::warn!(
                            media_item_id = %id,
                            %error,
                            "addTvShow failed to enqueue EpisodeFetch; fetching episodes inline"
                        );
                        let metadata = mydia_metadata::Metadata::from_state(&lib.state);
                        if let Err(fetch_error) = mydia_metadata::jobs::fetch_episodes_inline(
                            &metadata,
                            &lib.library(),
                            id,
                            defaults.season_monitoring.as_str(),
                        )
                        .await
                        {
                            tracing::warn!(
                                media_item_id = %id,
                                error = %fetch_error,
                                "addTvShow inline episode fetch failed"
                            );
                        }
                        if search_now
                            && let Err(error) =
                                queue_media_search(&lib.state, id, true, false).await
                        {
                            tracing::warn!(
                                media_item_id = %id,
                                %error,
                                "addTvShow failed to queue the search on add"
                            );
                        }
                    }
                    created_payload(lib, id).await
                }
                Ok(AddMediaOutcome::AlreadyInLibrary(id)) => already_payload(lib, id).await,
                Err(AddMediaError::Validation(errors)) => Ok(add_failure(add_field_errors(errors))),
                Err(AddMediaError::Library(error)) => Err(internal(error)),
            }
        };
        run.await.map_err(non_null)
    }

    /// Remove a movie or show from the library
    async fn remove_media_item(
        &self,
        ctx: &Context<'_>,
        input: RemoveMediaItemInput,
    ) -> Result<RemoveMediaItemPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageLibrary)?;
            let field = &["input", "id"];
            let failure = |error: UserError| RemoveMediaItemPayload {
                removed_id: None,
                files_not_deleted: None,
                user_errors: vec![error],
            };
            let Some(id) = cast_uuid(&input.id) else {
                return Ok(failure(UserError::invalid_id(field)));
            };
            let items = lib.library().api_items(&[id]).await.map_err(internal)?;
            if items.is_empty() {
                return Ok(failure(UserError::not_found("media item", field)));
            }
            let (actor_type, actor_id) = actor_opts(lib);
            match lib
                .library()
                .delete_media_item(
                    id,
                    input.delete_files.unwrap_or(false),
                    actor_type,
                    &actor_id,
                )
                .await
            {
                Ok(result) => Ok(RemoveMediaItemPayload {
                    removed_id: Some(ID(id.to_string())),
                    files_not_deleted: Some(i32::try_from(result.files_failed).unwrap_or(i32::MAX)),
                    user_errors: Vec::new(),
                }),
                Err(LibraryError::NotFound) => {
                    Ok(failure(UserError::not_found("media item", field)))
                }
                Err(error) => Err(internal(error)),
            }
        };
        run.await.map_err(non_null)
    }

    /// Queue an automatic search for a movie, or for a whole show
    async fn search_media_item(&self, ctx: &Context<'_>, id: ID) -> Result<SearchPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::Search)?;
            let (id, is_show) = match load_item(lib, &id, &["id"]).await? {
                Ok(value) => value,
                Err(error) => return Ok(not_queued(error)),
            };
            match queue_media_search(&lib.state, id, is_show, true).await {
                Ok(_) => Ok(SearchPayload {
                    queued: true,
                    user_errors: Vec::new(),
                }),
                Err(_) => Err(queue_failure()),
            }
        };
        run.await.map_err(non_null)
    }

    /// Queue a search for one season of a show, preferring a season pack
    async fn search_season(
        &self,
        ctx: &Context<'_>,
        media_item_id: ID,
        season: i32,
    ) -> Result<SearchPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::Search)?;
            let field = &["mediaItemId"];
            let id = match load_item(lib, &media_item_id, field).await? {
                Ok((id, true)) => id,
                Ok((_, false)) => return Ok(not_queued(not_a_show(field))),
                Err(error) => return Ok(not_queued(error)),
            };
            if season < 0 {
                return Ok(not_queued(UserError::new(
                    UserErrorCode::InvalidInput,
                    "Must be 0 or greater",
                    &["season"],
                )));
            }
            match queue_season_search(&lib.state, id, season).await {
                Ok(_) => Ok(SearchPayload {
                    queued: true,
                    user_errors: Vec::new(),
                }),
                Err(_) => Err(queue_failure()),
            }
        };
        run.await.map_err(non_null)
    }

    /// Queue a search for one episode
    async fn search_episode(&self, ctx: &Context<'_>, id: ID) -> Result<SearchPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::Search)?;
            let Some(id) = cast_uuid(&id) else {
                return Ok(not_queued(UserError::invalid_id(&["id"])));
            };
            let library = lib.library();
            if library.episode_show(id).await.map_err(internal)?.is_none() {
                return Ok(not_queued(UserError::not_found("episode", &["id"])));
            }
            match queue_episode_search(&lib.state, id).await {
                Ok(_) => Ok(SearchPayload {
                    queued: true,
                    user_errors: Vec::new(),
                }),
                Err(_) => Err(queue_failure()),
            }
        };
        run.await.map_err(non_null)
    }

    /// Stop a download and remove it from its client and the queue
    async fn cancel_download(&self, ctx: &Context<'_>, id: ID) -> Result<RemoveDownloadPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageDownloads)?;
            let Some(id) = cast_uuid(&id) else {
                return Ok(not_removed_download(UserError::invalid_id(&["id"])));
            };
            let service = Downloads::from_state(&lib.state);
            let Some(download) = service.get_download(id).await.map_err(internal)? else {
                return Ok(not_removed_download(UserError::not_found(
                    "download",
                    &["id"],
                )));
            };
            let (actor_type, actor_id) = actor_opts(lib);
            match service
                .cancel_download(download, false, actor_type, &actor_id)
                .await
            {
                Ok(_) => Ok(removed_download(id)),
                Err(error) => {
                    tracing::warn!(%error, "Library API cancelDownload failed");
                    Ok(not_removed_download(UserError::new(
                        UserErrorCode::ClientUnavailable,
                        "The download client could not remove it",
                        &["id"],
                    )))
                }
            }
        };
        run.await.map_err(non_null)
    }

    /// Remove a download, blocklist its release, and search again
    async fn reject_release(
        &self,
        ctx: &Context<'_>,
        id: ID,
        #[graphql(desc = "Days to blocklist the release. Defaults to the configured period.")]
        blocklist_days: Option<i32>,
    ) -> Result<RemoveDownloadPayload> {
        let lib = LibCtx::of(ctx);
        let run = async {
            lib.authorize(Action::ManageDownloads)?;
            if let Some(days) = blocklist_days
                && days < 1
            {
                return Ok(not_removed_download(UserError::new(
                    UserErrorCode::InvalidInput,
                    "Must be at least 1",
                    &["blocklistDays"],
                )));
            }
            let Some(id) = cast_uuid(&id) else {
                return Ok(not_removed_download(UserError::invalid_id(&["id"])));
            };
            let service = Downloads::from_state(&lib.state);
            let Some(download) = service.get_download(id).await.map_err(internal)? else {
                return Ok(not_removed_download(UserError::not_found(
                    "download",
                    &["id"],
                )));
            };
            let (actor_type, actor_id) = actor_opts(lib);
            match service
                .reject_release(
                    download,
                    "rejected_by_user",
                    blocklist_days.map(i64::from),
                    actor_type,
                    &actor_id,
                )
                .await
            {
                Ok(()) => Ok(removed_download(id)),
                Err(error) => {
                    tracing::warn!(%error, "Library API rejectRelease failed");
                    Err(Error::new("Could not reject the release"))
                }
            }
        };
        run.await.map_err(non_null)
    }
}

fn content_rating_for(input: &AddMediaInput) -> Option<String> {
    let raw = input.metadata_json.as_deref()?;
    let value: Value = serde_json::from_str(raw).ok()?;
    value
        .get("content_rating")
        .and_then(Value::as_str)
        .filter(|rating| !rating.trim().is_empty())
        .map(str::to_owned)
}

fn not_a_show(field: &[&str]) -> UserError {
    UserError::new(
        UserErrorCode::InvalidInput,
        "Only TV shows have seasons and episodes",
        field,
    )
}
