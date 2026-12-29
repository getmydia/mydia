//! REST under `/api/v1/library`: the movies/TV listing, the sidebar counts
//! and the detail page for any signed-in user, restricted to what they may
//! see, and the monitoring and category edits for users who may edit media.
//! Thin: everything goes through [`Library`]. Filter values are parsed like
//! Elixir's `ListingParams.parse/2`: anything unrecognised is its default.
//! A malformed or hidden id is 404, like a missing one. Edit routes take
//! [`EditorUser`], so guests and readonly users get Elixir's 403 body; the
//! service checks again. The calendar, its missing list and the home
//! widgets are here too; the iCal feed is a browser route
//! ([`browser_routes`]) authenticated by its token alone.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::NaiveDate;
use mydia_config::ServerConfig;
use mydia_core::error::ErrorKind;
use mydia_db::types::DbUuid;
use mydia_http::auth::{AdminUser, AtLeast, AuthFailure, Authenticator, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState, ClientIp, public_origin, request_origin};
use sea_orm::EntityTrait as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::entities::{episodes, media_files};

use crate::calendar::{
    CalendarEntry, CalendarKind, CalendarMissing, CalendarStatus, EntryType, MAX_RANGE_DAYS,
};
use crate::home::{Home, HomeStats, LatestEpisode, RecentlyAdded};
use crate::storage_summary::{Storage, StorageBreakdown, StorageCapacity};

use crate::detail::{
    AudioTrack, CastMember, CrewMember, EpisodeDetail, MediaDetail, MediaFileView, Season, Video,
};
use crate::edits::{DownloadSettings, ItemChanges, MonitoringPreset, NewSeasons};
use crate::item_settings::{Choice, ItemOptions, SearchStart, TargetLibrary, TargetReason};
use crate::listing::{
    Availability, EpisodeCount, LibraryCounts, LibraryRow, ListingPage, ListingQuery, MediaKind,
    Quality, ShowStatus, SortKey, Status,
};
use crate::maintenance::ReclassifySummary;
use crate::maintenance::organizer::OrganizeOpts;
use crate::maintenance::renamer::{self, ConflictReason, RenameError, RenamePreview};
use crate::maintenance::sidecars::{self, SidecarError};
use crate::{Library, LibraryError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items", get(items))
        .route("/counts", get(counts))
        .route("/items/batch/monitored", post(batch_monitored))
        .route("/items/batch/edit", post(batch_edit))
        .route("/items/batch/reclassify", post(batch_reclassify))
        .route(
            "/items/{id}",
            get(item).patch(update_item).delete(delete_item),
        )
        .route("/items/{id}/options", get(item_options))
        .route("/items/{id}/delete-preview", get(delete_preview))
        .route("/files/{id}", delete(delete_file))
        .route("/items/{id}/category/reset", post(reset_category))
        .route(
            "/items/{id}/seasons/{season}/monitoring",
            post(season_monitoring),
        )
        .route("/items/{id}/episode-monitoring", post(episode_monitoring))
        .route("/episodes/{id}", patch(update_episode))
        .route("/calendar", get(calendar))
        .route("/calendar/missing", get(calendar_missing))
        .route("/home", get(home))
        .route("/unrated/count", get(count_unrated))
        .route("/storage", get(storage))
        .route("/upgrades/health", get(upgrade_health))
        .route("/scan", post(trigger_scan))
        .route("/paths/{id}/reorganize", post(reorganize_path))
        .route("/paths/{id}/reorganize/preview", get(preview_reorganize))
        .route("/paths/{id}/rename", post(rename_path))
        .route("/paths/{id}/rename/preview", get(preview_rename))
        .route(
            "/paths/{id}/sidecar-cleanup",
            // The confirmed preview comes back as a list of paths.
            post(sidecar_cleanup_path).layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/paths/{id}/sidecar-cleanup/preview",
            get(preview_sidecar_cleanup),
        )
        .route("/paths/{id}/reclassify", post(reclassify_path))
        .merge(crate::duplicates::api::routes())
}

/// Routes outside `/api`: the iCal feed, poster-candidate thumbnails and
/// hosted posters.
pub(crate) fn browser_routes() -> Router<AppState> {
    Router::new()
        .route("/calendar/feed/{token}", get(calendar_feed))
        .route(
            "/media/{id}/poster-candidates/{library_path_id}/{*path}",
            get(poster_candidate),
        )
        .route(
            "/generated/posters/{name}",
            get(crate::posters::api::hosted_poster),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        items,
        counts,
        item,
        item_options,
        update_item,
        delete_item,
        delete_preview,
        delete_file,
        reset_category,
        update_episode,
        season_monitoring,
        episode_monitoring,
        batch_monitored,
        batch_edit,
        batch_reclassify,
        calendar,
        calendar_missing,
        home,
        storage,
        upgrade_health,
        count_unrated,
        trigger_scan,
        reorganize_path,
        preview_reorganize,
        rename_path,
        preview_rename,
        sidecar_cleanup_path,
        preview_sidecar_cleanup,
        reclassify_path
    ),
    components(schemas(
        MediaDetail,
        CastMember,
        CrewMember,
        Video,
        MediaFileView,
        AudioTrack,
        TargetLibrary,
        TargetReason,
        SearchStart,
        ItemOptions,
        Choice,
        Season,
        EpisodeDetail,
        NewSeasons,
        MonitoringPreset,
        ItemPatch,
        MonitoredBody,
        PresetBody,
        BatchMonitoredBody,
        BatchEditBody,
        BatchReclassifyBody,
        ReclassifySummary,
        DeleteItemResponse,
        crate::delete::DeletePreview,
        crate::delete::KeptPreview,
        crate::delete::FolderContent,
        KeptFolder,
        DeleteFileResponse,
        Updated,
        ListingPage,
        LibraryRow,
        Availability,
        Status,
        EpisodeCount,
        ShowStatus,
        MediaKind,
        Quality,
        SortKey,
        LibraryCounts,
        CalendarEntry,
        CalendarKind,
        CalendarStatus,
        CalendarMissing,
        EntryType,
        Home,
        HomeStats,
        Storage,
        StorageBreakdown,
        StorageCapacity,
        RecentlyAdded,
        LatestEpisode,
        ScanRequest,
        SidecarCleanupRequest,
        JobEnqueued
    )),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

/// The library service for a request, publishing on the app's bus, with
/// the `downloads` hook when one is registered.
pub(crate) fn library(state: &AppState) -> Library {
    Library::from_state(state)
}

/// Listing query parameters, with Elixir's URL names.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ItemsParams {
    /// `movie` or `tv_show`.
    #[serde(rename = "type")]
    kind: MediaKind,
    /// Search over title, original title, alternative titles and year, then
    /// the overview.
    q: Option<String>,
    /// `true` also lists what the caller's sections keep out of the Movies
    /// and TV pages, for searches over the whole library.
    #[param(value_type = Option<bool>)]
    include_claimed: Option<String>,
    /// Library path id: items with files there, plus file-less items
    /// targeting it.
    library: Option<String>,
    /// Availability state.
    #[param(value_type = Option<Status>)]
    progress: Option<String>,
    /// `true` or `false`.
    #[param(value_type = Option<bool>)]
    monitored: Option<String>,
    /// Resolution, matched by height.
    #[param(value_type = Option<Quality>)]
    quality: Option<String>,
    /// Sort key (default `title_asc`).
    #[param(value_type = Option<SortKey>)]
    sort: Option<String>,
    /// Rows to skip (default 0).
    offset: Option<usize>,
    /// Rows to return, 1 to 1000 (default 50).
    limit: Option<usize>,
}

impl ItemsParams {
    fn into_query(self) -> ListingQuery {
        let mut q = ListingQuery::new(self.kind);
        q.q = self.q.unwrap_or_default();
        q.include_claimed = self.include_claimed.as_deref() == Some("true");
        q.library_path_id = self.library.and_then(|l| Uuid::parse_str(&l).ok());
        q.progress = self.progress.as_deref().and_then(Status::parse_filter);
        q.monitored = match self.monitored.as_deref() {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        };
        q.quality = self.quality.as_deref().and_then(Quality::parse);
        q.sort = self
            .sort
            .as_deref()
            .map_or(SortKey::TitleAsc, SortKey::parse_or_default);
        q.offset = self.offset.unwrap_or(0);
        q.limit = self.limit.unwrap_or(ListingQuery::DEFAULT_LIMIT);
        q
    }
}

/// One page of movies or TV shows the caller may see, with availability,
/// resolutions, size and episode counts, plus figures over every match.
#[utoipa::path(
    get,
    path = "/items",
    operation_id = "library_list_items",
    tag = "library",
    params(ItemsParams),
    responses(
        (status = 200, description = "Listing page", body = ListingPage),
        (status = 400, description = "Missing or invalid `type`"),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<ItemsParams>,
) -> Result<Json<ListingPage>, ApiError> {
    Ok(Json(
        library(&state).listing(&p, params.into_query()).await?,
    ))
}

/// Movies and TV shows the caller may see (sidebar counts).
#[utoipa::path(
    get,
    path = "/counts",
    operation_id = "library_get_counts",
    tag = "library",
    responses(
        (status = 200, description = "Counts", body = LibraryCounts),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn counts(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<LibraryCounts>, ApiError> {
    Ok(Json(library(&state).counts(&p).await?))
}

/// A path id; a malformed one is not found.
pub(crate) fn parse_id(id: &str) -> Result<Uuid, LibraryError> {
    Uuid::parse_str(id).map_err(|_| LibraryError::NotFound)
}

/// Item fields to change; absent ones stay.
#[expect(
    clippy::option_option,
    reason = "tri-state fields: omitted, null, value"
)]
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryItemPatch)]
pub(crate) struct ItemPatch {
    monitored: Option<bool>,
    monitor_new_seasons: Option<NewSeasons>,
    /// One of `movie`, `anime_movie`, `cartoon_movie`, `tv_show`,
    /// `anime_series`, `cartoon_series`; marks the category as set by hand.
    category: Option<String>,
    /// With `category`: lock it against automatic reclassification. Default `true`.
    category_override: Option<bool>,
    /// `null` follows the default profile.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    quality_profile_id: Option<Option<Uuid>>,
    /// The library for future downloads; `null` picks one automatically.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<Uuid>)]
    library_path_id: Option<Option<Uuid>>,
    /// `announced`, `in_cinemas` or `released`; `null` follows the server.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    minimum_availability: Option<Option<String>>,
    /// `original` or a language code; `null` follows the server.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    download_audio_language: Option<Option<String>>,
}

/// A field that is present, `null` included, as `Some`.
#[expect(
    clippy::option_option,
    reason = "tri-state field: omitted, null, value"
)]
fn present<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryMonitoredBody)]
pub(crate) struct MonitoredBody {
    monitored: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryPresetBody)]
pub(crate) struct PresetBody {
    preset: MonitoringPreset,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryBatchMonitoredBody)]
pub(crate) struct BatchMonitoredBody {
    ids: Vec<Uuid>,
    monitored: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryBatchEditBody)]
pub(crate) struct BatchEditBody {
    ids: Vec<Uuid>,
    monitored: Option<bool>,
    quality_profile_id: Option<Uuid>,
    /// Applied to the shows among the items; movies are left alone.
    episode_monitoring: Option<MonitoringPreset>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryBatchReclassifyBody)]
pub(crate) struct BatchReclassifyBody {
    ids: Vec<Uuid>,
}

/// How many rows an edit wrote.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryUpdated)]
pub(crate) struct Updated {
    updated: u64,
}

/// A movie or show with its metadata, files and (shows) seasons.
#[utoipa::path(
    get,
    path = "/items/{id}",
    operation_id = "library_get_item",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The item", body = MediaDetail),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn item(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<MediaDetail>, ApiError> {
    Ok(Json(library(&state).detail(&p, parse_id(&id)?).await?))
}

/// What the detail page's pickers offer for an item.
#[utoipa::path(
    get,
    path = "/items/{id}/options",
    operation_id = "library_get_item_options",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The choices", body = ItemOptions),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn item_options(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<ItemOptions>, ApiError> {
    Ok(Json(
        library(&state).item_options(&p, parse_id(&id)?).await?,
    ))
}

/// Changes an item's monitoring, category or download settings in one write;
/// returns the item.
#[utoipa::path(
    patch,
    path = "/items/{id}",
    operation_id = "library_update_item",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = ItemPatch,
    responses(
        (status = 200, description = "The item, changed", body = MediaDetail),
        (status = 204, description = "Changed, and now hidden from the caller (a restricted editor moved it to a category they cannot see, as Elixir allows)"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Not a valid category, profile, library, search start or language")
    )
)]
pub(crate) async fn update_item(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(patch): Json<ItemPatch>,
) -> Result<Response, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.update_item_live(
        &p,
        id,
        ItemChanges {
            monitored: patch.monitored,
            monitor_new_seasons: patch.monitor_new_seasons,
            category: patch.category,
            category_override: patch.category_override,
            settings: DownloadSettings {
                quality_profile_id: patch.quality_profile_id,
                library_path_id: patch.library_path_id,
                minimum_availability: patch.minimum_availability,
                download_audio_language: patch.download_audio_language,
            },
        },
    )
    .await?;
    match lib.detail(&p, id).await {
        Ok(detail) => Ok(Json(detail).into_response()),
        Err(LibraryError::NotFound) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteItemParams {
    /// Also delete the item's files and empty folders (`delete_files: true`).
    delete_files: Option<bool>,
}

/// What deleting an item did on disk (`Mydia.Media.DiskRemoval`), the input of
/// the SPA's `DiskRemovalFlash` texts.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryDeleteItemResponse)]
pub(crate) struct DeleteItemResponse {
    /// Files removed from disk.
    files_deleted: u64,
    /// Files that could not be removed from disk (`files_failed`).
    files_failed: u64,
    /// Folders removed with the item.
    folders_removed: Vec<String>,
    /// Folders left in place (`folders_kept`).
    folders_kept: Vec<KeptFolder>,
}

/// A folder `DiskRemoval` kept, and why.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryKeptFolder)]
pub(crate) struct KeptFolder {
    path: String,
    /// `blocked` (it holds other media) or `error` (removing it failed).
    reason: String,
    /// The POSIX reason when `reason` is `error` (`eacces`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl From<crate::delete::DeleteMediaItemResult> for DeleteItemResponse {
    fn from(result: crate::delete::DeleteMediaItemResult) -> Self {
        let folders_kept = result
            .folders_kept
            .into_iter()
            .map(|path| {
                let error = result
                    .folder_errors
                    .iter()
                    .find(|(failed, _)| *failed == path)
                    .map(|(_, reason)| reason.clone());
                KeptFolder {
                    path,
                    reason: if error.is_some() { "error" } else { "blocked" }.to_owned(),
                    error,
                }
            })
            .collect();
        Self {
            files_deleted: result.files_deleted as u64,
            files_failed: u64::try_from(result.files_failed).unwrap_or(0),
            folders_removed: result.folders_removed,
            folders_kept,
        }
    }
}

/// What deleting an item from disk would remove and keep, for the delete
/// dialog (`Mydia.Media.preview_disk_removal/1`).
#[utoipa::path(
    get,
    path = "/items/{id}/delete-preview",
    operation_id = "library_get_delete_preview",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "What would go and what would stay", body = crate::delete::DeletePreview),
        (status = 403, description = "May not delete media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn delete_preview(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<crate::delete::DeletePreview>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.visible_item(&p, id).await?;
    Ok(Json(lib.preview_disk_removal(id).await?))
}

/// Deletes a media item and, with `delete_files`, its files and empty folders
/// (`Mydia.Media.delete_media_item/3` from `MediaLive.Show`/`MediaLive.Index`).
/// The body is the disk-removal outcome the SPA words its flash from.
#[utoipa::path(
    delete,
    path = "/items/{id}",
    operation_id = "library_delete_item",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media item id"),
        DeleteItemParams
    ),
    responses(
        (status = 200, description = "Deleted; what was removed from disk", body = DeleteItemResponse),
        (status = 403, description = "May not delete media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn delete_item(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Query(params): Query<DeleteItemParams>,
) -> Result<Json<DeleteItemResponse>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.visible_item(&p, id).await?;
    let delete_files = params.delete_files.unwrap_or(false);
    let removal = lib
        .delete_media_item(id, delete_files, "system", "media_context")
        .await?;
    Ok(Json(removal.into()))
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteFileParams {
    /// `trash` (default), `permanent` or `library_only`
    /// (`media_live/show/file_events.ex`'s `file_delete_mode`).
    mode: Option<String>,
}

/// The outcome of a file delete.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryDeleteFileResponse)]
pub(crate) struct DeleteFileResponse {
    /// `{:ok, _, :file_delete_failed}`: the row went but the file on disk
    /// could not be deleted (permanent mode only).
    file_delete_failed: bool,
}

/// Deletes one media file: moves it to the trash, removes the row and its
/// bytes, or removes only the row (`MediaLive.Show` file delete modal).
#[utoipa::path(
    delete,
    path = "/files/{id}",
    operation_id = "library_delete_file",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media file id"),
        DeleteFileParams
    ),
    responses(
        (status = 200, description = "Deleted; whether the bytes could not be removed", body = DeleteFileResponse),
        (status = 403, description = "May not delete media"),
        (status = 404, description = "No such file, or hidden from the caller"),
        (status = 409, description = "The bytes could not be moved to the trash")
    )
)]
pub(crate) async fn delete_file(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Query(params): Query<DeleteFileParams>,
) -> Result<Json<DeleteFileResponse>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    let row = media_files::Entity::find_by_id(DbUuid(id))
        .one(lib.db.conn())
        .await
        .map_err(LibraryError::from)?
        .ok_or_else(|| ApiError::not_found("Media file not found"))?;
    let owner = if let Some(item_id) = row.media_item_id {
        Some(item_id.0)
    } else if let Some(episode_id) = row.episode_id {
        episodes::Entity::find_by_id(episode_id)
            .one(lib.db.conn())
            .await
            .map_err(LibraryError::from)?
            .map(|episode| episode.media_item_id.0)
    } else {
        None
    };
    let Some(owner) = owner else {
        return Err(ApiError::not_found("Media file not found"));
    };
    lib.visible_item(&p, owner).await?;
    let file_delete_failed = match params.mode.as_deref() {
        Some("permanent") => lib.delete_media_file(id, true).await?.file_delete_failed,
        Some("library_only") => lib.delete_media_file(id, false).await?.file_delete_failed,
        // Elixir's `toggle_file_delete_mode` falls back to trash for a
        // missing or unrecognised mode.
        _ => {
            lib.trash_media_file(id, Some(crate::trash::TrashReason::Manual), true)
                .await?;
            false
        }
    };
    Ok(Json(DeleteFileResponse { file_delete_failed }))
}

/// Hands the category back to automatic classification; returns the item.
#[utoipa::path(
    post,
    path = "/items/{id}/category/reset",
    operation_id = "library_reset_item_category",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The item", body = MediaDetail),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn reset_category(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<MediaDetail>, ApiError> {
    let id = parse_id(&id)?;
    let lib = library(&state);
    lib.reset_category(&p, id).await?;
    Ok(Json(lib.detail(&p, id).await?))
}

/// Monitors or unmonitors one episode.
#[utoipa::path(
    patch,
    path = "/episodes/{id}",
    operation_id = "library_update_episode",
    tag = "library",
    params(("id" = String, Path, description = "Episode id")),
    request_body = MonitoredBody,
    responses(
        (status = 204, description = "Changed"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such episode, or its show is hidden from the caller")
    )
)]
pub(crate) async fn update_episode(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<MonitoredBody>,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .set_episode_monitored(&p, parse_id(&id)?, body.monitored)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Monitors or unmonitors every episode of a season.
#[utoipa::path(
    post,
    path = "/items/{id}/seasons/{season}/monitoring",
    operation_id = "library_set_season_monitoring",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media item id"),
        ("season" = i32, Path, description = "Season number")
    ),
    request_body = MonitoredBody,
    responses(
        (status = 200, description = "Episodes written", body = Updated),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn season_monitoring(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path((id, season)): Path<(String, i32)>,
    Json(body): Json<MonitoredBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .set_season_monitored(&p, parse_id(&id)?, season, body.monitored)
        .await?;
    Ok(Json(Updated { updated }))
}

/// Rewrites every episode's monitoring from a preset (TV shows).
#[utoipa::path(
    post,
    path = "/items/{id}/episode-monitoring",
    operation_id = "library_apply_episode_monitoring",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = PresetBody,
    responses(
        (status = 200, description = "Episodes written", body = Updated),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "Not a TV show")
    )
)]
pub(crate) async fn episode_monitoring(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<PresetBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .apply_episode_monitoring(&p, parse_id(&id)?, body.preset)
        .await?;
    Ok(Json(Updated { updated }))
}

/// Monitors or unmonitors several items; ones the caller may not see are
/// skipped.
#[utoipa::path(
    post,
    path = "/items/batch/monitored",
    operation_id = "library_set_items_monitored",
    tag = "library",
    request_body = BatchMonitoredBody,
    responses(
        (status = 200, description = "Items written", body = Updated),
        (status = 403, description = "May not edit media")
    )
)]
pub(crate) async fn batch_monitored(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<BatchMonitoredBody>,
) -> Result<Json<Updated>, ApiError> {
    let updated = library(&state)
        .set_items_monitored(&p, &body.ids, body.monitored)
        .await?;
    Ok(Json(Updated { updated }))
}

/// Sets `monitored` and/or `quality_profile_id` on several items
/// (`BulkWrites.update_media_items_batch/4`), and applies an episode
/// monitoring preset to the shows among them, skipping items the caller may
/// not see.
#[utoipa::path(
    post,
    path = "/items/batch/edit",
    operation_id = "library_batch_edit_items",
    tag = "library",
    request_body = BatchEditBody,
    responses(
        (status = 200, description = "Items written", body = Updated),
        (status = 403, description = "May not edit media"),
        (status = 422, description = "The quality profile does not exist")
    )
)]
pub(crate) async fn batch_edit(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<BatchEditBody>,
) -> Result<Json<Updated>, ApiError> {
    let library = library(&state);
    let mut updated = library
        .update_items_batch(&p, &body.ids, body.monitored, body.quality_profile_id)
        .await?;
    if let Some(preset) = body.episode_monitoring {
        let shows = library
            .apply_episode_monitoring_batch(&p, &body.ids, preset)
            .await?;
        updated = updated.max(shows);
    }
    Ok(Json(Updated { updated }))
}

/// Reclassifies several items from their metadata (`ReclassifyFlash`'s
/// action), skipping hidden items the caller may not see.
#[utoipa::path(
    post,
    path = "/items/batch/reclassify",
    operation_id = "library_reclassify_items",
    tag = "library",
    request_body = BatchReclassifyBody,
    responses(
        (status = 200, description = "Reclassification summary", body = ReclassifySummary),
        (status = 403, description = "May not edit media")
    )
)]
pub(crate) async fn batch_reclassify(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<BatchReclassifyBody>,
) -> Result<Json<ReclassifySummary>, ApiError> {
    let summary = library(&state).reclassify_items(&p, &body.ids).await?;
    Ok(Json(summary))
}

/// Calendar query parameters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CalendarParams {
    /// First day, `YYYY-MM-DD`.
    #[param(value_type = String, format = Date)]
    from: Option<String>,
    /// Last day, `YYYY-MM-DD`, at most 62 days after `from`.
    #[param(value_type = String, format = Date)]
    to: Option<String>,
    /// `all` (default), `movie` or `tv_show`.
    #[serde(rename = "type")]
    #[param(value_type = Option<CalendarKind>)]
    kind: Option<String>,
    /// `true`: only monitored episodes of monitored shows, and monitored
    /// movies.
    #[param(value_type = Option<bool>)]
    monitored: Option<String>,
}

fn parse_date(name: &str, value: Option<&str>) -> Result<NaiveDate, LibraryError> {
    value
        .and_then(|v| NaiveDate::parse_from_str(v, "%Y-%m-%d").ok())
        .ok_or_else(|| LibraryError::Invalid(format!("`{name}` must be a date (YYYY-MM-DD)")))
}

/// Episodes and movies dated from `from` through `to` that the caller may
/// see, by date, title, season and episode.
#[utoipa::path(
    get,
    path = "/calendar",
    operation_id = "library_list_calendar",
    tag = "library",
    params(CalendarParams),
    responses(
        (status = 200, description = "Calendar entries", body = Vec<CalendarEntry>),
        (status = 401, description = "Not signed in"),
        (status = 422, description = "Missing or invalid dates, or a range over 62 days")
    )
)]
pub(crate) async fn calendar(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<CalendarParams>,
) -> Result<Json<Vec<CalendarEntry>>, ApiError> {
    let from = parse_date("from", params.from.as_deref())?;
    let to = parse_date("to", params.to.as_deref())?;
    let days = (to - from).num_days();
    if !(0..=MAX_RANGE_DAYS).contains(&days) {
        return Err(LibraryError::Invalid(format!(
            "`to` must be on or after `from` and at most {MAX_RANGE_DAYS} days later"
        ))
        .into());
    }
    let kind = params
        .kind
        .as_deref()
        .and_then(CalendarKind::parse)
        .unwrap_or_default();
    let monitored = params.monitored.as_deref() == Some("true");
    Ok(Json(
        library(&state)
            .calendar(&p, from, to, kind, monitored)
            .await?,
    ))
}

/// Monitored entries that aired in the last 30 days and are still missing,
/// oldest first (at most 200). Empty for callers who may not edit media.
#[utoipa::path(
    get,
    path = "/calendar/missing",
    operation_id = "library_list_calendar_missing",
    tag = "library",
    responses(
        (status = 200, description = "Missing entries", body = CalendarMissing),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn calendar_missing(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<CalendarMissing>, ApiError> {
    let level = match state
        .config
        .current()
        .typed(&crate::settings::MINIMUM_AVAILABILITY)
    {
        Some(Value::String(level)) => level,
        _ => "released".to_owned(),
    };
    Ok(Json(library(&state).calendar_missing(&p, &level).await?))
}

/// The home page's library widgets: recently added rails, stats and the
/// episode lists.
#[utoipa::path(
    get,
    path = "/home",
    operation_id = "library_get_home",
    tag = "library",
    responses(
        (status = 200, description = "Home widgets", body = Home),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn home(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<Home>, ApiError> {
    Ok(Json(library(&state).home(&p).await?))
}

/// The Home Storage tile: bytes used by library type, and the capacity of
/// the volumes the local libraries sit on when it can be measured.
#[utoipa::path(
    get,
    path = "/storage",
    operation_id = "library_get_storage",
    tag = "library",
    responses(
        (status = 200, description = "Storage usage and capacity", body = Storage),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn storage(
    State(state): State<AppState>,
    CurrentUser(_p): CurrentUser,
) -> Result<Json<Storage>, ApiError> {
    Ok(Json(library(&state).storage_summary().await?))
}

/// Files whose automatic quality upgrade never finished.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct UpgradeHealth {
    /// Files imported over an hour ago that still hold the copy they were
    /// meant to replace.
    stuck_upgrades: u64,
}

/// The status page's stuck-upgrades alert (`Mydia.Health.upgrade_health/0`).
#[utoipa::path(
    get,
    path = "/upgrades/health",
    operation_id = "library_get_upgrade_health",
    tag = "library",
    responses(
        (status = 200, description = "Upgrades that never finished", body = UpgradeHealth),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn upgrade_health(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<UpgradeHealth>, ApiError> {
    Ok(Json(UpgradeHealth {
        stuck_upgrades: library(&state).stuck_upgrades().await?,
    }))
}

/// Titles without an age rating.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryUnratedCount)]
pub(crate) struct UnratedCount {
    count: u64,
}

/// How many titles have no age rating: any age limit on an account hides
/// them.
#[utoipa::path(
    get,
    path = "/unrated/count",
    operation_id = "library_count_unrated",
    tag = "library",
    responses(
        (status = 200, description = "The count", body = UnratedCount),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn count_unrated(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<UnratedCount>, ApiError> {
    let count = library(&state).count_unrated_items().await?;
    Ok(Json(UnratedCount { count }))
}

#[derive(Debug, Default, Deserialize, ToSchema)]
#[schema(as = LibraryScanRequest)]
pub(crate) struct ScanRequest {
    /// Scan one specific library path id.
    library_path_id: Option<String>,
    /// Scan every library of this type (`movies`, `series`, `mixed`).
    library_type: Option<String>,
}

#[derive(Debug, Default, Deserialize, ToSchema)]
#[schema(as = LibrarySidecarCleanupRequest)]
pub(crate) struct SidecarCleanupRequest {
    /// Optional explicit orphan paths; when omitted, scans the library for orphans.
    paths: Option<Vec<String>>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryJobEnqueued)]
pub(crate) struct JobEnqueued {
    job_id: i64,
    conflict: bool,
}

fn require_jobs(state: &AppState) -> Result<std::sync::Arc<mydia_jobs::Jobs>, ApiError> {
    state.services.get::<mydia_jobs::Jobs>().ok_or_else(|| {
        ApiError::new(
            ErrorKind::Internal,
            "internal_error",
            "jobs service unavailable",
        )
    })
}

async fn require_library_path(
    lib: &Library,
    id: &str,
) -> Result<crate::hooks::LibraryPathData, ApiError> {
    let Some(paths) = &lib.paths else {
        return Err(ApiError::not_found("Library path not found"));
    };
    paths
        .get(id)
        .await
        .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e))?
        .ok_or_else(|| ApiError::not_found("Library path not found"))
}

/// Enqueues a library scan (`Mydia.Jobs.LibraryScanner`) for one library path,
/// one library type, or all monitored paths. Editors and admins may run it
/// (`MydiaWeb.MediaLive.Index.start_scan` checks `can_update_media?`).
#[utoipa::path(
    post,
    path = "/scan",
    operation_id = "library_trigger_scan",
    tag = "library",
    request_body = Option<ScanRequest>,
    responses(
        (status = 202, description = "Scan enqueued", body = JobEnqueued),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Library path not found"),
        (status = 422, description = "Invalid library_type")
    )
)]
pub(crate) async fn trigger_scan(
    State(state): State<AppState>,
    _editor: EditorUser,
    body: Option<Json<ScanRequest>>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let jobs = require_jobs(&state)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let inserted = if let Some(lp_id) = req.library_path_id.as_deref() {
        let lib = library(&state);
        require_library_path(&lib, lp_id).await?;
        crate::scan::trigger_library_scan(&jobs, lp_id)
            .await
            .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?
    } else if let Some(kind) = req.library_type.as_deref() {
        if !matches!(kind, "movies" | "series" | "mixed") {
            return Err(LibraryError::Invalid(
                "library_type must be movies, series or mixed".to_owned(),
            )
            .into());
        }
        crate::scan::trigger_library_type_scan(&jobs, kind)
            .await
            .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?
    } else {
        crate::scan::trigger_full_library_scan(&jobs, None)
            .await
            .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// What `reorganize` would do (`FileOrganizer.reorganize_library/2` with
/// `dry_run: true`).
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryReorganizePreview)]
pub(crate) struct ReorganizePreview {
    total: usize,
    moved: usize,
    skipped: usize,
    errors: usize,
}

/// What `rename` would do (`BulkRename.preview/1`).
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryRenamePreview)]
pub(crate) struct BulkRenamePreview {
    total: usize,
    /// Files whose name differs from the template, conflicts included.
    changed: usize,
    unchanged: usize,
    conflicts: Vec<RenameConflict>,
    /// The first files that would be renamed.
    sample: Vec<RenameSample>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryRenameConflict)]
pub(crate) struct RenameConflict {
    file_id: Uuid,
    current_filename: String,
    /// `target_exists` or `duplicate_target`.
    reason: &'static str,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryRenameSample)]
pub(crate) struct RenameSample {
    file_id: Uuid,
    current_filename: String,
    proposed_filename: String,
}

/// The orphaned sidecars of a library (`SidecarCleanup.preview/1`).
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibrarySidecarPreview)]
pub(crate) struct SidecarPreview {
    count: usize,
    bytes: u64,
    /// The trash directory the files would move to.
    destination: String,
    folders: Vec<SidecarFolder>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibrarySidecarFolder)]
pub(crate) struct SidecarFolder {
    path: String,
    /// Absolute paths, to send back to `sidecar-cleanup`.
    files: Vec<String>,
}

/// The preview errors the page has its own text for.
fn preview_failure(reason: &dyn std::fmt::Display) -> ApiError {
    match reason.to_string().as_str() {
        "library_unavailable" => ApiError::new(
            ErrorKind::Invalid,
            "library_unavailable",
            "The library is unavailable. Check that its storage is reachable.",
        ),
        "s3_unsupported" => ApiError::new(
            ErrorKind::Invalid,
            "s3_unsupported",
            "Cleaning up sidecars is not supported for S3 libraries.",
        ),
        other => ApiError::new(ErrorKind::Internal, "internal_error", other),
    }
}

/// Counts what a reorganization would move, touching nothing. Admin only.
#[utoipa::path(
    get,
    path = "/paths/{id}/reorganize/preview",
    operation_id = "library_preview_path_reorganize",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 200, body = ReorganizePreview),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found")
    )
)]
pub(crate) async fn preview_reorganize(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<ReorganizePreview>, ApiError> {
    let lib = library(&state);
    let lp = require_library_path(&lib, &id).await?;
    let opts = OrganizeOpts {
        dry_run: true,
        ..OrganizeOpts::default()
    };
    let summary = lib.reorganize_library(&lp, opts).await?;
    Ok(Json(ReorganizePreview {
        total: summary.total,
        moved: summary.moved,
        skipped: summary.skipped,
        errors: summary.errors,
    }))
}

/// Lists what renaming the whole library would do. Admin only.
#[utoipa::path(
    get,
    path = "/paths/{id}/rename/preview",
    operation_id = "library_preview_path_rename",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 200, body = BulkRenamePreview),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found"),
        (status = 422, description = "The library is unavailable")
    )
)]
pub(crate) async fn preview_rename(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<BulkRenamePreview>, ApiError> {
    let lib = library(&state);
    let lp = require_library_path(&lib, &id).await?;
    let preview = renamer::preview_bulk_rename(&lib, &lp)
        .await
        .map_err(|e: RenameError| preview_failure(&e))?;
    let conflicts = preview
        .conflicts
        .into_iter()
        .map(|(p, reason)| RenameConflict {
            file_id: p.file_id,
            current_filename: p.current_filename,
            reason: match reason {
                ConflictReason::TargetExists => "target_exists",
                ConflictReason::DuplicateTarget => "duplicate_target",
            },
        })
        .collect();
    let sample = preview
        .sample
        .into_iter()
        .map(|p: RenamePreview| RenameSample {
            file_id: p.file_id,
            current_filename: p.current_filename,
            proposed_filename: p.proposed_filename,
        })
        .collect();
    Ok(Json(BulkRenamePreview {
        total: preview.total,
        changed: preview.changed,
        unchanged: preview.unchanged,
        conflicts,
        sample,
    }))
}

/// Lists the sidecars whose video is gone. Admin only.
#[utoipa::path(
    get,
    path = "/paths/{id}/sidecar-cleanup/preview",
    operation_id = "library_preview_path_sidecars",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 200, body = SidecarPreview),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found"),
        (status = 422, description = "S3 or unavailable library")
    )
)]
pub(crate) async fn preview_sidecar_cleanup(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<SidecarPreview>, ApiError> {
    let lib = library(&state);
    let lp = require_library_path(&lib, &id).await?;
    let preview = sidecars::preview_orphans(&lib, &lp)
        .await
        .map_err(|e: SidecarError| preview_failure(&e))?;
    Ok(Json(SidecarPreview {
        count: preview.count,
        bytes: preview.bytes,
        destination: preview.destination,
        folders: preview
            .folders
            .into_iter()
            .map(|(path, files)| SidecarFolder { path, files })
            .collect(),
    }))
}

/// Enqueues `Mydia.Jobs.LibraryReorganize` for one library path. Admin only.
#[utoipa::path(
    post,
    path = "/paths/{id}/reorganize",
    operation_id = "library_reorganize_path",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 202, description = "Reorganization enqueued", body = JobEnqueued),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found")
    )
)]
pub(crate) async fn reorganize_path(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let jobs = require_jobs(&state)?;
    let lib = library(&state);
    require_library_path(&lib, &id).await?;
    let inserted = jobs
        .insert(crate::maintenance::LIBRARY_REORGANIZE.new_job(json!({ "library_path_id": id })))
        .await
        .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// Enqueues `Mydia.Jobs.LibraryRename` for one library path. Admin only.
#[utoipa::path(
    post,
    path = "/paths/{id}/rename",
    operation_id = "library_rename_path",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 202, description = "Rename enqueued", body = JobEnqueued),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found")
    )
)]
pub(crate) async fn rename_path(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let jobs = require_jobs(&state)?;
    let lib = library(&state);
    require_library_path(&lib, &id).await?;
    let inserted = jobs
        .insert(crate::maintenance::LIBRARY_RENAME.new_job(json!({ "library_path_id": id })))
        .await
        .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// Enqueues `Mydia.Jobs.SidecarCleanup` for one library path. Admin only.
#[utoipa::path(
    post,
    path = "/paths/{id}/sidecar-cleanup",
    operation_id = "library_cleanup_path_sidecars",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    request_body = Option<SidecarCleanupRequest>,
    responses(
        (status = 202, description = "Sidecar cleanup enqueued", body = JobEnqueued),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found"),
        (status = 422, description = "S3 or unavailable library")
    )
)]
pub(crate) async fn sidecar_cleanup_path(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    body: Option<Json<SidecarCleanupRequest>>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let jobs = require_jobs(&state)?;
    let lib = library(&state);
    let lp = require_library_path(&lib, &id).await?;
    let paths = if let Some(paths) = body.and_then(|Json(b)| b.paths) {
        paths
    } else {
        let preview = sidecars::preview_orphans(&lib, &lp)
            .await
            .map_err(|e| preview_failure(&e))?;
        preview.folders.into_iter().flat_map(|(_, ps)| ps).collect()
    };
    let inserted = jobs
        .insert(
            crate::maintenance::SIDECAR_CLEANUP
                .new_job(json!({ "library_path_id": id, "paths": paths })),
        )
        .await
        .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// Enqueues `Mydia.Jobs.MediaReclassify` for one library path. Admin only.
#[utoipa::path(
    post,
    path = "/paths/{id}/reclassify",
    operation_id = "library_reclassify_path",
    tag = "library",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 202, description = "Reclassification enqueued", body = JobEnqueued),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "Library path not found")
    )
)]
pub(crate) async fn reclassify_path(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let jobs = require_jobs(&state)?;
    let lib = library(&state);
    require_library_path(&lib, &id).await?;
    let inserted = jobs
        .insert(crate::maintenance::MEDIA_RECLASSIFY.new_job(json!({ "library_path_id": id })))
        .await
        .map_err(|e| ApiError::new(ErrorKind::Internal, "internal_error", e.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// `GET /calendar/feed/{token}` (`CalendarFeedController.show/2`): the
/// token is the only credential. An unknown token is an empty 404 and
/// counts against the client IP; once that IP is over the limit, an empty
/// 429. A database error is a 500. Event `URL`s use the origin the request
/// came in on ([`request_origin`], as Elixir, so LAN subscribers get working
/// links), or the configured public origin without a `Host`; `UID`s use the
/// configured host.
async fn calendar_feed(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Path(token): Path<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(auth) = state.services.get::<dyn Authenticator>() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let p = match auth.calendar_feed(&token, ip).await {
        Ok(Some(p)) => p,
        Err(AuthFailure::RateLimited) => return StatusCode::TOO_MANY_REQUESTS.into_response(),
        Err(failure @ AuthFailure::Internal) => return failure.into_response(),
        Ok(None) | Err(_) => return StatusCode::NOT_FOUND.into_response(),
    };
    let entries = match library(&state).calendar_feed(&p).await {
        Ok(entries) => entries,
        Err(err) => return ApiError::from(err).into_response(),
    };
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    let origin = request_origin(&uri, &headers).unwrap_or_else(|| public_origin(&server));
    let body = crate::ics::encode(&entries, &server.url_host, &origin, state.clock.now());
    (
        [
            (header::CONTENT_TYPE, "text/calendar; charset=utf-8"),
            (header::CACHE_CONTROL, "private, max-age=900"),
        ],
        body,
    )
        .into_response()
}

/// `GET /media/{id}/poster-candidates/{library_path_id}/{*path}`
/// (`PosterCandidateController.show/2`): serves an image file from the item's
/// folder(s) for the poster picker's "From folder" tab.
async fn poster_candidate(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path((id, library_path_id, path)): Path<(String, String, String)>,
) -> Response {
    if !p.can_edit_media() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (Ok(item_id), Ok(lp_id)) = (Uuid::parse_str(&id), Uuid::parse_str(&library_path_id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let rel_path = path.trim_start_matches('/');
    match library(&state)
        .read_poster_candidate(&p, item_id, lp_id, rel_path)
        .await
    {
        Ok((bytes, content_type)) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "private, max-age=60"),
            ],
            bytes,
        )
            .into_response(),
        Err(crate::posters::PosterReadError::Forbidden) => StatusCode::FORBIDDEN.into_response(),
        Err(
            crate::posters::PosterReadError::NotFound
            | crate::posters::PosterReadError::TooLarge
            | crate::posters::PosterReadError::NotAnImage,
        ) => StatusCode::NOT_FOUND.into_response(),
    }
}
