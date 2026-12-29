//! The add flow shared by the Library GraphQL `addMovie`/`addTvShow`
//! mutations and the cookie-authenticated REST add routes: resolve metadata
//! (`Mydia.Media.Add`), resolve `Media.AddDefaults.resolve/3`, insert through
//! `Library::add_media`, store the derived content rating and queue the
//! add's automatic search the same way the add UI does.
//!
//! Errors that Elixir reports as GraphQL `userErrors` come back here as
//! [`AddUserError`] with `snake_case` field paths; the GraphQL layer camelizes
//! them to the schema's spelling and the REST layer returns them as sent.

use mydia_core::auth::{AuthMethod, Principal};
use mydia_http::AppState;
use mydia_jobs::Jobs;
use mydia_library::add::{AddFieldError, AddMediaError, AddMediaInput, AddMediaOutcome};
use mydia_library::add_defaults::AddDefaultsOptions;
use mydia_library::maintenance::reclassify::classify;
use mydia_library::{Library, LibraryError};
use mydia_metadata::content_rating::min_age;
use mydia_metadata::remote_filter;
use serde_json::Value;
use uuid::Uuid;

use crate::search::queue_media_search;
use crate::writes::{self, AddBase};

/// `Ecto.UUID.cast/1` on a string: the 36-character hyphenated form, any
/// case.
pub(crate) fn cast_uuid(s: &str) -> Option<Uuid> {
    if s.len() != 36 {
        return None;
    }
    Uuid::try_parse(s).ok()
}

/// The Elixir `UserError` codes an add can return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddErrorCode {
    /// The title is already in the library.
    AlreadyInLibrary,
    /// The metadata relay could not provide the title.
    MetadataUnavailable,
    /// An argument cannot be satisfied.
    InvalidInput,
    /// An id names nothing.
    NotFound,
}

impl AddErrorCode {
    /// The GraphQL enum spelling (`UserErrorCode`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyInLibrary => "ALREADY_IN_LIBRARY",
            Self::MetadataUnavailable => "METADATA_UNAVAILABLE",
            Self::InvalidInput => "INVALID_INPUT",
            Self::NotFound => "NOT_FOUND",
        }
    }
}

/// One expected add failure (`MydiaWeb.LibrarySchema.UserError`), with the
/// argument path in the REST request's `snake_case` spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddUserError {
    pub code: AddErrorCode,
    pub message: String,
    /// Path to the argument, e.g. `["input", "quality_profile_id"]`; empty
    /// when no argument caused it.
    pub field: Vec<String>,
}

impl AddUserError {
    #[must_use]
    pub fn new(code: AddErrorCode, message: impl Into<String>, field: &[&str]) -> Self {
        Self {
            code,
            message: message.into(),
            field: field.iter().map(|f| (*f).to_owned()).collect(),
        }
    }

    /// `UserError.cast_id/2`'s refusal.
    fn invalid_id(field: &str) -> Self {
        Self::new(
            AddErrorCode::InvalidInput,
            "Not a valid id",
            &["input", field],
        )
    }

    /// `LibraryWrites.added({:error, {:metadata, _}})`.
    fn metadata_unavailable() -> Self {
        Self::new(
            AddErrorCode::MetadataUnavailable,
            "The metadata relay could not provide this title",
            &[],
        )
    }

    /// `LibraryWrites.added({:error, {:already_in_library, existing}})`.
    pub fn already_in_library(title: &str) -> Self {
        Self::new(
            AddErrorCode::AlreadyInLibrary,
            format!("{title} is already in the library"),
            &[],
        )
    }
}

/// The request fields for adding a movie, already parsed from JSON/GraphQL
/// input. `quality_profile_id`/`library_path_id` stay strings so a malformed
/// id gets Elixir's `INVALID_INPUT` error instead of a transport-level 422.
#[derive(Debug, Clone)]
pub struct AddMovieRequest {
    pub tmdb_id: i32,
    pub quality_profile_id: Option<String>,
    pub library_path_id: Option<String>,
    pub monitored: Option<bool>,
    pub search_now: Option<bool>,
}

/// The request fields for adding a TV show. `tvdb_id` wins when both ids
/// are given.
#[derive(Debug, Clone)]
pub struct AddTvShowRequest {
    pub tvdb_id: Option<i32>,
    pub tmdb_id: Option<i32>,
    pub quality_profile_id: Option<String>,
    pub library_path_id: Option<String>,
    pub monitored: Option<bool>,
    pub season_monitoring: Option<String>,
    pub search_now: Option<bool>,
    /// `Media.create_media_item/3`'s `episodes: :inline`.
    pub episodes_inline: bool,
}

/// Elixir's refusal of a title outside the caller's content restrictions.
pub(crate) const RESTRICTED: &str = "This title is outside what your account is allowed to access.";

/// What an add did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddOutcome {
    /// The item was inserted.
    Created(Uuid),
    /// An item with one of the same provider ids already existed.
    AlreadyInLibrary(Uuid),
    /// The title is outside the caller's content restrictions.
    Restricted,
    /// Expected failures, reported as `userErrors` in the payload.
    Failed(Vec<AddUserError>),
}

/// `Principal.actor_opts/1`: the environment key acts as `system`/
/// `library_api_key`; a database key or signed-in user acts as `user`/<id>.
#[must_use]
pub fn actor_for(principal: &Principal) -> (&'static str, String) {
    if principal.method == AuthMethod::LibraryEnvKey {
        ("system", "library_api_key".to_owned())
    } else {
        ("user", principal.user_id.to_string())
    }
}

/// The user whose `add_*` preferences apply; the environment key has none.
fn user_id_for(principal: &Principal) -> Option<Uuid> {
    (principal.method != AuthMethod::LibraryEnvKey).then_some(principal.user_id)
}

pub(crate) fn jobs(state: &AppState) -> Jobs {
    state.services.get::<Jobs>().map_or_else(
        || Jobs::new(state.db.clone(), state.clock.clone()),
        |jobs| (*jobs).clone(),
    )
}

fn parse_optional_id(value: Option<String>, field: &str) -> Result<Option<Uuid>, AddUserError> {
    match value {
        None => Ok(None),
        Some(raw) => cast_uuid(&raw)
            .map(Some)
            .ok_or_else(|| AddUserError::invalid_id(field)),
    }
}

/// Add and Media take a season-monitoring preset as a string; only the
/// presets `Media.AddDefaults` maps are accepted.
fn normalize_season_monitoring(value: Option<String>) -> Result<Option<String>, AddUserError> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let lowered = raw.to_ascii_lowercase();
    if matches!(
        lowered.as_str(),
        "all" | "future" | "latest" | "first" | "first_episode" | "none"
    ) {
        Ok(Some(lowered))
    } else {
        Err(AddUserError::new(
            AddErrorCode::InvalidInput,
            "season_monitoring is invalid",
            &["input", "season_monitoring"],
        ))
    }
}

fn add_field_errors(errors: Vec<AddFieldError>) -> Vec<AddUserError> {
    errors
        .into_iter()
        .map(|error| {
            AddUserError::new(
                AddErrorCode::InvalidInput,
                format!("{} {}", error.field, error.message),
                &["input", &error.field],
            )
        })
        .collect()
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

/// `Media.ItemWrites.authorize_write/2`: a restricted account may not pull a
/// title it is not allowed to see into the library.
fn may_add(principal: &Principal, input: &AddMediaInput) -> bool {
    if principal.is_admin() || principal.restrictions.is_unrestricted() {
        return true;
    }
    let category = classify(&input.media_type, input.metadata_json.as_deref());
    let age = min_age(content_rating_for(input).as_deref());
    remote_filter::allowed(Some(category), age, &principal.restrictions)
}

/// The answer for a title the library has already. One the caller may not see
/// (its stored category or rating differs from the provider's) is not named.
async fn already_in(
    library: &Library,
    principal: &Principal,
    id: Uuid,
) -> Result<AddOutcome, LibraryError> {
    match library.item_for(principal, id).await {
        Ok(_) => Ok(AddOutcome::AlreadyInLibrary(id)),
        Err(LibraryError::NotFound) => Ok(AddOutcome::Restricted),
        Err(error) => Err(error),
    }
}

/// `id` when it is a library path `media_type` may be filed in.
async fn usable_library_path(
    library: &Library,
    id: Option<Uuid>,
    media_type: &str,
) -> Option<Uuid> {
    let id = id?;
    library
        .library_path_valid(&id.to_string(), media_type)
        .await
        .then_some(id)
}

/// `Media.Add.from_provider/5` for a movie through `add_media`, with the
/// Library GraphQL / Discover add defaults applied.
///
/// `Err` is a library/database failure; expected user errors are
/// [`AddOutcome::Failed`].
pub async fn add_movie(
    state: &AppState,
    principal: &Principal,
    request: AddMovieRequest,
) -> Result<AddOutcome, LibraryError> {
    let library = Library::from_state(state);
    let quality_profile_id =
        match parse_optional_id(request.quality_profile_id, "quality_profile_id") {
            Ok(id) => id,
            Err(error) => return Ok(AddOutcome::Failed(vec![error])),
        };
    let library_path_id = match parse_optional_id(request.library_path_id, "library_path_id") {
        Ok(id) => id,
        Err(error) => return Ok(AddOutcome::Failed(vec![error])),
    };
    // `AddDefaults.resolve_library/3`'s `valid_layer`: an explicit library that
    // does not exist, is disabled or is of the wrong type for this media type
    // is dropped, and the franchise, preference and default layers decide.
    let library_path_id = usable_library_path(&library, library_path_id, "movie").await;
    let defaults = library
        .resolve_add_defaults(
            user_id_for(principal),
            "movie",
            AddDefaultsOptions {
                monitored: request.monitored,
                search_on_add: request.search_now,
                ..AddDefaultsOptions::default()
            },
        )
        .await;
    let (actor_type, actor_id) = actor_for(principal);
    let base = AddBase {
        quality_profile_id: quality_profile_id.or(defaults.quality_profile_id),
        library_path_id,
        monitored: defaults.monitored,
        monitor_new_seasons: None,
        actor_type: actor_type.to_owned(),
        actor_id,
    };
    let Ok(mut resolved) = writes::resolve_movie(state, request.tmdb_id, &base).await else {
        return Ok(AddOutcome::Failed(vec![
            AddUserError::metadata_unavailable(),
        ]));
    };
    if resolved.library_path_id.is_none() {
        resolved.library_path_id = defaults
            .library_path_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
    }
    if !may_add(principal, &resolved) {
        return Ok(AddOutcome::Restricted);
    }
    let rating = content_rating_for(&resolved);
    let search_now = defaults.search_on_add;
    match library.add_media(resolved).await {
        Ok(AddMediaOutcome::Created(id)) => {
            store_content_rating(&library, id, rating.as_deref(), "add_movie").await;
            if search_now && let Err(error) = queue_media_search(state, id, false, false).await {
                tracing::warn!(
                    media_item_id = %id,
                    %error,
                    "addMovie failed to queue the search on add"
                );
            }
            Ok(AddOutcome::Created(id))
        }
        Ok(AddMediaOutcome::AlreadyInLibrary(id)) => already_in(&library, principal, id).await,
        Err(AddMediaError::Validation(errors)) => Ok(AddOutcome::Failed(add_field_errors(errors))),
        Err(AddMediaError::Library(error)) => Err(error),
    }
}

/// `Media.Add.from_provider/5` for a TV show (TVDB wins over TMDB) through
/// `add_media`, with the Library GraphQL / Discover add defaults applied.
pub async fn add_tv_show(
    state: &AppState,
    principal: &Principal,
    request: AddTvShowRequest,
) -> Result<AddOutcome, LibraryError> {
    if request.tvdb_id.is_none() && request.tmdb_id.is_none() {
        return Ok(AddOutcome::Failed(vec![AddUserError::new(
            AddErrorCode::InvalidInput,
            "Give tvdbId or tmdbId",
            &["input"],
        )]));
    }
    let library = Library::from_state(state);
    let quality_profile_id =
        match parse_optional_id(request.quality_profile_id, "quality_profile_id") {
            Ok(id) => id,
            Err(error) => return Ok(AddOutcome::Failed(vec![error])),
        };
    let library_path_id = match parse_optional_id(request.library_path_id, "library_path_id") {
        Ok(id) => id,
        Err(error) => return Ok(AddOutcome::Failed(vec![error])),
    };
    // `AddDefaults.resolve_library/3`'s `valid_layer`: an explicit library that
    // does not exist, is disabled or is of the wrong type for this media type
    // is dropped, and the franchise, preference and default layers decide.
    let library_path_id = usable_library_path(&library, library_path_id, "tv_show").await;
    let season_monitoring = match normalize_season_monitoring(request.season_monitoring) {
        Ok(mode) => mode,
        Err(error) => return Ok(AddOutcome::Failed(vec![error])),
    };
    let defaults = library
        .resolve_add_defaults(
            user_id_for(principal),
            "tv_show",
            AddDefaultsOptions {
                monitored: request.monitored,
                season_monitoring,
                search_on_add: request.search_now,
                ..AddDefaultsOptions::default()
            },
        )
        .await;
    let (actor_type, actor_id) = actor_for(principal);
    let mut base = AddBase {
        quality_profile_id,
        library_path_id,
        monitored: defaults.monitored,
        monitor_new_seasons: Some(defaults.monitor_new_seasons().to_owned()),
        actor_type: actor_type.to_owned(),
        actor_id,
    };
    base.quality_profile_id = base.quality_profile_id.or(defaults.quality_profile_id);
    base.library_path_id = base.library_path_id.or_else(|| {
        defaults
            .library_path_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
    });
    let Ok(mut resolved) =
        writes::resolve_tv_show(state, request.tvdb_id, request.tmdb_id, &base).await
    else {
        return Ok(AddOutcome::Failed(vec![
            AddUserError::metadata_unavailable(),
        ]));
    };
    if resolved.library_path_id.is_none() {
        resolved.library_path_id = defaults
            .library_path_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
    }
    if !may_add(principal, &resolved) {
        return Ok(AddOutcome::Restricted);
    }
    let rating = content_rating_for(&resolved);
    let search_now = defaults.search_on_add;
    let season_mode = defaults.season_monitoring.clone();
    match library.add_media(resolved).await {
        Ok(AddMediaOutcome::Created(id)) => {
            store_content_rating(&library, id, rating.as_deref(), "add_tv_show").await;
            // An episode fetch that fails here is left to the job, which retries.
            if request.episodes_inline && fetch_episodes(state, &library, id, &season_mode).await {
                if search_now {
                    queue_search_on_add(state, id).await;
                }
                return Ok(AddOutcome::Created(id));
            }
            queue_episode_fetch(state, &library, id, &season_mode, search_now).await;
            Ok(AddOutcome::Created(id))
        }
        Ok(AddMediaOutcome::AlreadyInLibrary(id)) => already_in(&library, principal, id).await,
        Err(AddMediaError::Validation(errors)) => Ok(AddOutcome::Failed(add_field_errors(errors))),
        Err(AddMediaError::Library(error)) => Err(error),
    }
}

/// Queues a new show's episode fetch, or fetches the episodes inline when the
/// job cannot be queued.
async fn queue_episode_fetch(
    state: &AppState,
    library: &Library,
    id: Uuid,
    season_mode: &str,
    search_now: bool,
) {
    let jobs = jobs(state);
    if let Err(error) =
        mydia_metadata::jobs::enqueue_episode_fetch(&jobs, id, Some(season_mode), search_now).await
    {
        tracing::warn!(
            media_item_id = %id,
            %error,
            "addTvShow failed to enqueue EpisodeFetch; fetching episodes inline"
        );
        fetch_episodes(state, library, id, season_mode).await;
        if search_now {
            queue_search_on_add(state, id).await;
        }
    }
}

/// Fetches a new show's episodes now; false when that failed.
async fn fetch_episodes(state: &AppState, library: &Library, id: Uuid, season_mode: &str) -> bool {
    let metadata = mydia_metadata::Metadata::from_state(state);
    match mydia_metadata::jobs::fetch_episodes_inline(&metadata, library, id, season_mode).await {
        Ok(_) => true,
        Err(error) => {
            tracing::warn!(media_item_id = %id, %error, "addTvShow inline episode fetch failed");
            false
        }
    }
}

async fn queue_search_on_add(state: &AppState, id: Uuid) {
    if let Err(error) = queue_media_search(state, id, true, false).await {
        tracing::warn!(media_item_id = %id, %error, "addTvShow failed to queue the search on add");
    }
}

async fn store_content_rating(library: &Library, id: Uuid, rating: Option<&str>, caller: &str) {
    let Some(rating) = rating else {
        return;
    };
    if let Err(error) = library
        .set_content_rating(id, rating, min_age(Some(rating)))
        .await
    {
        tracing::warn!(
            media_item_id = %id,
            %error,
            "{caller} could not store the content rating"
        );
    }
}
