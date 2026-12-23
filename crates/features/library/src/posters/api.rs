//! REST for the poster picker, and the hosted posters themselves.

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use mydia_core::error::Classify as _;
use mydia_http::auth::{AtLeast, EditorUser};
use mydia_http::{ApiError, AppState};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::{MAX_POSTER_BYTES, PosterCandidate, PosterChoice, PosterError};
use crate::api::{library, parse_id};

/// Room for a file just over the limit, which then gets the picker's own
/// error rather than a bare 413.
#[expect(clippy::cast_possible_truncation, reason = "a constant 20 MB")]
const UPLOAD_LIMIT: usize = MAX_POSTER_BYTES as usize * 2;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/items/{id}/poster-candidates", get(candidates))
        .route(
            "/items/{id}/poster",
            put(choose_poster).delete(reset_poster),
        )
        .route(
            "/items/{id}/poster/upload",
            put(upload_poster).layer(DefaultBodyLimit::max(UPLOAD_LIMIT)),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(candidates, choose_poster, reset_poster, upload_poster),
    components(schemas(PosterCandidates, PosterCandidate, PosterBody))
)]
pub(crate) struct Doc;

/// The image files next to an item's files.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = LibraryPosterCandidates)]
pub(crate) struct PosterCandidates {
    files: Vec<PosterCandidate>,
}

/// The poster to show: a provider's, or an image file of the item's folder.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(untagged)]
#[schema(as = LibraryPosterBody)]
pub(crate) enum PosterBody {
    /// The provider's path or URL of the image.
    Provider { path: String },
    /// One of the item's poster candidates.
    LibraryFile {
        library_path_id: Uuid,
        relative_path: String,
    },
}

fn failure(error: PosterError) -> ApiError {
    let code = match error {
        PosterError::UnsupportedFormat => "unsupported_format",
        PosterError::TooLarge => "too_large",
        PosterError::InvalidPoster => "invalid_poster",
        PosterError::FileNotFound => "file_not_found",
        PosterError::Io(_) | PosterError::Library(_) => return error.into(),
    };
    ApiError::new(error.kind(), code, error.to_string())
}

/// The image files in an item's own folder.
#[utoipa::path(
    get,
    path = "/items/{id}/poster-candidates",
    operation_id = "library_list_poster_candidates",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The images, `poster`, `folder` and `cover` first", body = PosterCandidates),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn candidates(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<Json<PosterCandidates>, ApiError> {
    let files = library(&state)
        .list_library_poster_candidates(&p, parse_id(&id)?)
        .await?;
    Ok(Json(PosterCandidates { files }))
}

/// Shows another poster: one of the provider's, or an image file of the
/// item's folder, which is copied.
#[utoipa::path(
    put,
    path = "/items/{id}/poster",
    operation_id = "library_choose_poster",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body = PosterBody,
    responses(
        (status = 204, description = "Changed"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or `file_not_found`"),
        (status = 422, description = "`unsupported_format`, `too_large` or `invalid_poster`")
    )
)]
pub(crate) async fn choose_poster(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    Json(body): Json<PosterBody>,
) -> Result<StatusCode, ApiError> {
    let choice = match body {
        PosterBody::Provider { path } => PosterChoice::Provider(path),
        PosterBody::LibraryFile {
            library_path_id,
            relative_path,
        } => PosterChoice::LibraryFile {
            library_path_id,
            relative_path,
        },
    };
    library(&state)
        .set_poster(&p, parse_id(&id)?, choice)
        .await
        .map_err(failure)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Shows an uploaded image as the poster.
#[utoipa::path(
    put,
    path = "/items/{id}/poster/upload",
    operation_id = "library_upload_poster",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    request_body(content = String, content_type = "application/octet-stream", description = "A JPEG, PNG or WebP image of up to 10 MB"),
    responses(
        (status = 204, description = "Changed"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller"),
        (status = 422, description = "`unsupported_format` or `too_large`")
    )
)]
pub(crate) async fn upload_poster(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .set_poster(&p, parse_id(&id)?, PosterChoice::Upload(body.into()))
        .await
        .map_err(failure)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Shows the provider's own poster again.
#[utoipa::path(
    delete,
    path = "/items/{id}/poster",
    operation_id = "library_reset_poster",
    tag = "library",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 204, description = "Reset"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn reset_poster(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    library(&state)
        .set_poster(&p, parse_id(&id)?, PosterChoice::Default)
        .await
        .map_err(failure)?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /generated/posters/{name}`: a hosted poster. Public and cached for a
/// year, as Elixir's static `/generated` is: the name changes with the image.
pub(crate) async fn hosted_poster(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    let Some(path) = library(&state).artwork_file(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let content_type =
                super::detect_image_content_type(&bytes).unwrap_or("application/octet-stream");
            (
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "public, max-age=31536000"),
                    (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
