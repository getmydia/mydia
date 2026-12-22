//! REST under `/api/v1/library/storage-backends` for admins: list, create,
//! change, delete and test S3-compatible storage backends (Elixir's
//! `AdminStorageBackendsLive`). Thin: everything goes through
//! [`StorageBackends`] and [`Storage::test_connection`]. The secret access
//! key is write-only: no response carries it.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use mydia_http::auth::{AdminUser, AtLeast};
use mydia_http::{ApiError, AppState};
use serde::Serialize;
use serde_json::json;
use utoipa::{OpenApi, ToSchema};

use super::Storage;
use super::backends::{BackendError, BackendInput, BackendView, StorageBackends};
use crate::Library;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/storage-backends", get(list).post(create))
        .route("/storage-backends/{id}", patch(update).delete(delete))
        .route("/storage-backends/{id}/test", post(test))
}

#[derive(OpenApi)]
#[openapi(
    paths(list, create, update, delete, test),
    components(schemas(BackendView, BackendInput, BackendErrors, ConnectionTest)),
    tags((name = "library", description = "Library listing"))
)]
pub(crate) struct Doc;

/// A 422 from create or update: the usual error, and Elixir's changeset
/// messages by field (`name`, `endpoint`, `region`, `bucket`,
/// `access_key_id`, `secret_access_key`).
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BackendErrors {
    error: serde_json::Value,
    errors: BTreeMap<String, Vec<String>>,
}

/// A connection test's outcome. `error` is the storage error's message
/// when it failed; the page shows `<name>: connected` or `<name>: <error>`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ConnectionTest {
    name: String,
    ok: bool,
    error: Option<String>,
}

fn backends(state: &AppState) -> StorageBackends {
    Library::from_state(state).storage_backends()
}

fn failure(err: BackendError) -> Response {
    match err {
        BackendError::Invalid(errors) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(BackendErrors {
                error: json!({"code": "invalid", "message": "invalid storage backend"}),
                errors,
            }),
        )
            .into_response(),
        other => ApiError::from(other).into_response(),
    }
}

/// Stored backends by name, then the ones YAML or the environment declares
/// that no row overrides (`runtime`, read-only).
#[utoipa::path(
    get,
    path = "/storage-backends",
    operation_id = "library_list_storage_backends",
    tag = "library",
    responses(
        (status = 200, description = "Storage backends", body = [BackendView]),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn list(
    State(state): State<AppState>,
    _admin: AdminUser,
) -> Result<Json<Vec<BackendView>>, ApiError> {
    Ok(Json(backends(&state).list().await?))
}

/// Creates a backend.
#[utoipa::path(
    post,
    path = "/storage-backends",
    operation_id = "library_create_storage_backend",
    tag = "library",
    request_body = BackendInput,
    responses(
        (status = 201, description = "Created", body = BackendView),
        (status = 403, description = "Not an admin"),
        (status = 422, description = "Invalid, by field", body = BackendErrors)
    )
)]
pub(crate) async fn create(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Json(input): Json<BackendInput>,
) -> Response {
    match backends(&state).create(input, Some(p.user_id)).await {
        Ok(view) => (StatusCode::CREATED, Json(view)).into_response(),
        Err(e) => failure(e),
    }
}

/// Changes a stored backend; a blank `secret_access_key` keeps the stored
/// one. A declared backend is 403 `That storage backend cannot be edited`.
#[utoipa::path(
    patch,
    path = "/storage-backends/{id}",
    operation_id = "library_update_storage_backend",
    tag = "library",
    params(("id" = String, Path, description = "Storage backend id")),
    request_body = BackendInput,
    responses(
        (status = 200, description = "Updated", body = BackendView),
        (status = 403, description = "Not an admin, or a declared backend"),
        (status = 404, description = "No such backend"),
        (status = 422, description = "Invalid, by field", body = BackendErrors)
    )
)]
pub(crate) async fn update(
    State(state): State<AppState>,
    AtLeast(p): AdminUser,
    Path(id): Path<String>,
    Json(input): Json<BackendInput>,
) -> Response {
    match backends(&state).update(&id, input, Some(p.user_id)).await {
        Ok(view) => Json(view).into_response(),
        Err(e) => failure(e),
    }
}

/// Deletes a stored backend unless a library path (enabled or not) still
/// uses it: 409 with Elixir's reason. A declared backend is 403
/// `That storage backend cannot be deleted`.
#[utoipa::path(
    delete,
    path = "/storage-backends/{id}",
    operation_id = "library_delete_storage_backend",
    tag = "library",
    params(("id" = String, Path, description = "Storage backend id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 403, description = "Not an admin, or a declared backend"),
        (status = 404, description = "No such backend"),
        (status = 409, description = "Still used by library paths")
    )
)]
pub(crate) async fn delete(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let lib = Library::from_state(&state);
    let roots = lib.all_library_roots().await?;
    match lib.storage_backends().delete(&id, &roots).await {
        Ok(_) => Ok(StatusCode::NO_CONTENT),
        Err(BackendError::ReadOnly) => Err(ApiError::new(
            mydia_core::error::ErrorKind::Forbidden,
            "forbidden",
            "That storage backend cannot be deleted",
        )),
        Err(e) => Err(e.into()),
    }
}

/// Lists the bucket (one key) with the backend's credentials. Never fails
/// as a request: the outcome is in the body.
#[utoipa::path(
    post,
    path = "/storage-backends/{id}/test",
    operation_id = "library_test_storage_backend",
    tag = "library",
    params(("id" = String, Path, description = "Storage backend id")),
    responses(
        (status = 200, description = "The outcome", body = ConnectionTest),
        (status = 403, description = "Not an admin"),
        (status = 404, description = "No such backend")
    )
)]
pub(crate) async fn test(
    State(state): State<AppState>,
    _admin: AdminUser,
    Path(id): Path<String>,
) -> Result<Json<ConnectionTest>, ApiError> {
    let backend = backends(&state)
        .config_by_id(&id)
        .await?
        .ok_or(BackendError::NotFound)?;
    let outcome = Storage::test_connection(&backend).await;
    Ok(Json(ConnectionTest {
        name: backend.name.clone(),
        ok: outcome.is_ok(),
        error: outcome.err().map(|e| e.message),
    }))
}
