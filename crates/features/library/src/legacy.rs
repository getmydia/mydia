//! The Elixir `GET /api/v1/media/:id` (`MydiaWeb.Api.MediaController.show/2`)
//! with its exact body: `{"data": serialize_media_item(item)}`, or 404
//! `{"error": "Media item not found"}` for a missing, hidden or malformed id.
//! A malformed id is 404 on both backends, as Elixir answers on SQLite;
//! Elixir on Postgres fails the uuid cast and answers 400 instead.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::SecondsFormat;
use mydia_core::auth::Principal;
use mydia_db::dialect::ScanOrder as _;
use mydia_db::types::DbUuid;
use mydia_http::auth::{AdminUser, CurrentUser};
use mydia_http::{ApiError, AppState};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::detail::{Meta, effective_poster};
use crate::entities::episodes;
use crate::export::{ExportFormat, to_csv, to_files_csv, to_json};
use crate::{Library, LibraryError};

const TMDB: &str = "https://image.tmdb.org/t/p";

/// Elixir `ImageUrl.image_url/2`: `nil` and `""` are `nil`, full URLs and
/// hosted `/generated/` paths pass through, anything else is a TMDB path.
pub(crate) fn image_url(path: Option<&str>, size: &str) -> Value {
    image_url_opt(path, size).map_or(Value::Null, Value::String)
}

/// [`image_url`] as an optional string.
pub(crate) fn image_url_opt(path: Option<&str>, size: &str) -> Option<String> {
    match path {
        None | Some("") => None,
        Some(p) if p.starts_with("http") || p.starts_with("/generated/") => Some(p.to_owned()),
        Some(p) if p.starts_with('/') => Some(format!("{TMDB}/{size}{p}")),
        Some(p) => Some(format!("{TMDB}/{size}/{p}")),
    }
}

impl Library {
    /// The `data` body of Elixir's `GET /api/v1/media/:id`. Episodes are
    /// in stored order: Elixir's preload has none of its own.
    pub async fn legacy_media(&self, p: &Principal, id: &str) -> Result<Value, LibraryError> {
        let id = Uuid::parse_str(id).map_err(|_| LibraryError::NotFound)?;
        let item = self.visible_item(p, id).await?;
        let meta = Meta::parse(item.metadata.as_deref());
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
            .order_by_stored(
                self.db.backend(),
                episodes::Entity,
                episodes::Column::InsertedAt,
                episodes::Column::Id,
            )
            .all(self.db.conn())
            .await?;
        let episodes: Vec<Value> = eps
            .into_iter()
            .map(|e| {
                let em = Meta::parse(e.metadata.as_deref());
                json!({
                    "id": e.id.0,
                    "season_number": e.season_number,
                    "episode_number": e.episode_number,
                    "title": e.title,
                    "overview": em.raw("overview"),
                    "air_date": e.air_date.map(|d| d.0.to_string()),
                    "still_url": image_url(em.str("still_path").as_deref(), "w300"),
                })
            })
            .collect();
        let ts =
            |t: mydia_db::types::UtcSeconds| t.get().to_rfc3339_opts(SecondsFormat::Secs, true);
        Ok(json!({"data": {
            "id": item.id.0,
            "title": item.title,
            "type": item.r#type,
            "year": item.year,
            "tmdb_id": item.tmdb_id,
            "tvdb_id": item.tvdb_id,
            "overview": meta.raw("overview"),
            "poster_url": image_url(effective_poster(&item, &meta).as_deref(), "w500"),
            "backdrop_url": image_url(meta.str("backdrop_path").as_deref(), "w1280"),
            "genres": meta.raw("genres"),
            "runtime": meta.raw("runtime"),
            "status": meta.raw("status"),
            "monitored": item.monitored,
            "library_path_id": item.library_path_id.map(|u| u.0),
            "quality_profile_id": item.quality_profile_id.map(|u| u.0),
            "inserted_at": ts(item.inserted_at),
            "updated_at": ts(item.updated_at),
            "episodes": episodes,
        }}))
    }
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/media/{id}", get(show))
        .route("/api/v1/media/{id}/match", post(match_media))
        .route("/api/v1/media/{id}/fix-match", get(fix_match_state))
        .route(
            "/api/v1/media/{id}/fix-match/search",
            post(fix_match_search),
        )
        .route("/api/v1/media/{id}/fix-match/adopt", post(fix_match_adopt))
        .route("/api/v1/library/export", get(export_catalog))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        show,
        match_media,
        fix_match_state,
        fix_match_search,
        fix_match_adopt,
        export_catalog
    ),
    components(schemas(
        FixMatchSearchBody,
        FixMatchAdoptBody,
        crate::fix_match::FixMatchState,
        crate::fix_match::FixMatchResult,
        crate::fix_match::FixMatchSearchOutcome,
        crate::fix_match::FixMatchAdoptOutcome,
    )),
    tags((name = "media", description = "Elixir media API"))
)]
pub(crate) struct Doc;

/// Manually matches a media item to a provider id (TMDB/TVDB) and updates it
/// with the fetched metadata.
#[utoipa::path(
    post,
    path = "/api/v1/media/{id}/match",
    operation_id = "library_post_media_match",
    tag = "media",
    params(("id" = String, Path, description = "Media item id")),
    request_body = Object,
    responses(
        (status = 200, description = "`{\"message\": ..., \"data\": {...}}`", body = Object),
        (status = 400, description = "Missing or invalid provider_id/provider_type"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed to modify media items, or the title is outside the caller's restrictions"),
        (status = 404, description = "`{\"error\": \"Media item not found\"}`"),
        (status = 422, description = "Metadata fetch or update failed")
    )
)]
pub(crate) async fn match_media(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, ApiError> {
    use crate::match_media::{MatchMediaError, MatchMediaInput};
    let input = MatchMediaInput::from_body(&body);
    let error = |status: StatusCode, message: String| {
        Ok((status, Json(json!({"error": message}))).into_response())
    };
    match crate::api::library(&state)
        .match_media(&p, &id, &input)
        .await
    {
        Ok(data) => Ok((
            StatusCode::OK,
            Json(json!({
                "message": "Media item successfully matched and updated",
                "data": data,
            })),
        )
            .into_response()),
        Err(MatchMediaError::NotAllowed) => error(
            StatusCode::FORBIDDEN,
            "You do not have permission to modify media items".into(),
        ),
        Err(MatchMediaError::ProviderIdRequired) => {
            error(StatusCode::BAD_REQUEST, "provider_id is required".into())
        }
        Err(MatchMediaError::InvalidProviderType) => error(
            StatusCode::BAD_REQUEST,
            "invalid provider_type, must be 'tmdb' or 'tvdb'".into(),
        ),
        Err(MatchMediaError::NotFound) => {
            error(StatusCode::NOT_FOUND, "Media item not found".into())
        }
        Err(MatchMediaError::InvalidProviderId) => error(
            StatusCode::BAD_REQUEST,
            "provider_id must be numeric".into(),
        ),
        Err(MatchMediaError::Restricted) => error(
            StatusCode::FORBIDDEN,
            "This title is outside what your account is allowed to access.".into(),
        ),
        Err(MatchMediaError::FetchFailed(reason)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Failed to fetch metadata from provider: {reason}"),
        ),
        Err(MatchMediaError::UpdateFailed(reason)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("Failed to update media item: {reason}"),
        ),
    }
}

/// The Fix Match search form (`FixMatchEvents.search/2`).
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FixMatchSearchBody {
    pub query: Option<String>,
    /// Year filter as typed; values outside 1800..3000 are ignored.
    pub year: Option<String>,
    /// A show's provider toggle (`tmdb` or `tvdb`); a movie is always TMDB.
    pub provider: Option<String>,
}

/// The Fix Match confirm form (`FixMatchEvents.confirm/2`).
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct FixMatchAdoptBody {
    pub provider_id: Option<String>,
    /// The modal's provider (`tmdb` or `tvdb`).
    pub provider: Option<String>,
    /// The picked result's provider, checked against the modal's.
    pub candidate_provider: Option<String>,
}

fn parse_search_year(value: Option<&str>) -> Option<i32> {
    let year = value?.trim().parse::<i32>().ok()?;
    (year > 1800 && year < 3000).then_some(year)
}

fn fix_match_error(error: crate::fix_match::FixMatchError) -> Result<Response, ApiError> {
    use crate::fix_match::FixMatchError as E;
    let error_body = |status: StatusCode, message: String| {
        Ok((status, Json(json!({"error": message}))).into_response())
    };
    match &error {
        E::NotAllowed => error_body(
            StatusCode::FORBIDDEN,
            "You do not have permission to modify media items".into(),
        ),
        E::NotFound => error_body(StatusCode::NOT_FOUND, "Media item not found".into()),
        E::InvalidProviderType => error_body(StatusCode::BAD_REQUEST, error.to_string()),
        E::ProviderIdRequired | E::InvalidProviderId => {
            error_body(StatusCode::BAD_REQUEST, error.to_string())
        }
        E::Restricted => error_body(
            StatusCode::FORBIDDEN,
            "This title is outside what your account is allowed to access.".into(),
        ),
        E::AlreadyInLibrary { .. } => error_body(StatusCode::CONFLICT, error.to_string()),
        E::SearchFailed(_)
        | E::FetchFailed(_)
        | E::ProviderMismatch { .. }
        | E::SeasonFetchFailed { .. }
        | E::MissingTvdbSeasonId { .. }
        | E::NoEpisodes
        | E::IncompleteEpisodeRecreation { .. }
        | E::ProviderSwitchFailed(_)
        | E::UpdateFailed(_) => error_body(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()),
        E::Db(_) => Err(error.into()),
    }
}

/// The Fix Match modal's starting provider and current provider id for an item.
#[utoipa::path(
    get,
    path = "/api/v1/media/{id}/fix-match",
    operation_id = "library_get_media_fix_match",
    tag = "media",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "Provider and current id", body = crate::fix_match::FixMatchState),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed to modify media items"),
        (status = 404, description = "`{\"error\": \"Media item not found\"}`")
    )
)]
pub(crate) async fn fix_match_state(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match crate::api::library(&state).fix_match_state(&p, &id).await {
        Ok(body) => Ok(Json(body).into_response()),
        Err(error) => fix_match_error(error),
    }
}

/// Searches the item's provider for the title it really is.
#[utoipa::path(
    post,
    path = "/api/v1/media/{id}/fix-match/search",
    operation_id = "library_post_media_fix_match_search",
    tag = "media",
    params(("id" = String, Path, description = "Media item id")),
    request_body = FixMatchSearchBody,
    responses(
        (status = 200, description = "Provider and hits", body = crate::fix_match::FixMatchSearchOutcome),
        (status = 400, description = "Invalid provider"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed to modify media items"),
        (status = 404, description = "`{\"error\": \"Media item not found\"}`"),
        (status = 422, description = "`{\"error\": \"Search failed: ...\"}`")
    )
)]
pub(crate) async fn fix_match_search(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<FixMatchSearchBody>,
) -> Result<Response, ApiError> {
    let input = crate::fix_match::FixMatchSearchInput {
        query: body.query.unwrap_or_default(),
        year: parse_search_year(body.year.as_deref()),
        provider: body.provider,
    };
    match crate::api::library(&state)
        .fix_match_search(&p, &id, &input)
        .await
    {
        Ok(body) => Ok(Json(body).into_response()),
        Err(error) => fix_match_error(error),
    }
}

/// Re-points the item at the picked candidate (and rewrites its `.nfo` files).
#[utoipa::path(
    post,
    path = "/api/v1/media/{id}/fix-match/adopt",
    operation_id = "library_post_media_fix_match_adopt",
    tag = "media",
    params(("id" = String, Path, description = "Media item id")),
    request_body = FixMatchAdoptBody,
    responses(
        (status = 200, description = "The adopted match", body = crate::fix_match::FixMatchAdoptOutcome),
        (status = 400, description = "Missing or invalid provider_id/provider"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not allowed to modify media items, or the title is outside the caller's restrictions"),
        (status = 404, description = "`{\"error\": \"Media item not found\"}`"),
        (status = 409, description = "`{\"error\": \"<title> is already in your library...\"}`"),
        (status = 422, description = "The match could not be changed")
    )
)]
pub(crate) async fn fix_match_adopt(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<FixMatchAdoptBody>,
) -> Result<Response, ApiError> {
    let input = crate::fix_match::FixMatchAdoptInput {
        provider_id: body.provider_id.unwrap_or_default(),
        provider: body.provider,
        candidate_provider: body.candidate_provider,
    };
    match crate::api::library(&state)
        .fix_match_adopt(&p, &id, &input)
        .await
    {
        Ok(body) => Ok(Json(body).into_response()),
        Err(error) => fix_match_error(error),
    }
}

/// A media item with its episodes, in Elixir's shape. Items the caller may
/// not see are not found.
#[utoipa::path(
    get,
    path = "/api/v1/media/{id}",
    operation_id = "library_get_legacy_media",
    tag = "media",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "`{\"data\": {...}}`", body = Object),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`{\"error\": \"Media item not found\"}`")
    )
)]
pub(crate) async fn show(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    match crate::api::library(&state).legacy_media(&p, &id).await {
        Ok(body) => Ok(Json(body).into_response()),
        Err(LibraryError::NotFound) => Ok((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "Media item not found"})),
        )
            .into_response()),
        Err(e) => Err(e.into()),
    }
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ExportParams {
    /// Export format: `json` (default), `csv`, or `files_csv`.
    format: Option<String>,
}

/// Downloads the library catalog as JSON (`format=json`), a per-item CSV
/// (`format=csv`) or a per-file CSV (`format=files_csv`). Admin only.
#[utoipa::path(
    get,
    path = "/api/v1/library/export",
    operation_id = "library_export_catalog",
    tag = "media",
    params(ExportParams),
    responses(
        (status = 200, description = "Exported catalog"),
        (status = 400, description = "Invalid format"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "Not an admin")
    )
)]
pub(crate) async fn export_catalog(
    State(state): State<AppState>,
    _admin: AdminUser,
    Query(params): Query<ExportParams>,
) -> Result<Response, ApiError> {
    let raw_fmt = params.format.as_deref().unwrap_or("json");
    let Some(format) = ExportFormat::parse(raw_fmt) else {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "Bad Request",
                "message": "format must be json, csv or files_csv"
            })),
        )
            .into_response());
    };

    let include_files = format != ExportFormat::Csv;
    let rows = crate::api::library(&state)
        .export_rows(include_files)
        .await?;
    let now = state.clock.now();
    let version = mydia_system::compat::server_version();
    let body: Vec<u8> = match format {
        ExportFormat::Json => to_json(&rows, now, &version).map_err(|e| {
            ApiError::new(
                mydia_core::error::ErrorKind::Internal,
                "internal_error",
                e.to_string(),
            )
        })?,
        ExportFormat::Csv => to_csv(&rows).into_bytes(),
        ExportFormat::FilesCsv => to_files_csv(&rows).into_bytes(),
    };
    let disposition = format!("attachment; filename=\"{}\"", format.filename(now));
    Ok((
        [
            (header::CONTENT_TYPE, format.content_type().to_owned()),
            (header::CONTENT_DISPOSITION, disposition),
        ],
        body,
    )
        .into_response())
}
