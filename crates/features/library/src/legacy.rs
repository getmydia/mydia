//! The Elixir `GET /api/v1/media/:id` (`MydiaWeb.Api.MediaController.show/2`)
//! with its exact body: `{"data": serialize_media_item(item)}`, or 404
//! `{"error": "Media item not found"}` for a missing, hidden or malformed id.
//! A malformed id is 404 on both backends, as Elixir answers on SQLite;
//! Elixir on Postgres fails the uuid cast and answers 400 instead.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::SecondsFormat;
use mydia_core::auth::Principal;
use mydia_db::types::DbUuid;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::{Value, json};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::detail::{Meta, effective_poster};
use crate::entities::episodes;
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
    /// ordered by season and number (Elixir's preload has no order).
    pub async fn legacy_media(&self, p: &Principal, id: &str) -> Result<Value, LibraryError> {
        let id = Uuid::parse_str(id).map_err(|_| LibraryError::NotFound)?;
        let item = self.visible_item(p, id).await?;
        let meta = Meta::parse(item.metadata.as_deref());
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
            .order_by_asc(episodes::Column::SeasonNumber)
            .order_by_asc(episodes::Column::EpisodeNumber)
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
    Router::new().route("/api/v1/media/{id}", get(show))
}

#[derive(OpenApi)]
#[openapi(
    paths(show),
    tags((name = "media", description = "Elixir media API"))
)]
pub(crate) struct Doc;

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
