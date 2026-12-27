//! Root mutation fields (`MydiaWeb.LibrarySchema.MutationTypes` and
//! resolvers). Monitoring mutations call the `library` edits the media page's
//! own toggle calls; adding, removing, searching and download control call
//! the library, metadata, indexers and downloads service APIs.

use async_graphql::{Context, Error, ID, Object, Result};
use mydia_downloads::Downloads;
use mydia_library::LibraryError;
use mydia_library::edits::MonitoringPreset;
use uuid::Uuid;

use super::types::{
    AddMediaPayload, AddMovieInput, AddTvShowInput, Episode, EpisodeMonitoringPreset,
    EpisodePayload, MediaItemPayload, RemoveDownloadPayload, RemoveMediaItemInput,
    RemoveMediaItemPayload, SearchPayload, UserError, UserErrorCode,
};
use super::{Action, LibCtx, internal, non_null};
use crate::add::{
    AddErrorCode, AddMovieRequest, AddOutcome, AddTvShowRequest, AddUserError, cast_uuid,
};
use crate::search::{queue_episode_search, queue_media_search, queue_season_search};

/// `Mydia.LibraryApi.Principal.actor_opts/1`: a database key acts as its
/// owner; the environment key acts as `system`/`library_api_key`.
fn actor_opts(lib: &LibCtx) -> (&'static str, String) {
    crate::add::actor_for(&lib.principal)
}

/// `UserError` from the shared add flow: camelize the argument path to the
/// GraphQL schema's spelling and map the code enum.
fn graphql_user_errors(errors: Vec<AddUserError>) -> Vec<UserError> {
    errors
        .into_iter()
        .map(|error| {
            let path: Vec<String> = error.field.iter().map(|f| camelize(f)).collect();
            let fields: Vec<&str> = path.iter().map(String::as_str).collect();
            let code = match error.code {
                AddErrorCode::AlreadyInLibrary => UserErrorCode::AlreadyInLibrary,
                AddErrorCode::MetadataUnavailable => UserErrorCode::MetadataUnavailable,
                AddErrorCode::InvalidInput => UserErrorCode::InvalidInput,
                AddErrorCode::NotFound => UserErrorCode::NotFound,
            };
            UserError::new(code, error.message, &fields)
        })
        .collect()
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

/// An item id argument: malformed, naming nothing, or the item's type.
async fn load_item(
    lib: &LibCtx,
    id: &str,
    field: &[&str],
) -> Result<Result<(Uuid, bool), UserError>> {
    let Some(id) = cast_uuid(id) else {
        return Ok(Err(UserError::invalid_id(field)));
    };
    let items = lib
        .library()
        .api_items_as_stored(&[id])
        .await
        .map_err(internal)?;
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
            let request = AddMovieRequest {
                tmdb_id: input.tmdb_id,
                quality_profile_id: input.quality_profile_id.map(|id| id.0),
                library_path_id: input.library_path_id.map(|id| id.0),
                monitored: input.monitored.explicit(),
                search_now: input.search_now.explicit(),
            };
            match crate::add::add_movie(&lib.state, &lib.principal, request).await {
                Err(error) => Err(internal(error)),
                Ok(AddOutcome::Created(id)) => created_payload(lib, id).await,
                Ok(AddOutcome::AlreadyInLibrary(id)) => already_payload(lib, id).await,
                Ok(AddOutcome::Failed(errors)) => Ok(add_failure(graphql_user_errors(errors))),
                // Unreachable for the admins this API admits.
                Ok(AddOutcome::Restricted) => Err(internal(crate::add::RESTRICTED)),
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
            let request = AddTvShowRequest {
                tvdb_id: input.tvdb_id,
                tmdb_id: input.tmdb_id,
                quality_profile_id: input.quality_profile_id.map(|id| id.0),
                library_path_id: input.library_path_id.map(|id| id.0),
                monitored: input.monitored.explicit(),
                season_monitoring: input
                    .season_monitoring
                    .explicit()
                    .map(|preset| preset.as_str().to_owned()),
                search_now: input.search_now.explicit(),
                episodes_inline: false,
            };
            match crate::add::add_tv_show(&lib.state, &lib.principal, request).await {
                Err(error) => Err(internal(error)),
                Ok(AddOutcome::Created(id)) => created_payload(lib, id).await,
                Ok(AddOutcome::AlreadyInLibrary(id)) => already_payload(lib, id).await,
                Ok(AddOutcome::Failed(errors)) => Ok(add_failure(graphql_user_errors(errors))),
                // Unreachable for the admins this API admits.
                Ok(AddOutcome::Restricted) => Err(internal(crate::add::RESTRICTED)),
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
            let items = lib
                .library()
                .api_items_as_stored(&[id])
                .await
                .map_err(internal)?;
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

fn not_a_show(field: &[&str]) -> UserError {
    UserError::new(
        UserErrorCode::InvalidInput,
        "Only TV shows have seasons and episodes",
        field,
    )
}
