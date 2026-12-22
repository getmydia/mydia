//! The downloads of one library item, for its detail page
//! (`MediaLive.Show.Loaders.load_downloads_with_status/1`): the item's own
//! rows and its episodes', with live client status.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashSet;

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use mydia_core::error::ErrorKind;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::Library;
use serde::Serialize;
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::history::ListDownloads;
use crate::model::DownloadView;
use crate::service::Downloads;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/items/{id}", get(list_item_downloads))
}

#[derive(OpenApi)]
#[openapi(
    paths(list_item_downloads),
    components(schemas(ItemDownloads, ItemDownload))
)]
pub(crate) struct Doc;

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ItemDownloads {
    downloads: Vec<ItemDownload>,
}

/// A download as the detail page of its movie or show shows it.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ItemDownload {
    id: Uuid,
    /// The release's name.
    title: String,
    /// `grabbing`, `downloading`, `paused`, `checking`, `queued`, `seeding`,
    /// `completed`, `failed` or `missing`.
    status: String,
    /// 0 to 100.
    progress: f64,
    /// Seconds.
    eta: Option<i64>,
    size: i64,
    episode_id: Option<Uuid>,
    /// The season, of a season pack only.
    season_pack: Option<i64>,
    /// The episodes a season pack was grabbed for, when that is known.
    episode_ids: Vec<Uuid>,
    /// Whether a download client took it. A failed download without one is a
    /// failed grab.
    in_client: bool,
    error_message: Option<String>,
    import_failure_reason: Option<String>,
    import_last_error: Option<String>,
    completed_at: Option<DateTime<Utc>>,
    imported_at: Option<DateTime<Utc>>,
}

impl From<DownloadView> for ItemDownload {
    fn from(view: DownloadView) -> Self {
        let metadata = &view.metadata;
        let season_pack = metadata
            .get("season_pack")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            .then(|| metadata.get("season_number").and_then(Value::as_i64))
            .flatten();
        let episode_ids = metadata
            .get("episode_ids")
            .and_then(Value::as_array)
            .map(|ids| {
                ids.iter()
                    .filter_map(Value::as_str)
                    .filter_map(|id| Uuid::parse_str(id).ok())
                    .collect()
            })
            .unwrap_or_default();
        Self {
            id: view.id,
            title: view.title,
            status: view.status,
            progress: view.progress,
            eta: view.eta,
            size: view.size,
            episode_id: view.episode_id,
            season_pack,
            episode_ids,
            in_client: view.download_client_id.is_some(),
            error_message: view.error_message,
            import_failure_reason: view.import_failure_reason,
            import_last_error: view.import_last_error,
            completed_at: view.completed_at,
            imported_at: view.imported_at,
        }
    }
}

/// Every download of a movie or show and of its episodes, newest first.
#[utoipa::path(
    get,
    path = "/items/{id}",
    operation_id = "downloads_list_item_downloads",
    tag = "downloads",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "The downloads with live status", body = ItemDownloads),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn list_item_downloads(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<ItemDownloads>, ApiError> {
    let id = Uuid::parse_str(&id)
        .map_err(|_| ApiError::new(ErrorKind::NotFound, "not_found", "Media item not found"))?;
    let library = Library::from_state(&state);
    library.item_for(&p, id).await?;
    let episodes: HashSet<Uuid> = library
        .episodes_of(&p, id)
        .await?
        .into_iter()
        .map(|episode| episode.id.0)
        .collect();
    let downloads = Downloads::from_state(&state)
        .list_downloads_with_status(&ListDownloads {
            item: Some((id, episodes)),
            // A page must not wait for a slow client.
            bounded: true,
            ..ListDownloads::default()
        })
        .await?;
    Ok(Json(ItemDownloads {
        downloads: downloads.into_iter().map(ItemDownload::from).collect(),
    }))
}
