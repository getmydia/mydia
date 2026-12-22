//! REST for the detail page's file actions. Thin: everything goes through
//! [`Library`]. Every route but the segments read needs [`EditorUser`].

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::{AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{
    FileDetails, FileOrigin, ItemSegments, MoveExample, MoveRefusal, MoveRefusals, MoveResult,
    MoveTotals, RenameResult, RenameRow, SeasonSegments, SegmentSpan,
};
use crate::api::{library, parse_id};
use crate::imports::ReturnToReviewError;
use crate::item_settings::Choice;
use crate::segments::SegmentDetector;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/files/{id}/details", get(file_details))
        .route("/files/{id}/preferred", post(prefer_file))
        .route("/files/{id}/extra", put(classify_file))
        .route("/files/{id}/review", post(review_file))
        .route(
            "/items/{id}/rename",
            get(rename_previews).post(rename_files),
        )
        .route("/items/batch/move", post(move_items))
        .route("/items/batch/move/targets", post(move_targets))
        .route("/items/batch/move/preview", post(move_preview))
        .route("/items/{id}/segments", get(segments))
        .route(
            "/items/{id}/seasons/{season}/segments",
            post(reanalyze_segments),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        file_details,
        prefer_file,
        classify_file,
        review_file,
        rename_previews,
        rename_files,
        move_targets,
        move_preview,
        move_items,
        segments,
        reanalyze_segments
    ),
    components(schemas(
        FileDetails,
        FileOrigin,
        ExtraBody,
        RenameList,
        RenameRow,
        RenameBody,
        RenameResult,
        MoveItemsBody,
        MoveBody,
        MoveTargets,
        MoveTotals,
        MoveExample,
        MoveResult,
        MoveRefusals,
        MoveRefusal,
        ItemSegments,
        SeasonSegments,
        SegmentSpan
    ))
)]
pub(crate) struct Doc;

/// Whether a file is an extra or a version.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryFileExtraBody)]
pub(crate) struct ExtraBody {
    extra: bool,
}

/// The item's files and the names they would get.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryRenameList)]
pub(crate) struct RenameList {
    files: Vec<RenameRow>,
}

/// The files to rename.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryRenameBody)]
pub(crate) struct RenameBody {
    file_ids: Vec<Uuid>,
}

/// The items to move.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryMoveItemsBody)]
pub(crate) struct MoveItemsBody {
    ids: Vec<Uuid>,
}

/// The items to move and where to.
#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = LibraryMoveBody)]
pub(crate) struct MoveBody {
    ids: Vec<Uuid>,
    library_path_id: Uuid,
}

/// The libraries the items can move to.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryMoveTargets)]
pub(crate) struct MoveTargets {
    libraries: Vec<Choice>,
}

/// Everything known about one file.
#[utoipa::path(
    get,
    path = "/files/{id}/details",
    operation_id = "library_get_file_details",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "The file", body = FileDetails),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such file, or hidden from the caller")
    )
)]
pub(crate) async fn file_details(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<FileDetails>, ApiError> {
    Ok(Json(
        library(&state).file_details(&p, parse_id(&id)?).await?,
    ))
}

/// Marks a file as the preferred version: it takes the item's quality profile.
#[utoipa::path(
    post,
    path = "/files/{id}/preferred",
    operation_id = "library_prefer_file",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 204, description = "Marked"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such file, or hidden from the caller")
    )
)]
pub(crate) async fn prefer_file(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .mark_file_preferred(&p, parse_id(&id)?)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Makes a file an extra or a version; automatic classification then leaves
/// it alone.
#[utoipa::path(
    put,
    path = "/files/{id}/extra",
    operation_id = "library_classify_file",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    request_body = ExtraBody,
    responses(
        (status = 204, description = "Classified"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such file, or hidden from the caller")
    )
)]
pub(crate) async fn classify_file(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<ExtraBody>,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .set_file_extra(&p, parse_id(&id)?, body.extra)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Detaches a file from its item and sends it to the review inbox; the file
/// on disk is untouched.
#[utoipa::path(
    post,
    path = "/files/{id}/review",
    operation_id = "library_review_file",
    tag = "library",
    params(("id" = String, Path, description = "Media file id")),
    responses(
        (status = 204, description = "Sent to review"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such file, or hidden from the caller"),
        (status = 409, description = "`no_library_path`: the file predates library paths")
    )
)]
pub(crate) async fn review_file(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    match library(&state).detach_file(&p, parse_id(&id)?).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(ReturnToReviewError::NoLibraryPath) => Err(ApiError::new(
            ErrorKind::Conflict,
            "no_library_path",
            "The file has no library path",
        )),
        Err(ReturnToReviewError::Library(e)) => Err(e.into()),
        Err(ReturnToReviewError::Db(e)) => Err(e.into()),
    }
}

/// The names an item's files would get.
#[utoipa::path(
    get,
    path = "/items/{id}/rename",
    operation_id = "library_list_item_renames",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The files, by season and episode", body = RenameList),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn rename_previews(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<RenameList>, ApiError> {
    let files = library(&state).rename_previews(&p, parse_id(&id)?).await?;
    Ok(Json(RenameList { files }))
}

/// Renames the chosen files of an item.
#[utoipa::path(
    post,
    path = "/items/{id}/rename",
    operation_id = "library_rename_item_files",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = RenameBody,
    responses(
        (status = 200, description = "How many were renamed", body = RenameResult),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn rename_files(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<RenameBody>,
) -> Result<Json<RenameResult>, ApiError> {
    Ok(Json(
        library(&state)
            .rename_item_files(&p, parse_id(&id)?, &body.file_ids)
            .await?,
    ))
}

/// The libraries that can take all of the items.
#[utoipa::path(
    post,
    path = "/items/batch/move/targets",
    operation_id = "library_list_move_targets",
    tag = "library",
    request_body = MoveItemsBody,
    responses(
        (status = 200, description = "The libraries", body = MoveTargets),
        (status = 403, description = "May not edit media")
    )
)]
pub(crate) async fn move_targets(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<MoveItemsBody>,
) -> Result<Json<MoveTargets>, ApiError> {
    let libraries = library(&state).move_targets(&p, &body.ids).await?;
    Ok(Json(MoveTargets { libraries }))
}

/// What moving the items would do.
#[utoipa::path(
    post,
    path = "/items/batch/move/preview",
    operation_id = "library_preview_move",
    tag = "library",
    request_body = MoveBody,
    responses(
        (status = 200, description = "The totals", body = MoveTotals),
        (status = 403, description = "May not edit media"),
        (status = 422, description = "No such library")
    )
)]
pub(crate) async fn move_preview(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<MoveBody>,
) -> Result<Json<MoveTotals>, ApiError> {
    Ok(Json(
        library(&state)
            .move_preview(&p, &body.ids, body.library_path_id)
            .await?,
    ))
}

/// Starts moving the items, with their files, into another library.
#[utoipa::path(
    post,
    path = "/items/batch/move",
    operation_id = "library_move_items",
    tag = "library",
    request_body = MoveBody,
    responses(
        (status = 200, description = "What started and what was refused", body = MoveResult),
        (status = 403, description = "May not edit media"),
        (status = 422, description = "No such library")
    )
)]
pub(crate) async fn move_items(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<MoveBody>,
) -> Result<Json<MoveResult>, ApiError> {
    Ok(Json(
        library(&state)
            .move_items(&p, &body.ids, body.library_path_id)
            .await?,
    ))
}

/// The skip segments detected in a show's seasons.
#[utoipa::path(
    get,
    path = "/items/{id}/segments",
    operation_id = "library_get_item_segments",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The seasons with files", body = ItemSegments),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn segments(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<ItemSegments>, ApiError> {
    let detector = SegmentDetector::from_state(&state);
    Ok(Json(
        library(&state)
            .item_segments(&p, parse_id(&id)?, &detector)
            .await?,
    ))
}

/// Queues a season for a new skip segment detection.
#[utoipa::path(
    post,
    path = "/items/{id}/seasons/{season}/segments",
    operation_id = "library_reanalyze_season_segments",
    tag = "library",
    params(
        ("id" = String, Path, description = "Media item id"),
        ("season" = i32, Path, description = "Season number")
    ),
    responses(
        (status = 204, description = "Queued"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 503, description = "The player is off")
    )
)]
pub(crate) async fn reanalyze_segments(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path((id, season)): Path<(String, i32)>,
) -> Result<StatusCode, ApiError> {
    let detector = SegmentDetector::from_state(&state);
    library(&state)
        .reanalyze_segments(&p, parse_id(&id)?, season, &detector)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
