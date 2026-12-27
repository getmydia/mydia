//! The Elixir HLS routes (`HlsController`), [`StreamUser`] auth. Thin: the
//! [`HlsManager`] answers; a session another user owns is the same 404 as
//! a missing one.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mydia_config::ServerConfig;
use mydia_core::auth::Principal;
use mydia_http::media_auth::{MediaUser, StreamUser};
use mydia_http::{ApiError, AppState, public_origin, request_origin};
use mydia_library::{FileRef, Library, LibraryError};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::candidates;
use crate::error::StreamingError;
use crate::hls::access;
use crate::hls::files::SessionFile;
use crate::hls::manager::{HlsManager, HlsMode, PLAYLIST_WAIT, SEGMENT_WAIT, SessionOpts};

/// The HLS routes, with full paths.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/hls/start", post(start_session))
        .route("/api/v1/hls/{session_id}", delete(terminate_session))
        .route("/api/v1/hls/{session_id}/index.m3u8", get(master_playlist))
        .route("/api/v1/hls/{session_id}/{segment}", get(root_segment))
        .route(
            "/api/v1/hls/{session_id}/{track_id}/index.m3u8",
            get(variant_playlist),
        )
        .route(
            "/api/v1/hls/{session_id}/{track_id}/{segment}",
            get(track_segment),
        )
}

#[derive(OpenApi)]
#[openapi(
    paths(
        start_session,
        terminate_session,
        master_playlist,
        root_segment,
        variant_playlist,
        track_segment
    ),
    components(schemas(HlsStartRequest, HlsStartResponse, HlsTerminateResponse)),
    tags((name = "hls", description = "Elixir HLS API"))
)]
pub(crate) struct Doc;

fn manager(state: &AppState) -> Result<Arc<HlsManager>, Response> {
    state.services.get::<HlsManager>().ok_or_else(|| {
        tracing::error!("no HLS session manager registered");
        StreamingError::StartFailed("no HLS session manager".to_owned()).into_response()
    })
}

/// Serves a session file whole (`send_file/3`, no ranges) with its headers.
pub(crate) async fn serve(file: SessionFile) -> Response {
    let mut extra = HeaderMap::new();
    let content_type = format!("{}; charset=utf-8", file.content_type);
    extra.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&content_type).unwrap_or_else(|_| {
            HeaderValue::from_static("application/octet-stream; charset=utf-8")
        }),
    );
    extra.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(file.cache_control),
    );
    let mut response =
        mydia_media::range::respond(&file.path, &Method::GET, &HeaderMap::new(), extra).await;
    if response.status() == StatusCode::NOT_FOUND {
        // Gone between the lookup and the open.
        return StreamingError::NotFound.into_response();
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(file.cache_control),
    );
    response
}

/// Body of `POST /api/v1/hls/start`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct HlsStartRequest {
    media_file_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HlsStartResponse {
    session_id: Uuid,
    /// Absolute URL of the session's playlist.
    master_playlist_url: String,
    /// Always `ready`.
    status: &'static str,
}

/// Starts (or reuses) the caller's transcoding session for a media file.
#[utoipa::path(
    post,
    path = "/api/v1/hls/start",
    operation_id = "streaming_hls_start",
    tag = "hls",
    request_body = HlsStartRequest,
    responses(
        (status = 200, description = "The session", body = HlsStartResponse),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": \"Media file not found\"}`: no such file, or hidden"),
        (status = 500, description = "`{\"error\": ...}`: the encoder did not start")
    )
)]
pub(crate) async fn start_session(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<HlsStartRequest>,
) -> Response {
    let not_found = || StreamingError::MediaFileNotFound.into_response();
    let Ok(id) = Uuid::parse_str(&body.media_file_id) else {
        return not_found();
    };
    let file = match Library::from_state(&state)
        .playable_file(&p, FileRef::File(id))
        .await
    {
        Ok(file) => file,
        Err(LibraryError::NotFound | LibraryError::NoFiles) => return not_found(),
        Err(err) => return ApiError::from(err).into_response(),
    };
    let manager = match manager(&state) {
        Ok(m) => m,
        Err(response) => return response,
    };
    let preferred = candidates::preferred_audio(&state, &p, &file).await;
    let opts = SessionOpts {
        mode: HlsMode::Transcode,
        audio_override: (!preferred.is_empty()).then_some(preferred),
        ..SessionOpts::default()
    };
    match access::start(&state, &manager, &p, &file, opts).await {
        Ok(info) => {
            let server = state
                .config
                .current()
                .section::<ServerConfig>()
                .unwrap_or_default();
            // The client fetches this URL next, so it names the origin that
            // reached us: behind a TLS proxy the listen port is not public.
            let origin = request_origin(&uri, &headers).unwrap_or_else(|| public_origin(&server));
            Json(HlsStartResponse {
                session_id: info.id,
                master_playlist_url: format!("{origin}/api/v1/hls/{}/index.m3u8", info.id),
                status: "ready",
            })
            .into_response()
        }
        Err(error) => error.into_response(),
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HlsTerminateResponse {
    /// `terminated`, or `not_found` when there was no such session.
    status: &'static str,
    session_id: String,
}

/// Ends the caller's session: kills its encoder and removes its files.
/// An unknown session is not an error.
#[utoipa::path(
    delete,
    path = "/api/v1/hls/{session_id}",
    operation_id = "streaming_hls_terminate",
    tag = "hls",
    params(("session_id" = String, Path, description = "Session id")),
    responses(
        (status = 200, description = "Ended, or not found", body = HlsTerminateResponse),
        (status = 401, description = "Not signed in, or a bad media token")
    )
)]
pub(crate) async fn terminate_session(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(session_id): Path<String>,
) -> Response {
    let manager = match manager(&state) {
        Ok(m) => m,
        Err(response) => return response,
    };
    let ended = match Uuid::parse_str(&session_id) {
        Ok(sid) => manager.end(&p, sid).await,
        Err(_) => false,
    };
    Json(HlsTerminateResponse {
        status: if ended { "terminated" } else { "not_found" },
        session_id,
    })
    .into_response()
}

async fn resolve(state: &AppState, p: &Principal, session_id: &str, name: &str) -> Response {
    let manager = match manager(state) {
        Ok(m) => m,
        Err(response) => return response,
    };
    let Ok(sid) = Uuid::parse_str(session_id) else {
        return StreamingError::SessionNotFound.into_response();
    };
    let wait = if name == "index.m3u8" {
        PLAYLIST_WAIT
    } else {
        SEGMENT_WAIT
    };
    match manager.resolve(p, sid, name, wait).await {
        Ok(file) => serve(file).await,
        Err(error) => error.into_response(),
    }
}

/// The session's playlist: the complete VOD playlist of a FULL session, or
/// ffmpeg's growing one, waited for up to 30 s.
#[utoipa::path(
    get,
    path = "/api/v1/hls/{session_id}/index.m3u8",
    operation_id = "streaming_hls_playlist",
    tag = "hls",
    params(("session_id" = String, Path, description = "Session id")),
    responses(
        (status = 200, description = "The playlist", content_type = "application/vnd.apple.mpegurl"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": \"HLS session not found\"}`"),
        (status = 503, description = "`{\"error\": ...}`: the encoder has not written a playlist yet")
    )
)]
pub(crate) async fn master_playlist(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(session_id): Path<String>,
) -> Response {
    resolve(&state, &p, &session_id, "index.m3u8").await
}

/// A segment or subtitle file of the session. A FULL session waits up to
/// 4 s for the encoder (503 with `Retry-After: 1` after that) or moves it
/// when the segment is far from where it is.
#[utoipa::path(
    get,
    path = "/api/v1/hls/{session_id}/{segment}",
    operation_id = "streaming_hls_segment",
    tag = "hls",
    params(
        ("session_id" = String, Path, description = "Session id"),
        ("segment" = String, Path, description = "`segment_NNNNN.ts`, `subs_<track>.vtt`, `subs_<index>.mks`, `subs_<index>.at_<seconds>.vtt` (an embedded text track's cues from 10 s before that position to 120 s after it) or `subs_<index>.full.vtt` (the whole embedded text track, 503 while it is extracted in the background: ask again every few seconds)")
    ),
    responses(
        (status = 200, description = "The file"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 403, description = "`{\"error\": \"Forbidden\"}`: the name leaves the session"),
        (status = 404, description = "`{\"error\": ...}`: no such session or file"),
        (status = 415, description = "`{\"error\": ...}`: an image subtitle asked for as text, or extraction failed"),
        (status = 503, description = "`{\"error\": ...}`: not ready yet; retry after `Retry-After` seconds")
    )
)]
pub(crate) async fn root_segment(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((session_id, segment)): Path<(String, String)>,
) -> Response {
    resolve(&state, &p, &session_id, &segment).await
}

async fn track_file(
    state: &AppState,
    p: &Principal,
    session_id: &str,
    track: &str,
    name: &str,
) -> Response {
    let manager = match manager(state) {
        Ok(m) => m,
        Err(response) => return response,
    };
    let Ok(sid) = Uuid::parse_str(session_id) else {
        return StreamingError::SessionNotFound.into_response();
    };
    match manager.resolve_track(p, sid, track, name).await {
        Ok(file) => serve(file).await,
        Err(error) => error.into_response(),
    }
}

/// A per-track playlist (layouts with track directories).
#[utoipa::path(
    get,
    path = "/api/v1/hls/{session_id}/{track_id}/index.m3u8",
    operation_id = "streaming_hls_variant_playlist",
    tag = "hls",
    params(
        ("session_id" = String, Path, description = "Session id"),
        ("track_id" = String, Path, description = "Track directory")
    ),
    responses(
        (status = 200, description = "The playlist", content_type = "application/vnd.apple.mpegurl"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 403, description = "`{\"error\": \"Forbidden\"}`"),
        (status = 404, description = "`{\"error\": ...}`: no such session or playlist")
    )
)]
pub(crate) async fn variant_playlist(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((session_id, track_id)): Path<(String, String)>,
) -> Response {
    track_file(&state, &p, &session_id, &track_id, "index.m3u8").await
}

/// A segment under a track directory, else at the session's top level.
#[utoipa::path(
    get,
    path = "/api/v1/hls/{session_id}/{track_id}/{segment}",
    operation_id = "streaming_hls_track_segment",
    tag = "hls",
    params(
        ("session_id" = String, Path, description = "Session id"),
        ("track_id" = String, Path, description = "Track directory"),
        ("segment" = String, Path, description = "Segment file name")
    ),
    responses(
        (status = 200, description = "The segment"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 403, description = "`{\"error\": \"Forbidden\"}`"),
        (status = 404, description = "`{\"error\": ...}`: no such session or segment")
    )
)]
pub(crate) async fn track_segment(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((session_id, track_id, segment)): Path<(String, String, String)>,
) -> Response {
    track_file(&state, &p, &session_id, &track_id, &segment).await
}
