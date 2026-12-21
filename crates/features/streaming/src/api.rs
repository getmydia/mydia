//! Stream routes. Thin: files come from [`Library::playable_file`], which
//! applies the caller's restrictions, so a hidden file is the same 404 as a
//! missing one.
//!
//! - `GET /api/v1/stream/{file,movie,episode}/{id}` and `/api/v1/stream/{id}`
//!   (`StreamController`, [`StreamUser`]: a session, bearer, API key or a
//!   media token with `stream`). With `DIRECT_PLAY` the file is served ranged
//!   (`x-streaming-mode: direct`) and the viewer's direct play session is
//!   refreshed. `REMUX` streams fragmented MP4 (chunked, no ranges);
//!   `HLS_COPY` and `TRANSCODE` start (or reuse) the viewer's HLS session
//!   and redirect to its playlist (`?resolve=json`: `{hls_url, duration}`).
//!   No `strategy`, or an unknown one, auto-detects with [`compat::decide`]
//!   against the `X-Mydia-Device-Profile` header, then takes one of the
//!   above.
//! - `GET /api/v1/stream/{content_type}/{id}/candidates` (same auth): the
//!   prioritized candidates and the file's metadata, for the player to pick
//!   a strategy from.
//! - `GET /stream/{token}/{filename}` (`StreamLinkController`, browser
//!   route): the token is the credential. Every failure is a bare 404.
//! - `POST /api/v1/streaming/stream-link` (`CurrentUser`): a stream link for
//!   a file the caller may play, for the web UI.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mydia_core::auth::Principal;
use mydia_core::error::ErrorKind;
use mydia_http::auth::{Authenticator, CurrentUser};
use mydia_http::media_auth::{MediaUser, StreamUser};
use mydia_http::{ApiError, AppState};
use mydia_library::storage::{Source, redact_text};
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use mydia_media::Tools;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::candidates::{self, Candidate, ResolveError, StreamingMetadata};
use crate::compat::{self, Decision};
use crate::direct::{self, DirectSessions, SessionStart};
use crate::error::StreamingError;
use crate::hls::audio;
use crate::hls::manager::{HlsManager, HlsMode, SessionOpts};
use crate::hls::plan::StreamPlan;
use crate::playback;
use crate::profile::DeviceProfile;
use crate::remux;
use crate::stream_link::{self, StreamLink};

/// Routes under `/api/v1/streaming`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/stream-link", post(create_stream_link))
}

/// The Elixir stream routes, with full paths.
pub(crate) fn legacy_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/stream/file/{id}", get(stream_file))
        .route("/api/v1/stream/movie/{id}", get(stream_movie))
        .route("/api/v1/stream/episode/{id}", get(stream_episode))
        .route("/api/v1/stream/{id}", get(stream_any))
        .route(
            "/api/v1/stream/{content_type}/{id}/candidates",
            get(stream_candidates),
        )
}

/// Elixir's `DeviceProfile` plug reads this header.
const DEVICE_PROFILE_HEADER: &str = "x-mydia-device-profile";

/// `GET /stream/{token}/{filename}`.
pub(crate) fn browser_routes() -> Router<AppState> {
    Router::new().route("/stream/{token}/{filename}", get(stream_link_file))
}

#[derive(OpenApi)]
#[openapi(
    paths(create_stream_link),
    components(schemas(StreamLinkRequest, StreamLinkResponse)),
    tags((name = "streaming", description = "Playback"))
)]
pub(crate) struct Doc;

#[derive(OpenApi)]
#[openapi(
    paths(stream_file, stream_movie, stream_episode, stream_any, stream_candidates),
    components(schemas(CandidatesResponse)),
    tags((name = "stream", description = "Elixir stream API"))
)]
pub(crate) struct LegacyDoc;

/// Query parameters of the stream routes.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StreamParams {
    /// `DIRECT_PLAY`, `REMUX`, `HLS_COPY` or `TRANSCODE`, as chosen from the
    /// candidates; absent (or unknown) auto-detects.
    strategy: Option<String>,
    /// `json`: an HLS strategy answers `{hls_url, duration}` instead of a
    /// redirect (browsers cannot follow one through `fetch`).
    resolve: Option<String>,
}

/// What a legacy stream route names, with its Elixir 404 texts.
#[derive(Debug, Clone, Copy)]
enum Target {
    File,
    Movie,
    Episode,
}

impl Target {
    fn file_ref(self, id: Uuid) -> FileRef {
        match self {
            Target::File => FileRef::File(id),
            Target::Movie => FileRef::Movie(id),
            Target::Episode => FileRef::Episode(id),
        }
    }

    fn not_found(self) -> &'static str {
        match self {
            Target::File => "Media file not found",
            Target::Movie => "Movie not found",
            Target::Episode => "Episode not found",
        }
    }

    fn no_files(self) -> &'static str {
        match self {
            // Unreachable: a file reference never lacks files.
            Target::File => "Media file not found",
            Target::Movie => "No media files available for this movie",
            Target::Episode => "No media files available for this episode",
        }
    }
}

/// Resolves the target, then routes on `strategy`. A malformed id is a 404
/// like a missing one (as Elixir on SQLite; Postgres fails the cast with a
/// 400 there).
async fn stream(
    state: &AppState,
    p: &Principal,
    target: Target,
    id: &str,
    params: StreamParams,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let Ok(id) = Uuid::parse_str(id) else {
        return direct::error(StatusCode::NOT_FOUND, target.not_found());
    };
    let library = Library::from_state(state);
    let file = match library.playable_file(p, target.file_ref(id)).await {
        Ok(file) => file,
        Err(LibraryError::NotFound) => {
            return direct::error(StatusCode::NOT_FOUND, target.not_found());
        }
        Err(LibraryError::NoFiles) => {
            return direct::error(StatusCode::NOT_FOUND, target.no_files());
        }
        Err(err) => return ApiError::from(err).into_response(),
    };
    let source = match direct::source(&library, &file).await {
        Ok(source) => source,
        Err(response) => return response,
    };
    // `Candidates.ensure_codec_info/1`: a never-analyzed file is probed before
    // the strategy is chosen, as `stream_media_file/2` does after storage.
    let file = library.ensure_codec_info(file).await;
    let (strategy, reason) = match params.strategy.as_deref() {
        Some(s @ ("DIRECT_PLAY" | "REMUX")) => (s, String::new()),
        Some("HLS_COPY") => (
            "HLS_COPY",
            "Client selected HLS with stream copy".to_owned(),
        ),
        Some("TRANSCODE") => ("TRANSCODE", "Client selected transcoding".to_owned()),
        // None or unknown: `route_with_auto_detection/3`.
        _ => auto_detect(&file, headers),
    };
    match strategy {
        "REMUX" => return remux(state, p, &file, &source, method, headers).await,
        "HLS_COPY" => {
            return hls_session(state, p, &file, HlsMode::Copy, &reason, &params).await;
        }
        "TRANSCODE" => {
            return hls_session(state, p, &file, HlsMode::Transcode, &reason, &params).await;
        }
        _ => {}
    }
    // A HEAD request only probes headers: it must not create a session row
    // or record a play (`stream_file_direct/3` guards on `method != "HEAD"`).
    if *method != Method::HEAD {
        if let Some(sessions) = state.services.get::<DirectSessions>() {
            match sessions.touch(file.id, p.user_id).await {
                Ok(SessionStart::Started) => {
                    playback::publish_started(&state.events, p.user_id, &file);
                }
                Ok(SessionStart::Existing) => {}
                Err(error) => {
                    tracing::warn!(%error, "failed to start direct play session tracker");
                }
            }
        } else {
            tracing::warn!("no direct play session tracker registered");
        }
    }
    direct::send_ranged(&source, method, headers, HeaderMap::new()).await
}

/// `REMUX`: chunked fragmented MP4 from ffmpeg, no ranges
/// (`StreamController.stream_file_remux/3`). HEAD answers the headers only,
/// without starting ffmpeg. The viewer's `remux` session row is refreshed
/// with an access re-check every 30 s; losing access ends the response.
async fn remux(
    state: &AppState,
    p: &Principal,
    file: &PlayableFile,
    source: &Source,
    method: &Method,
    headers: &HeaderMap,
) -> Response {
    let mut response = Response::new(Body::empty());
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    response
        .headers_mut()
        .insert("x-streaming-mode", HeaderValue::from_static("remux"));
    if method == Method::HEAD {
        return response;
    }
    let input = match source.input().await {
        Ok(input) => input,
        Err(error) => {
            tracing::error!(
                file_id = %file.id,
                path = %source.path,
                error = %redact_text(&error.to_string()),
                "cannot open media file for remux"
            );
            return remux_failure(StatusCode::BAD_GATEWAY, "Failed to start streaming");
        }
    };
    let Ok(tools) = Tools::from_env() else {
        tracing::error!("ffmpeg is not installed, cannot remux {}", file.id);
        return remux_failure(StatusCode::INTERNAL_SERVER_ERROR, "Streaming not available");
    };
    let preferred = candidates::preferred_audio(state, p, file).await;
    let (configured, prefer_default) = audio::configured(&state.config.current());
    let audio_index = audio::select(file, Some(&preferred), None, &configured, prefer_default);
    let profile = device_profile(headers);
    let transcode_audio = compat::remux_audio_needs_encode(file, audio_index, &profile);
    // `get_duration_for_remux/2`: metadata first, else a fresh probe, so the
    // fMP4 `moov` carries the real duration (`-t <duration - seek>`).
    let duration = remux::duration_for_remux(&tools, file, &input).await;
    let plan = StreamPlan::for_remux(file, audio_index, transcode_audio);
    let sessions = state.services.get::<DirectSessions>();
    if let Some(sessions) = &sessions {
        match sessions.touch_remux(file.id, p.user_id, plan).await {
            Ok(SessionStart::Started) => playback::publish_started(&state.events, p.user_id, file),
            Ok(SessionStart::Existing) => {}
            Err(error) => tracing::warn!(%error, "failed to start remux session tracker"),
        }
    }
    let heartbeat: remux::Heartbeat = {
        let (state, user_id, file_id) = (state.clone(), p.user_id, file.id);
        Arc::new(move || {
            let (state, sessions) = (state.clone(), sessions.clone());
            Box::pin(async move {
                if let Some(sessions) = &sessions
                    && let Err(error) = sessions.touch_kind(file_id, user_id, "remux").await
                {
                    tracing::warn!(%error, "failed to refresh remux session");
                }
                still_allowed(&state, user_id, file_id).await
            })
        })
    };
    let watch = remux::Watch {
        heartbeat: Some(heartbeat),
        ..remux::Watch::default()
    };
    match remux::stream_watched(
        &tools,
        file,
        &input,
        audio_index,
        transcode_audio,
        duration,
        watch,
    ) {
        Ok(body) => {
            *response.body_mut() = body;
            response
        }
        Err(error) => {
            tracing::error!(
                error = %redact_text(&error.to_string()),
                file_id = %file.id,
                "failed to start remux"
            );
            remux_failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to start streaming",
            )
        }
    }
}

fn remux_failure(status: StatusCode, message: &str) -> Response {
    direct::error(status, message)
}

/// The caller's `X-Mydia-Device-Profile` header, or the browser default.
fn device_profile(headers: &HeaderMap) -> DeviceProfile {
    DeviceProfile::parse(
        headers
            .get(DEVICE_PROFILE_HEADER)
            .and_then(|v| v.to_str().ok()),
    )
}

/// The remux access re-check (`recheck_remux_access/2`): the user as they
/// are now (a deleted user is gone) against the file with their current
/// restrictions. A failed lookup keeps the stream running.
async fn still_allowed(state: &AppState, user_id: Uuid, file_id: Uuid) -> bool {
    let Some(auth) = state.services.get::<dyn Authenticator>() else {
        return true;
    };
    let principal = match auth.stream_link(user_id).await {
        Ok(Some(p)) => p,
        Ok(None) => return false,
        Err(_) => return true,
    };
    match Library::from_state(state)
        .playable_file(&principal, FileRef::File(file_id))
        .await
    {
        Err(LibraryError::NotFound | LibraryError::NoFiles) => false,
        Ok(_) | Err(_) => true,
    }
}

/// `HLS_COPY` / `TRANSCODE` (`start_hls_session/4`): starts or reuses the
/// viewer's windowed session and redirects to its playlist, or answers
/// `{hls_url, duration}` for `?resolve=json`.
async fn hls_session(
    state: &AppState,
    p: &Principal,
    file: &PlayableFile,
    mode: HlsMode,
    reason: &str,
    params: &StreamParams,
) -> Response {
    let failed = |reason: &str| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "error": "Transcoding required but failed to start",
                "reason": reason,
                "details": "Unable to start transcoding session. Please try again later.",
            })),
        )
            .into_response()
    };
    let Some(manager) = state.services.get::<HlsManager>() else {
        tracing::error!("no HLS session manager registered");
        return failed(reason);
    };
    tracing::info!(file_id = %file.id, user_id = %p.user_id, mode = mode.as_str(), "starting HLS session");
    let preferred = candidates::preferred_audio(state, p, file).await;
    let opts = SessionOpts {
        mode,
        audio_override: (!preferred.is_empty()).then_some(preferred),
        ..SessionOpts::default()
    };
    let info = match manager.start(p, file, opts).await {
        Ok(info) => info,
        Err(StreamingError::MediaFileNotFound) => {
            return direct::error(StatusCode::NOT_FOUND, "Media file not found");
        }
        Err(error) => {
            tracing::error!(%error, "failed to start HLS session");
            return failed(reason);
        }
    };
    let playlist = format!("/api/v1/hls/{}/index.m3u8?mode={}", info.id, mode.as_str());
    if params.resolve.as_deref() == Some("json") {
        // The duration lets the player show the total time a growing
        // playlist does not carry.
        return Json(serde_json::json!({ "hls_url": playlist, "duration": file.duration }))
            .into_response();
    }
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    if let Ok(location) = HeaderValue::from_str(&playlist) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}

/// The strategy for a request without one, and why: [`compat::decide`]
/// against the device profile header (none or malformed answers as a
/// browser would, as before profiles existed).
fn auto_detect(file: &PlayableFile, headers: &HeaderMap) -> (&'static str, String) {
    let profile = device_profile(headers);
    match compat::decide(file, &profile, compat::server_can_tonemap(file)) {
        Decision::DirectPlay => ("DIRECT_PLAY", String::new()),
        Decision::NeedsRemux => {
            let reason = compat::remux_reason(file);
            tracing::info!(%reason, "auto-detected remux");
            ("REMUX", reason)
        }
        Decision::NeedsTranscoding => {
            let reason = compat::transcoding_reason(file, &profile);
            tracing::info!(%reason, "auto-detected transcoding");
            ("TRANSCODE", reason)
        }
    }
}

/// Streams a media file by id.
#[utoipa::path(
    get,
    path = "/api/v1/stream/file/{id}",
    operation_id = "streaming_stream_file",
    tag = "stream",
    params(("id" = String, Path, description = "Media file id"), StreamParams),
    responses(
        (status = 200, description = "The whole file", content_type = "application/octet-stream"),
        (status = 206, description = "The requested byte range", content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such file, hidden, trashed, or missing on disk"),
        (status = 416, description = "`{\"error\": \"Invalid range request\"}`"),
        (status = 302, description = "`HLS_COPY` or `TRANSCODE`: the session's playlist (`Location`)")
    )
)]
pub(crate) async fn stream_file(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(id): Path<String>,
    Query(params): Query<StreamParams>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    stream(&state, &p, Target::File, &id, params, &method, &headers).await
}

/// Streams the best version file of a movie.
#[utoipa::path(
    get,
    path = "/api/v1/stream/movie/{id}",
    operation_id = "streaming_stream_movie",
    tag = "stream",
    params(("id" = String, Path, description = "Media item id"), StreamParams),
    responses(
        (status = 200, description = "The whole file", content_type = "application/octet-stream"),
        (status = 206, description = "The requested byte range", content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such movie, hidden, or no playable file"),
        (status = 416, description = "`{\"error\": \"Invalid range request\"}`"),
        (status = 302, description = "`HLS_COPY` or `TRANSCODE`: the session's playlist (`Location`)")
    )
)]
pub(crate) async fn stream_movie(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(id): Path<String>,
    Query(params): Query<StreamParams>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    stream(&state, &p, Target::Movie, &id, params, &method, &headers).await
}

/// Streams the best version file of an episode.
#[utoipa::path(
    get,
    path = "/api/v1/stream/episode/{id}",
    operation_id = "streaming_stream_episode",
    tag = "stream",
    params(("id" = String, Path, description = "Episode id"), StreamParams),
    responses(
        (status = 200, description = "The whole file", content_type = "application/octet-stream"),
        (status = 206, description = "The requested byte range", content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such episode, hidden, or no playable file"),
        (status = 416, description = "`{\"error\": \"Invalid range request\"}`"),
        (status = 302, description = "`HLS_COPY` or `TRANSCODE`: the session's playlist (`Location`)")
    )
)]
pub(crate) async fn stream_episode(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(id): Path<String>,
    Query(params): Query<StreamParams>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    stream(&state, &p, Target::Episode, &id, params, &method, &headers).await
}

/// Streams a media file by id (the same as `/api/v1/stream/file/{id}`).
#[utoipa::path(
    get,
    path = "/api/v1/stream/{id}",
    operation_id = "streaming_stream",
    tag = "stream",
    params(("id" = String, Path, description = "Media file id"), StreamParams),
    responses(
        (status = 200, description = "The whole file", content_type = "application/octet-stream"),
        (status = 206, description = "The requested byte range", content_type = "application/octet-stream"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such file, hidden, trashed, or missing on disk"),
        (status = 416, description = "`{\"error\": \"Invalid range request\"}`"),
        (status = 302, description = "`HLS_COPY` or `TRANSCODE`: the session's playlist (`Location`)")
    )
)]
pub(crate) async fn stream_any(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path(id): Path<String>,
    Query(params): Query<StreamParams>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    stream(&state, &p, Target::File, &id, params, &method, &headers).await
}

/// Body of `GET /api/v1/stream/{content_type}/{id}/candidates`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CandidatesResponse {
    /// Most preferred first: the player takes the first it can play.
    candidates: Vec<Candidate>,
    metadata: StreamingMetadata,
}

/// The ways to play a movie, episode or file, best first, with the source's
/// metadata. The player picks the first candidate it can handle and passes
/// its strategy to the stream routes. The `X-Mydia-Device-Profile` header
/// (base64url JSON) says what the client can decode; without one the
/// answer is for a browser.
#[utoipa::path(
    get,
    path = "/api/v1/stream/{content_type}/{id}/candidates",
    operation_id = "streaming_stream_candidates",
    tag = "stream",
    params(
        ("content_type" = String, Path, description = "`movie`, `episode` or `file`"),
        ("id" = String, Path, description = "Media item, episode or media file id"),
    ),
    responses(
        (status = 200, description = "Candidates and metadata", body = CandidatesResponse),
        (status = 400, description = "`{\"error\": ...}`: unknown content type"),
        (status = 401, description = "Not signed in, or a bad media token"),
        (status = 404, description = "`{\"error\": ...}`: no such item, hidden, or no playable file")
    )
)]
pub(crate) async fn stream_candidates(
    State(state): State<AppState>,
    MediaUser(p): StreamUser,
    Path((content_type, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let file = match candidates::resolve_file(&state, &p, &content_type, &id).await {
        Ok(file) => file,
        Err(ResolveError::InvalidContentType) => {
            return direct::error(
                StatusCode::BAD_REQUEST,
                &ResolveError::InvalidContentType.message(),
            );
        }
        Err(ResolveError::Internal(err)) => return ApiError::from(err).into_response(),
        Err(e) => return direct::error(StatusCode::NOT_FOUND, &e.message()),
    };
    let profile = device_profile(&headers);
    let candidate_list =
        candidates::for_profile(&file, &profile, compat::server_can_tonemap(&file));
    let audio = candidates::preferred_audio(&state, &p, &file).await;
    Json(CandidatesResponse {
        candidates: candidate_list,
        metadata: candidates::metadata(&file, audio),
    })
    .into_response()
}

fn bare_not_found() -> Response {
    let mut response = Response::new(Body::from("Not found"));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response
}

/// `StreamLinkController.show/2`: verify the token (no max age), reload the
/// user and an untrashed file they may reach on disk, then serve it ranged
/// with `cache-control: private, no-store` (the URL is a per-user bearer
/// credential). Anything that fails is the same bare 404, so a link holder
/// cannot tell a bad token from a revoked permission or a deleted file.
async fn stream_link_file(
    State(state): State<AppState>,
    Path((token, _filename)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let Some(link) = StreamLink::from_config(&state.config, state.clock.clone()) else {
        return bare_not_found();
    };
    let Some((user_id, file_id)) = link.verify(&token) else {
        return bare_not_found();
    };
    let Some(auth) = state.services.get::<dyn Authenticator>() else {
        return bare_not_found();
    };
    let principal = match auth.stream_link(user_id).await {
        Ok(Some(p)) => p,
        Ok(None) => return bare_not_found(),
        Err(failure) => return failure.into_response(),
    };
    let library = Library::from_state(&state);
    let file = match library
        .playable_file(&principal, FileRef::File(file_id))
        .await
    {
        Ok(file) => file,
        Err(LibraryError::NotFound | LibraryError::NoFiles) => return bare_not_found(),
        Err(err) => return ApiError::from(err).into_response(),
    };
    let Ok(source) = direct::source(&library, &file).await else {
        tracing::warn!(file_id = %file.id, "stream link for media file: file not found");
        return bare_not_found();
    };
    let mut extra = HeaderMap::new();
    let no_store = HeaderValue::from_static("private, no-store");
    extra.insert(header::CACHE_CONTROL, no_store.clone());
    let mut response = direct::send_ranged(&source, &method, &headers, extra).await;
    if response.status() == StatusCode::NOT_FOUND {
        // Gone between the check and the open.
        return bare_not_found();
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    response
}

/// Body of `POST /api/v1/streaming/stream-link`.
#[derive(Debug, Deserialize, ToSchema)]
pub(crate) struct StreamLinkRequest {
    media_file_id: String,
}

/// A stream link: a path relative to the server's origin.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct StreamLinkResponse {
    /// `/stream/<token>/<filename>`.
    url: String,
}

/// A stream link to a file the caller may play, for opening it in an
/// external player. The link carries the caller's identity and never
/// expires; it stops working when the caller loses access.
#[utoipa::path(
    post,
    path = "/stream-link",
    operation_id = "streaming_create_stream_link",
    tag = "streaming",
    request_body = StreamLinkRequest,
    responses(
        (status = 200, description = "The link", body = StreamLinkResponse),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "No such file, trashed, or hidden from the caller")
    )
)]
pub(crate) async fn create_stream_link(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(body): Json<StreamLinkRequest>,
) -> Result<Json<StreamLinkResponse>, ApiError> {
    let not_found = || ApiError::not_found("Media file not found");
    let id = Uuid::parse_str(&body.media_file_id).map_err(|_| not_found())?;
    let file = match Library::from_state(&state)
        .playable_file(&p, FileRef::File(id))
        .await
    {
        Ok(file) => file,
        Err(LibraryError::NotFound | LibraryError::NoFiles) => return Err(not_found()),
        Err(err) => return Err(err.into()),
    };
    let link = StreamLink::from_config(&state.config, state.clock.clone()).ok_or_else(|| {
        ApiError::new(
            ErrorKind::Internal,
            "internal",
            "`server.secret_key_base` is not set",
        )
    })?;
    Ok(Json(StreamLinkResponse {
        url: link.url(p.user_id, file.id, &stream_link::display_name(&file)),
    }))
}
