//! Whether a show's episodes are still being fetched, for the notice the
//! detail page shows in place of an empty episode list
//! (`MydiaWeb.MediaLive.Show.EpisodeFetchEvents`).

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use mydia_core::error::ErrorKind;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_jobs::{HistoryFilter, Jobs, JobsError, PENDING_STATES};
use mydia_library::Library;
use serde::Serialize;
use serde_json::Value;
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::jobs::EPISODE_FETCH;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/items/{id}/episode-fetch", get(episode_fetch))
}

#[derive(OpenApi)]
#[openapi(paths(episode_fetch), components(schemas(EpisodeFetchStatus)))]
pub(crate) struct Doc;

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MetadataEpisodeFetchStatus)]
pub(crate) struct EpisodeFetchStatus {
    pending: bool,
}

/// `EpisodeFetch.pending?/1`: a fetch of the show waits, runs or will retry.
async fn pending(jobs: &Jobs, show: Uuid) -> Result<bool, JobsError> {
    let id = show.to_string();
    for state in PENDING_STATES {
        let filter = HistoryFilter {
            worker: Some(EPISODE_FETCH.name.to_owned()),
            state: Some(state),
            limit: 10_000,
            offset: 0,
        };
        let found = jobs.history(&filter).await?;
        if found
            .iter()
            .any(|job| job.arg("media_item_id").and_then(Value::as_str) == Some(id.as_str()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a show's episodes are still being fetched in the background.
#[utoipa::path(
    get,
    path = "/items/{id}/episode-fetch",
    operation_id = "metadata_get_episode_fetch",
    tag = "metadata",
    params(("id" = String, Path, description = "Media item id")),
    responses(
        (status = 200, description = "Whether a fetch is pending", body = EpisodeFetchStatus),
        (status = 404, description = "No such item, or hidden from the caller")
    )
)]
pub(crate) async fn episode_fetch(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<EpisodeFetchStatus>, ApiError> {
    let id = Uuid::parse_str(&id)
        .map_err(|_| ApiError::new(ErrorKind::NotFound, "not_found", "Media item not found"))?;
    Library::from_state(&state).item_for(&user.0, id).await?;
    let pending = match state.services.get::<Jobs>() {
        Some(jobs) => pending(&jobs, id).await?,
        None => false,
    };
    Ok(Json(EpisodeFetchStatus { pending }))
}
