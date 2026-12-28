//! Subtitle management REST under `/api/v1/subtitles`: list a file's tracks,
//! search candidates,
//! download a result, upload a file, delete a subtitle, set a track offset,
//! re-sync, rescan sidecars and fetch a season's subtitles. Thin: every
//! operation goes through [`Subtitles`], [`SubtitleSearch`] or [`Library`].
//!
//! Auth follows Elixir's `LiveView` handlers: search and viewing are open to
//! signed-in users; the mutations (download, upload, delete, offset, resync,
//! rescan, season fetch) require an editor (`can_update_media?`). A media
//! file the caller may not see is the same 404 as a missing one.

#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine as _;
use mydia_core::error::ErrorKind;
use mydia_http::auth::{AtLeast, CurrentUser, EditorUser};
use mydia_http::{ApiError, AppState};
use mydia_jobs::Jobs;
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use serde::{Deserialize, Serialize};
use utoipa::{OpenApi, ToSchema};
use uuid::Uuid;

use crate::Subtitles;
use crate::api::TrackList;
use crate::candidate::{self, VerifyError};
use crate::jobs::SUBTITLE_SEARCH;
use crate::search::{DownloadError, SearchError, SubtitleSearch};
use crate::tracks::{Track, external_track};
use crate::uploader::UploadOptions;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/files/{media_file_id}/tracks", get(list_tracks))
        .route("/search", post(search))
        .route("/download", post(download))
        .route("/upload", post(upload))
        .route("/{id}", delete(delete_subtitle))
        .route("/offset", put(set_offset))
        .route("/resync", post(resync))
        .route("/rescan", post(rescan))
        .route("/seasons/{season_number}/fetch", post(fetch_season))
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_tracks,
        search,
        download,
        upload,
        delete_subtitle,
        set_offset,
        resync,
        rescan,
        fetch_season
    ),
    components(schemas(
        SearchRequest,
        SearchResponse,
        SearchCandidate,
        SearchProvider,
        DownloadRequest,
        UploadRequest,
        OffsetRequest,
        OffsetResponse,
        ResyncRequest,
        RescanRequest,
        RescanResponse,
        SeasonFetchRequest,
        JobEnqueued,
        TrackList,
        Track
    )),
    tags((name = "subtitles", description = "Subtitles"))
)]
pub(crate) struct Doc;

// ---------------------------------------------------------------- shapes

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesSearchRequest)]
pub(crate) struct SearchRequest {
    /// Media file id.
    media_file_id: String,
    /// ISO 639-1 codes, e.g. `["en", "es"]`.
    languages: Vec<String>,
}

/// A subtitle available from a provider, not yet downloaded.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesSearchCandidate)]
pub(crate) struct SearchCandidate {
    /// Opaque signed handle. Pass to `POST /api/v1/subtitles/download`. Valid 15 minutes.
    token: String,
    /// ISO 639-1 language code.
    language: String,
    /// Provider's release name, usually the release it matches.
    release_name: Option<String>,
    format: String,
    rating: Option<f64>,
    download_count: Option<i32>,
    hearing_impaired: bool,
    /// Whether the provider matched this subtitle by media file hash.
    hash_match: bool,
    score: i32,
    provider_name: String,
}

/// Outcome of consulting one subtitle provider.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesSearchProvider)]
pub(crate) struct SearchProvider {
    name: String,
    quota_remaining: Option<i32>,
    quota_total: Option<i32>,
    /// Null when the provider answered; a message when it did not.
    error: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesSearchResponse)]
pub(crate) struct SearchResponse {
    results: Vec<SearchCandidate>,
    providers: Vec<SearchProvider>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesDownloadRequest)]
pub(crate) struct DownloadRequest {
    /// Media file id the search was run for.
    media_file_id: String,
    /// The candidate's signed token from `POST /api/v1/subtitles/search`.
    token: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesUploadRequest)]
pub(crate) struct UploadRequest {
    /// Media file id the subtitle belongs to.
    media_file_id: String,
    /// ISO 639-1 code (e.g. `en`).
    language: String,
    /// The subtitle file's bytes, base64 encoded.
    content_base64: String,
    #[serde(default)]
    forced: bool,
    #[serde(default)]
    hearing_impaired: bool,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesOffsetRequest)]
pub(crate) struct OffsetRequest {
    media_file_id: String,
    /// A stream index (embedded) or a subtitle id (external).
    track_ref: String,
    /// Milliseconds to shift every cue; positive shows the subtitle later.
    offset_ms: i32,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesOffsetResponse)]
pub(crate) struct OffsetResponse {
    track_ref: String,
    offset_ms: i32,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesResyncRequest)]
pub(crate) struct ResyncRequest {
    media_file_id: String,
    track_ref: String,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesRescanRequest)]
pub(crate) struct RescanRequest {
    media_file_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesRescanResponse)]
pub(crate) struct RescanResponse {
    /// Sidecars adopted with `origin: sidecar`.
    adopted: u64,
    /// Rows whose file is gone, deleted with their settings.
    reaped: u64,
    /// Sidecars skipped (unreadable, unrecognized or duplicate).
    skipped: u64,
    errors: Vec<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[schema(as = SubtitlesSeasonFetchRequest)]
pub(crate) struct SeasonFetchRequest {
    /// Show id.
    media_item_id: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SubtitlesJobEnqueued)]
pub(crate) struct JobEnqueued {
    job_id: i64,
    conflict: bool,
}

// --------------------------------------------------------------- helpers

fn api_error(kind: ErrorKind, message: impl Into<String>) -> ApiError {
    let code = match kind {
        ErrorKind::NotFound => "not_found",
        ErrorKind::Invalid => "invalid",
        ErrorKind::Unauthorized => "unauthorized",
        ErrorKind::Forbidden => "forbidden",
        ErrorKind::Conflict => "conflict",
        ErrorKind::Unavailable => "unavailable",
        ErrorKind::Internal => "internal",
    };
    ApiError::new(kind, code, message)
}

fn not_found(message: &str) -> ApiError {
    ApiError::not_found(message)
}

/// The visible media file for a caller-supplied id: a malformed, missing or
/// hidden one is the same 404 `Media file not found`.
async fn visible_file(
    state: &AppState,
    p: &mydia_core::auth::Principal,
    raw_id: &str,
) -> Result<PlayableFile, ApiError> {
    let id = Uuid::parse_str(raw_id).map_err(|_| not_found("Media file not found"))?;
    match Library::from_state(state)
        .playable_file(p, FileRef::File(id))
        .await
    {
        Ok(file) => Ok(file),
        Err(LibraryError::NotFound | LibraryError::NoFiles) => {
            Err(not_found("Media file not found"))
        }
        Err(err) => Err(err.into()),
    }
}

fn search_error(err: SearchError) -> ApiError {
    match err {
        SearchError::MediaFileNotFound => not_found("Media file not found"),
        SearchError::InsufficientSearchCriteria => api_error(
            ErrorKind::Invalid,
            "This file has no hash or metadata IDs to search with",
        ),
        SearchError::AllProvidersFailed(_) => {
            api_error(ErrorKind::Unavailable, "All subtitle providers failed")
        }
        SearchError::Internal(message) => {
            tracing::error!(%message, "subtitle search failed");
            api_error(ErrorKind::Internal, "Subtitle search failed")
        }
    }
}

/// `SubtitleEvents.download_error_message/1`: the operator-facing text for a
/// failed download.
fn download_message(err: &DownloadError) -> String {
    match err {
        DownloadError::MediaFileNotFound => "that file is no longer in the library.".into(),
        DownloadError::PathNotResolved => {
            "the file's location on disk could not be resolved.".into()
        }
        DownloadError::AlreadyExists => {
            "there is already a subtitle for that language. Delete it first.".into()
        }
        DownloadError::OwnedByOther(_) => {
            "this file shares its filename with another file in the same folder. Try \
             downloading from that file instead."
                .into()
        }
        DownloadError::InvalidLanguage => "that provider returned an invalid language code.".into(),
        DownloadError::UnsupportedFormat(_) => "that subtitle format is not supported.".into(),
        DownloadError::UnsupportedContent(format) => {
            format!("that subtitle is in {format} format, which Mydia cannot use.")
        }
        DownloadError::UnrecognizedContent => {
            "the provider sent a file that is not a subtitle.".into()
        }
        DownloadError::DownloadFailed(provider) => {
            use crate::providers::ProviderError as E;
            match provider {
                E::RateLimited => {
                    "the provider rate limited the request. Try again shortly.".into()
                }
                E::ServiceUnavailable => "the subtitle provider is unavailable right now.".into(),
                E::InvalidCredentials | E::AuthenticationFailed => {
                    "the provider rejected the request. Check its credentials.".into()
                }
                E::NotFound => "that subtitle is no longer available from the provider.".into(),
                _ => "check the server logs for details.".into(),
            }
        }
        DownloadError::Store(_) | DownloadError::Insert(_) | DownloadError::Internal(_) => {
            "check the server logs for details.".into()
        }
    }
}

fn download_error(err: &DownloadError) -> ApiError {
    if matches!(
        err,
        DownloadError::Store(_) | DownloadError::Insert(_) | DownloadError::Internal(_)
    ) {
        tracing::error!(%err, "subtitle download failed");
    }
    let kind = mydia_core::error::Classify::kind(err);
    api_error(kind, download_message(err))
}

// -------------------------------------------------------------- handlers

/// List a media file's subtitle tracks, as the media pages show them.
///
/// Unlike the player's `/api/player/v1/subtitles/file/{id}` this answers with
/// the player off (`ENABLE_PLAYER=false`) and for an extra, both of which
/// Elixir's media page lists (`Loaders.load_media_file_subtitle_tracks/1`).
#[utoipa::path(
    get,
    path = "/files/{media_file_id}/tracks",
    operation_id = "subtitles_list_tracks",
    tag = "subtitles",
    params(("media_file_id" = String, Path, description = "Media file id")),
    responses(
        (status = 200, description = "Embedded tracks, then sidecars", body = TrackList),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Media file not found, or hidden from the caller")
    )
)]
pub(crate) async fn list_tracks(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(media_file_id): Path<String>,
) -> Result<Json<TrackList>, ApiError> {
    let file = visible_file(&state, &p, &media_file_id).await?;
    let data = Subtitles::from_state(&state).try_tracks(&file).await?;
    Ok(Json(TrackList { data }))
}

/// Search every enabled subtitle provider for a media file.
#[utoipa::path(
    post,
    path = "/search",
    operation_id = "subtitles_search_candidates",
    tag = "subtitles",
    request_body = SearchRequest,
    responses(
        (status = 200, description = "Scored candidates with signed tokens and per-provider status", body = SearchResponse),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "Media file not found, or hidden from the caller"),
        (status = 422, description = "The file has no hash or metadata IDs to search with"),
        (status = 503, description = "Every provider failed")
    )
)]
pub(crate) async fn search(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(body): Json<SearchRequest>,
) -> Result<Json<SearchResponse>, ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let service = SubtitleSearch::from_state(&state);
    let found = service
        .search_candidates(file.id, &body.languages.join(","))
        .await
        .map_err(search_error)?;
    let secret = service.secret_key_base().ok_or_else(|| {
        tracing::error!("secret_key_base is not set; subtitle candidates cannot be signed");
        api_error(ErrorKind::Internal, "Subtitle search failed")
    })?;
    let now = service.now();
    Ok(Json(SearchResponse {
        results: found
            .results
            .iter()
            .map(|r| {
                let result = &r.tagged.result;
                SearchCandidate {
                    token: candidate::sign(&secret, &r.payload(file.id), now),
                    language: result.language.clone(),
                    release_name: result.file_name.clone(),
                    format: r.format(),
                    rating: result.rating,
                    download_count: result
                        .download_count
                        .map(|n| i32::try_from(n).unwrap_or(i32::MAX)),
                    hearing_impaired: result.hearing_impaired,
                    hash_match: result.moviehash_match,
                    score: i32::try_from(r.score).unwrap_or(i32::MAX),
                    provider_name: if r.tagged.provider_name.is_empty() {
                        "Unknown".to_owned()
                    } else {
                        r.tagged.provider_name.clone()
                    },
                }
            })
            .collect(),
        providers: found
            .providers
            .into_iter()
            .map(|p| SearchProvider {
                name: p.name,
                quota_remaining: p.quota_remaining,
                quota_total: p.quota_total,
                error: p.error,
            })
            .collect(),
    }))
}

/// Download a subtitle candidate returned by `POST /api/v1/subtitles/search`.
#[utoipa::path(
    post,
    path = "/download",
    operation_id = "subtitles_download_subtitle",
    tag = "subtitles",
    request_body = DownloadRequest,
    responses(
        (status = 201, description = "The downloaded track", body = Track),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Media file not found, or hidden from the caller"),
        (status = 409, description = "A subtitle for that language already exists, or another file owns the name"),
        (status = 422, description = "Invalid or expired token, or an unsupported/invalid subtitle")
    )
)]
pub(crate) async fn download(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<DownloadRequest>,
) -> Result<(StatusCode, Json<Track>), ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let service = SubtitleSearch::from_state(&state);
    let secret = service.secret_key_base().ok_or_else(|| {
        tracing::error!("secret_key_base is not set; subtitle candidates cannot be signed");
        api_error(ErrorKind::Internal, "Subtitle search failed")
    })?;
    let payload = candidate::verify(&secret, &body.token, file.id, service.now()).map_err(|e| {
        let message = match e {
            VerifyError::Expired => "These search results expired. Search again.",
            VerifyError::MediaFileMismatch => {
                "This result is not valid for this file. Search again."
            }
            VerifyError::Invalid => "This result is not valid. Search again.",
        };
        api_error(ErrorKind::Invalid, message)
    })?;
    let row = service
        .download(&payload, file.id)
        .await
        .map_err(|err| download_error(&err))?;
    Ok((StatusCode::CREATED, Json(external_track(&row))))
}

/// Upload a subtitle file for a media file. The bytes decide the format.
#[utoipa::path(
    post,
    path = "/upload",
    operation_id = "subtitles_upload_subtitle",
    tag = "subtitles",
    request_body = UploadRequest,
    responses(
        (status = 201, description = "The uploaded track", body = Track),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media, or the library path is read-only"),
        (status = 404, description = "Media file not found, or hidden from the caller"),
        (status = 409, description = "A subtitle for that language exists, another file owns the name, or identical content is already stored"),
        (status = 422, description = "Invalid language, unrecognized/unsupported subtitle bytes, or an unresolved path")
    )
)]
pub(crate) async fn upload(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<UploadRequest>,
) -> Result<(StatusCode, Json<Track>), ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let content = base64::engine::general_purpose::STANDARD
        .decode(&body.content_base64)
        .map_err(|_| api_error(ErrorKind::Invalid, "Invalid base64 subtitle content"))?;
    let saved = Subtitles::from_state(&state)
        .upload(
            file.id,
            &content,
            UploadOptions {
                language: body.language,
                forced: body.forced,
                hearing_impaired: body.hearing_impaired,
            },
        )
        .await
        .map_err(ApiError::from)?;
    Ok((StatusCode::CREATED, Json(external_track(&saved))))
}

/// Delete a sidecar subtitle row and its stored file (and its timing offset).
#[utoipa::path(
    delete,
    path = "/{id}",
    operation_id = "subtitles_delete_subtitle",
    tag = "subtitles",
    params(("id" = String, Path, description = "Subtitle id")),
    responses(
        (status = 204, description = "Deleted"),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Subtitle not found, or its media file is hidden from the caller"),
        (status = 500, description = "The subtitle file could not be deleted")
    )
)]
pub(crate) async fn delete_subtitle(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let subtitle_id = Uuid::parse_str(&id).map_err(|_| not_found("Subtitle not found"))?;
    let service = Subtitles::from_state(&state);
    let Some(file_id) = service
        .subtitle_media_file(subtitle_id)
        .await
        .map_err(ApiError::from)?
    else {
        return Err(not_found("Subtitle not found"));
    };
    match Library::from_state(&state)
        .playable_file(&p, FileRef::File(file_id))
        .await
    {
        Ok(_) => {}
        Err(LibraryError::NotFound | LibraryError::NoFiles) => {
            return Err(not_found("Subtitle not found"));
        }
        Err(err) => return Err(err.into()),
    }
    service
        .delete_subtitle(subtitle_id)
        .await
        .map_err(|err| match err {
            crate::SubtitlesError::SubtitleNotFound => not_found("Subtitle not found"),
            other => ApiError::from(other),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

/// Store a timing correction for one subtitle track (`TrackSettings.set_offset/3`).
#[utoipa::path(
    put,
    path = "/offset",
    operation_id = "subtitles_set_offset",
    tag = "subtitles",
    request_body = OffsetRequest,
    responses(
        (status = 200, description = "The stored offset", body = OffsetResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Media file not found, or hidden from the caller"),
        (status = 422, description = "Invalid track ref or offset outside +-600000 ms")
    )
)]
pub(crate) async fn set_offset(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<OffsetRequest>,
) -> Result<Json<OffsetResponse>, ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let (track_ref, offset_ms) = Subtitles::from_state(&state)
        .set_offset(file.id, &body.track_ref, body.offset_ms)
        .await
        .map_err(|err| match err {
            crate::SubtitlesError::Invalid(message) => api_error(ErrorKind::Invalid, message),
            other => ApiError::from(other),
        })?;
    Ok(Json(OffsetResponse {
        track_ref,
        offset_ms,
    }))
}

/// Queue a timing re-sync for one subtitle track.
#[utoipa::path(
    post,
    path = "/resync",
    operation_id = "subtitles_resync_subtitle",
    tag = "subtitles",
    request_body = ResyncRequest,
    responses(
        (status = 202, description = "Queued (or already queued)", body = JobEnqueued),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Media file not found, or hidden from the caller"),
        (status = 500, description = "Could not start the re-sync")
    )
)]
pub(crate) async fn resync(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<ResyncRequest>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let Some(inserted) = Subtitles::from_state(&state)
        .enqueue_resync(file.id, &body.track_ref)
        .await
    else {
        return Err(api_error(
            ErrorKind::Internal,
            "Could not start the re-sync.",
        ));
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}

/// Reconcile a media file's sidecar subtitle rows against the directory.
#[utoipa::path(
    post,
    path = "/rescan",
    operation_id = "subtitles_rescan_subtitles",
    tag = "subtitles",
    request_body = RescanRequest,
    responses(
        (status = 200, description = "The reconciliation tally", body = RescanResponse),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Media file not found, or hidden from the caller")
    )
)]
pub(crate) async fn rescan(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Json(body): Json<RescanRequest>,
) -> Result<Json<RescanResponse>, ApiError> {
    let file = visible_file(&state, &p, &body.media_file_id).await?;
    let tally = Library::from_state(&state)
        .reconcile_sidecars_for_files(&[file.id])
        .await;
    Ok(Json(RescanResponse {
        adopted: tally.adopted as u64,
        reaped: tally.reaped as u64,
        skipped: tally.skipped as u64,
        errors: tally.errors,
    }))
}

/// Queue `Mydia.Jobs.SubtitleSearch` to fill in a season's missing subtitle
/// languages (`SubtitleEvents.fetch_season_subtitles/2`).
#[utoipa::path(
    post,
    path = "/seasons/{season_number}/fetch",
    operation_id = "subtitles_fetch_season_subtitles",
    tag = "subtitles",
    params(("season_number" = i32, Path, description = "Season number")),
    request_body = SeasonFetchRequest,
    responses(
        (status = 202, description = "Queued (or already queued)", body = JobEnqueued),
        (status = 401, description = "Not signed in"),
        (status = 403, description = "May not edit media"),
        (status = 404, description = "Media item not found, or hidden from the caller"),
        (status = 500, description = "Could not queue the season fetch")
    )
)]
pub(crate) async fn fetch_season(
    State(state): State<AppState>,
    AtLeast(p): EditorUser,
    Path(season_number): Path<i32>,
    Json(body): Json<SeasonFetchRequest>,
) -> Result<(StatusCode, Json<JobEnqueued>), ApiError> {
    let media_item_id =
        Uuid::parse_str(&body.media_item_id).map_err(|_| not_found("Media item not found"))?;
    match Library::from_state(&state)
        .item_for(&p, media_item_id)
        .await
    {
        Ok(_) => {}
        Err(LibraryError::NotFound) => return Err(not_found("Media item not found")),
        Err(err) => return Err(err.into()),
    }
    let jobs = state
        .services
        .get::<Jobs>()
        .ok_or_else(|| api_error(ErrorKind::Internal, "jobs service unavailable"))?;
    let inserted = jobs
        .insert(SUBTITLE_SEARCH.new_job(serde_json::json!({
            "mode": "season",
            "media_item_id": media_item_id.to_string(),
            "season_number": season_number,
        })))
        .await
        .map_err(|err| api_error(ErrorKind::Internal, err.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(JobEnqueued {
            job_id: inserted.job.id,
            conflict: inserted.conflict,
        }),
    ))
}
