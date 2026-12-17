//! `GET`/`POST /api/v1/playback/{movie,episode}/{id}` (Elixir
//! `PlaybackController`, [`CurrentUser`]: a session, bearer or API key,
//! never a media token), and the SPA's `GET /api/v1/playback/show/{id}/next`
//! (no Elixir route: the `LiveView` reads `get_next_episode/2` directly).
//! Thin: [`Playback`] does the work. An item or episode the caller's
//! restrictions hide is the same 404 as a missing one, and a malformed id
//! is a 404 too.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::HashMap;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::SecondsFormat;
use mydia_core::auth::Principal;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::hooks::ItemKey;
use mydia_library::watch::NextUpState;
use mydia_library::{Library, LibraryError};
use serde::Serialize;
use serde_json::{Map, Value, json};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use super::progress::{Attr, PLAYER};
use super::{Playback, PlaybackError};
use crate::direct;
use crate::entities::playback_progress::Model;

/// The playback routes, with full paths.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/playback/movie/{id}",
            get(show_movie).post(update_movie),
        )
        .route(
            "/api/v1/playback/episode/{id}",
            get(show_episode).post(update_episode),
        )
        .route("/api/v1/playback/show/{id}/next", get(show_next))
        .route(
            "/api/v1/playback/episode/{id}/context",
            get(episode_context),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(show_movie, show_episode, update_movie, update_episode, show_next, episode_context),
    components(schemas(
        PlaybackProgressBody,
        PlaybackProgressUpdate,
        ShowNextBody,
        ShowNextUp,
        NextUpKind,
        EpisodeContextBody
    )),
    tags((name = "playback", description = "Elixir playback progress API"))
)]
pub(crate) struct Doc;

/// Progress as the Elixir controller serializes it. Without a row:
/// `{position_seconds: 0, duration_seconds: null, completion_percentage:
/// 0, watched: false}` and no `last_watched_at`.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlaybackProgressBody {
    position_seconds: i32,
    duration_seconds: Option<i32>,
    completion_percentage: f64,
    watched: Option<bool>,
    /// ISO 8601, whole seconds.
    last_watched_at: Option<String>,
}

/// A progress write. Integers or integer strings, as Ecto casts them; also
/// read from the query string.
#[derive(Serialize, ToSchema)]
pub(crate) struct PlaybackProgressUpdate {
    position_seconds: i64,
    duration_seconds: i64,
}

/// `serialize_progress/1`.
fn body(row: Option<&Model>) -> Value {
    match row {
        None => json!({
            "position_seconds": 0,
            "duration_seconds": null,
            "completion_percentage": 0,
            "watched": false,
        }),
        Some(r) => json!({
            "position_seconds": r.position_seconds,
            "duration_seconds": r.duration_seconds,
            "completion_percentage": r.completion_percentage.0,
            "watched": r.watched,
            "last_watched_at": r
                .last_watched_at
                .map(|at| at.get().to_rfc3339_opts(SecondsFormat::Secs, true)),
        }),
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Movie,
    Episode,
}

/// The visible movie or episode `id`, or the controller's 404.
async fn target(
    state: &AppState,
    p: &Principal,
    kind: Kind,
    id: &str,
) -> Result<ItemKey, Response> {
    let not_found = match kind {
        Kind::Movie => "Media item not found",
        Kind::Episode => "Episode not found",
    };
    let Ok(id) = Uuid::parse_str(id) else {
        return Err(direct::error(StatusCode::NOT_FOUND, not_found));
    };
    let lib = Library::from_state(state);
    let found = match kind {
        Kind::Movie => lib.item_for(p, id).await.map(|item| {
            if item.r#type == "movie" {
                Ok(ItemKey::Movie(id))
            } else {
                Err(direct::error(
                    StatusCode::NOT_FOUND,
                    "Media item is not a movie",
                ))
            }
        }),
        Kind::Episode => lib
            .episode_for(p, id)
            .await
            .map(|_| Ok(ItemKey::Episode(id))),
    };
    match found {
        Ok(result) => result,
        Err(LibraryError::NotFound) => Err(direct::error(StatusCode::NOT_FOUND, not_found)),
        Err(err) => Err(ApiError::from(err).into_response()),
    }
}

async fn show(state: &AppState, p: &Principal, kind: Kind, id: &str) -> Response {
    let key = match target(state, p, kind, id).await {
        Ok(key) => key,
        Err(response) => return response,
    };
    match Playback::from_state(state).get(p.user_id, key).await {
        Ok(row) => Json(body(row.as_ref())).into_response(),
        Err(err) => ApiError::from(err).into_response(),
    }
}

/// Phoenix's params: the query string, then the JSON body over it.
fn params(query: HashMap<String, String>, raw: &[u8]) -> Map<String, Value> {
    let mut out: Map<String, Value> = query
        .into_iter()
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    if let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(raw) {
        out.extend(body);
    }
    out
}

async fn update(
    state: &AppState,
    p: &Principal,
    kind: Kind,
    id: &str,
    params: &Map<String, Value>,
) -> Response {
    let key = match target(state, p, kind, id).await {
        Ok(key) => key,
        Err(response) => return response,
    };
    let position = Attr::from_json(params.get("position_seconds"));
    let duration = Attr::from_json(params.get("duration_seconds"));
    match Playback::from_state(state)
        .update(p.user_id, key, position, duration, PLAYER)
        .await
    {
        Ok(row) => Json(body(Some(&row))).into_response(),
        Err(PlaybackError::Invalid(errors)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "Invalid data", "details": errors })),
        )
            .into_response(),
        Err(err) => ApiError::from(err).into_response(),
    }
}

/// A movie's playback progress (zeros when there is none).
#[utoipa::path(
    get,
    path = "/api/v1/playback/movie/{id}",
    operation_id = "streaming_playback_show_movie",
    tag = "playback",
    params(("id" = String, Path, description = "Movie id")),
    responses(
        (status = 200, description = "Progress", body = PlaybackProgressBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Media item not found`, or `Media item is not a movie`")
    )
)]
pub(crate) async fn show_movie(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    show(&state, &p, Kind::Movie, &id).await
}

/// An episode's playback progress (zeros when there is none).
#[utoipa::path(
    get,
    path = "/api/v1/playback/episode/{id}",
    operation_id = "streaming_playback_show_episode",
    tag = "playback",
    params(("id" = String, Path, description = "Episode id")),
    responses(
        (status = 200, description = "Progress", body = PlaybackProgressBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Episode not found`")
    )
)]
pub(crate) async fn show_episode(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    show(&state, &p, Kind::Episode, &id).await
}

/// Saves a movie's playback progress; watched at 90 % or more.
#[utoipa::path(
    post,
    path = "/api/v1/playback/movie/{id}",
    operation_id = "streaming_playback_update_movie",
    tag = "playback",
    params(("id" = String, Path, description = "Movie id")),
    request_body = PlaybackProgressUpdate,
    responses(
        (status = 200, description = "The saved progress", body = PlaybackProgressBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Media item not found`, or `Media item is not a movie`"),
        (status = 422, description = "`{\"error\": \"Invalid data\", \"details\": {field: [message]}}`")
    )
)]
pub(crate) async fn update_movie(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    update(&state, &p, Kind::Movie, &id, &params(query, &raw)).await
}

/// Saves an episode's playback progress; watched at 90 % or more.
#[utoipa::path(
    post,
    path = "/api/v1/playback/episode/{id}",
    operation_id = "streaming_playback_update_episode",
    tag = "playback",
    params(("id" = String, Path, description = "Episode id")),
    request_body = PlaybackProgressUpdate,
    responses(
        (status = 200, description = "The saved progress", body = PlaybackProgressBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Episode not found`"),
        (status = 422, description = "`{\"error\": \"Invalid data\", \"details\": {field: [message]}}`")
    )
)]
pub(crate) async fn update_episode(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    raw: Bytes,
) -> Response {
    update(&state, &p, Kind::Episode, &id, &params(query, &raw)).await
}

/// Why an episode is next (`NextEpisode.determine/3`).
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NextUpKind {
    /// Partially watched: resume it.
    Continue,
    /// The first unwatched episode after some history.
    Next,
    /// The first episode, with no history at all.
    Start,
}

/// The episode to play next.
#[derive(Serialize, ToSchema)]
pub(crate) struct ShowNextUp {
    state: NextUpKind,
    episode_id: Uuid,
}

/// `next_up` is null when no episode has a file or every one is watched.
#[derive(Serialize, ToSchema)]
pub(crate) struct ShowNextBody {
    next_up: Option<ShowNextUp>,
}

/// The episode of a show to play next for the caller (`get_next_episode/2`,
/// as GraphQL `TvShow.nextUp`), for the detail page's play button.
#[utoipa::path(
    get,
    path = "/api/v1/playback/show/{id}/next",
    operation_id = "streaming_playback_show_next",
    tag = "playback",
    params(("id" = String, Path, description = "Show id")),
    responses(
        (status = 200, description = "The next episode, or null", body = ShowNextBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Media item not found` (missing, hidden or not a show)")
    )
)]
pub(crate) async fn show_next(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    let not_found = || direct::error(StatusCode::NOT_FOUND, "Media item not found");
    let Ok(id) = Uuid::parse_str(&id) else {
        return not_found();
    };
    match Playback::from_state(&state).next_up(&p, id).await {
        Ok(next) => Json(ShowNextBody {
            next_up: next.map(|(state, episode_id)| ShowNextUp {
                state: match state {
                    NextUpState::Continue => NextUpKind::Continue,
                    NextUpState::Next => NextUpKind::Next,
                    NextUpState::Start => NextUpKind::Start,
                },
                episode_id,
            }),
        })
        .into_response(),
        Err(PlaybackError::Library(LibraryError::NotFound)) => not_found(),
        Err(err) => ApiError::from(err).into_response(),
    }
}

/// What the browser player needs about an episode beyond its files.
#[derive(Serialize, ToSchema)]
pub(crate) struct EpisodeContextBody {
    /// The show the episode belongs to (the page's back link).
    media_item_id: Uuid,
    /// Seconds into the episode where the intro starts, from its metadata.
    intro_start: Option<f64>,
    intro_end: Option<f64>,
    credits_start: Option<f64>,
}

/// The seconds stored under `key` of an episode's metadata JSON.
fn seconds(meta: &Value, key: &str) -> Option<f64> {
    meta.get(key).and_then(Value::as_f64)
}

/// The episode's show and skip marks, for the browser player's page
/// (`PlaybackLive.Show` reads them from the episode and its metadata).
#[utoipa::path(
    get,
    path = "/api/v1/playback/episode/{id}/context",
    operation_id = "streaming_playback_episode_context",
    tag = "playback",
    params(("id" = String, Path, description = "Episode id")),
    responses(
        (status = 200, description = "The episode's show and skip marks", body = EpisodeContextBody),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "`Episode not found` (missing or hidden)")
    )
)]
pub(crate) async fn episode_context(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Response {
    let not_found = || direct::error(StatusCode::NOT_FOUND, "Episode not found");
    let Ok(id) = Uuid::parse_str(&id) else {
        return not_found();
    };
    match Library::from_state(&state).episode_for(&p, id).await {
        Ok(episode) => {
            let meta = episode
                .metadata
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or(Value::Null);
            Json(EpisodeContextBody {
                media_item_id: episode.media_item_id.0,
                intro_start: seconds(&meta, "intro_start"),
                intro_end: seconds(&meta, "intro_end"),
                credits_start: seconds(&meta, "credits_start"),
            })
            .into_response()
        }
        Err(LibraryError::NotFound) => not_found(),
        Err(err) => ApiError::from(err).into_response(),
    }
}
