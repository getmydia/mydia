//! REST under `/api/v1/settings/library-paths`: admins list, create,
//! change, delete and pick defaults; any signed-in user gets the slim
//! `/options` list the media filter needs (no paths or scan state, as
//! Elixir's non-admin pages only show a label and a type). Thin:
//! everything goes through [`LibraryPaths`]. Ids are UUIDs or, for paths the
//! environment declares, `runtime::library_path::<path>` (percent-encode the
//! slashes in a URL).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, CurrentUser};
use mydia_http::{ApiError, AppState};
use serde::Deserialize;
use utoipa::{OpenApi, ToSchema};

use crate::api::{ErrorBody, ErrorDetail};
use crate::library_paths::{
    DefaultKind, LibraryPathInput, LibraryPathOption, LibraryPathView, LibraryPaths,
};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/library-paths", get(list).post(create))
        .route("/library-paths/options", get(options))
        .route("/library-paths/{id}", patch(update).delete(delete))
        .route("/library-paths/{id}/default", post(set_default))
}

#[derive(OpenApi)]
#[openapi(
    paths(list, options, create, update, delete, set_default),
    components(schemas(
        LibraryPathView,
        LibraryPathOption,
        LibraryPathInput,
        DefaultKind,
        SetDefaultRequest,
        ErrorBody,
        ErrorDetail
    )),
    tags((name = "settings", description = "Server settings"))
)]
pub(crate) struct Doc;

#[derive(Deserialize, ToSchema)]
#[schema(as = SetDefaultLibraryRequest)]
pub(crate) struct SetDefaultRequest {
    kind: DefaultKind,
}

/// Enabled stored library paths (monitored first, then by path), then the
/// ones the environment or YAML declares that no row has (`read_only`).
#[utoipa::path(
    get,
    path = "/library-paths",
    operation_id = "settings_list_library_paths",
    tag = "settings",
    responses(
        (status = 200, description = "Library paths", body = [LibraryPathView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<LibraryPathView>>, ApiError> {
    Ok(Json(LibraryPaths::from_state(&state).list().await?))
}

/// Stored libraries as a filter offers them: id, label and type only.
#[utoipa::path(
    get,
    path = "/library-paths/options",
    operation_id = "settings_library_path_options",
    tag = "settings",
    responses(
        (status = 200, description = "Library options", body = [LibraryPathOption]),
        (status = 401, description = "Not signed in")
    )
)]
pub(crate) async fn options(
    State(state): State<AppState>,
    _user: CurrentUser,
) -> Result<Json<Vec<LibraryPathOption>>, ApiError> {
    Ok(Json(LibraryPaths::from_state(&state).options().await?))
}

/// Creates a library path. The directory must exist and be readable (an
/// `s3://<backend>/<prefix>` path must name a storage backend). A requested
/// default moves the flag from the library that has it.
#[utoipa::path(
    post,
    path = "/library-paths",
    operation_id = "settings_create_library_path",
    tag = "settings",
    request_body = LibraryPathInput,
    responses(
        (status = 201, description = "Created", body = LibraryPathView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid (`<field> <message>`, or a whole sentence)", body = ErrorBody)
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    _admin: AdminUser,
    Json(input): Json<LibraryPathInput>,
) -> Result<(StatusCode, Json<LibraryPathView>), ApiError> {
    let created = LibraryPaths::from_state(&state).create(input).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

/// Changes a stored library path; absent fields stay. A new path must
/// already hold the library's files. Environment-declared paths are 422.
#[utoipa::path(
    patch,
    path = "/library-paths/{id}",
    operation_id = "settings_update_library_path",
    tag = "settings",
    params(("id" = String, Path, description = "Library path id")),
    request_body = LibraryPathInput,
    responses(
        (status = 200, description = "Updated", body = LibraryPathView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such library path", body = ErrorBody),
        (status = 422, description = "Invalid, or declared by the environment", body = ErrorBody)
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(input): Json<LibraryPathInput>,
) -> Result<Json<LibraryPathView>, ApiError> {
    Ok(Json(
        LibraryPaths::from_state(&state).update(&id, input).await?,
    ))
}

/// Deletes a stored library path with its media files; media items keep
/// their records without a library.
#[utoipa::path(
    delete,
    path = "/library-paths/{id}",
    operation_id = "settings_delete_library_path",
    tag = "settings",
    params(("id" = String, Path, description = "Library path id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such library path", body = ErrorBody),
        (status = 422, description = "Declared by the environment", body = ErrorBody)
    )
)]
pub(crate) async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    LibraryPaths::from_state(&state).delete(&id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Makes the library the default download target for `kind`, clearing the
/// flag from the library that had it.
#[utoipa::path(
    post,
    path = "/library-paths/{id}/default",
    operation_id = "settings_set_default_library_path",
    tag = "settings",
    params(("id" = String, Path, description = "Library path id")),
    request_body = SetDefaultRequest,
    responses(
        (status = 200, description = "The library, now the default", body = LibraryPathView),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such library path", body = ErrorBody),
        (status = 422, description = "The type cannot serve the kind, or declared by the environment", body = ErrorBody)
    )
)]
pub(crate) async fn set_default(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
    Json(req): Json<SetDefaultRequest>,
) -> Result<Json<LibraryPathView>, ApiError> {
    Ok(Json(
        LibraryPaths::from_state(&state)
            .set_default(&id, req.kind)
            .await?,
    ))
}
