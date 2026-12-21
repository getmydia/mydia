//! Byte streams over p2p (`Mydia.P2p.Server.handle_hls_stream/3` and
//! `Mydia.P2p.FileStream`). The request's `session_id` says what is read:
//!
//! - `direct:<file_id>`: the media file, ranged (direct play);
//! - `download:<job_id>`: a finished offline-download transcode;
//! - `artwork:<name>`: a hosted poster;
//! - anything else: a file of the caller's HLS session.
//!
//! Every stream needs a valid access token (401 `Unauthorized` otherwise),
//! and what it reads goes through the caller's restrictions: a file or job
//! the caller may not see answers exactly as a missing one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use mydia_core::auth::Principal;
use mydia_http::AppState;
use mydia_library::storage::{Source, StorageErrorKind, redact};
use mydia_library::{FileRef, Library, LibraryError};
use mydia_p2p_core::{HlsRequest, HlsResponseHeader};
use mydia_streaming::StreamingError;
use mydia_streaming::direct::{DirectSessions, SessionStart};
use mydia_streaming::downloads::{self, DownloadError};
use mydia_streaming::hls::files;
use mydia_streaming::hls::manager::{HlsManager, SEGMENT_WAIT};
use uuid::Uuid;

use super::handler::{HlsBody, HlsReply};
use crate::config::RemoteAccess;

/// How long a session's playlist is waited for: a cold software
/// transcode can take long to write its first one (`@session_ready_timeout`).
pub const SESSION_READY_TIMEOUT: Duration = Duration::from_mins(2);

/// The answer to one stream request.
pub async fn respond(state: &AppState, req: &HlsRequest) -> HlsReply {
    if !state
        .services
        .get::<RemoteAccess>()
        .is_some_and(|remote| remote.enabled())
    {
        tracing::info!("P2P Request: HLS stream refused, remote access is disabled");
        return error(403, "Remote access is disabled");
    }
    let Some(p) = super::principal(state, req.auth_token.as_deref()).await else {
        tracing::warn!("HLS auth failed");
        return error(401, "Unauthorized");
    };
    let id = req.session_id.as_str();
    if let Some(file_id) = id.strip_prefix("direct:") {
        direct(state, &p, file_id, req).await
    } else if let Some(job_id) = id.strip_prefix("download:") {
        download(state, &p, job_id, req).await
    } else if let Some(name) = id.strip_prefix("artwork:") {
        match Library::from_state(state).artwork_file(name) {
            Some(path) => file(&path, req).await,
            None => error(404, "Not found"),
        }
    } else {
        session(state, &p, req).await
    }
}

/// `handle_direct_stream/6`: the file if the caller may see it, tracked as
/// a direct play session.
async fn direct(state: &AppState, p: &Principal, file_id: &str, req: &HlsRequest) -> HlsReply {
    let not_found = || error(404, "Media file not found");
    let Ok(file_id) = Uuid::parse_str(file_id) else {
        return not_found();
    };
    let library = Library::from_state(state);
    let media = match library.playable_file(p, FileRef::File(file_id)).await {
        Ok(media) => media,
        Err(LibraryError::NotFound | LibraryError::NoFiles) => {
            tracing::warn!("Direct stream: media file {file_id} not found");
            return not_found();
        }
        Err(err) => {
            tracing::error!(%err, "Direct stream: media file {file_id} could not be loaded");
            return error(500, "Internal error");
        }
    };
    let Ok(source) = library.file_source(&media).await else {
        tracing::warn!("Direct stream: cannot resolve path for file {file_id}");
        return error(404, "File path not found");
    };
    if !source.exists().await {
        tracing::warn!("Direct stream: file not found at {}", redact(&source.path));
        return error(404, "File not found on disk");
    }
    if let Some(sessions) = state.services.get::<DirectSessions>() {
        match sessions.touch(media.id, p.user_id).await {
            Ok(SessionStart::Started) => {
                tracing::info!("P2P Direct Play started: file={file_id}");
                mydia_streaming::playback::publish_started(&state.events, p.user_id, &media);
            }
            Ok(SessionStart::Existing) => {}
            Err(error) => tracing::warn!(%error, "failed to start direct play session tracker"),
        }
    } else {
        tracing::warn!("no direct play session tracker registered");
    }
    match source.local_path() {
        Some(path) => file(&path, req).await,
        None => storage(&source, req).await,
    }
}

/// `handle_download_stream/5`: a ready job's output, if the caller may see
/// its file.
async fn download(state: &AppState, p: &Principal, job_id: &str, req: &HlsRequest) -> HlsReply {
    let job = match downloads::accessible_job(state, p, job_id).await {
        Ok(job) => job.row,
        Err(DownloadError::JobNotFound) => {
            tracing::warn!("Download stream: job {job_id} not found");
            return error(404, "Job not found");
        }
        Err(err) => {
            tracing::error!(%err, "Download stream: job {job_id} could not be loaded");
            return error(500, "Internal error");
        }
    };
    match job.output_path.as_deref() {
        Some(path) if job.status == "ready" && Path::new(path).exists() => {
            file(Path::new(path), req).await
        }
        _ => {
            tracing::warn!("Download stream: job {job_id} not ready");
            error(503, "Job not ready")
        }
    }
}

/// `handle_hls_session_stream/4`: a file of the caller's session. The
/// playlist waits up to [`SESSION_READY_TIMEOUT`] for the encoder, a
/// segment up to [`SEGMENT_WAIT`].
async fn session(state: &AppState, p: &Principal, req: &HlsRequest) -> HlsReply {
    let not_found = || {
        tracing::warn!("HLS session not found: {}", req.session_id);
        error(404, "Session not found")
    };
    let (Ok(sid), Some(manager)) = (
        Uuid::parse_str(&req.session_id),
        state.services.get::<HlsManager>(),
    ) else {
        return not_found();
    };
    let wait = if req.path == "index.m3u8" {
        SESSION_READY_TIMEOUT
    } else {
        SEGMENT_WAIT
    };
    match manager.resolve(p, sid, &req.path, wait).await {
        Ok(found) => file(&found.path, req).await,
        Err(StreamingError::SessionNotFound) => not_found(),
        Err(err) => {
            let (status, message) = session_file_error(&err);
            match status {
                404 | 403 | 415 => tracing::warn!("HLS file unavailable: {err}"),
                _ => tracing::debug!("HLS file unavailable: {err}"),
            }
            error(status, message)
        }
    }
}

/// `session_file_error/1`: the status and text a session file that cannot
/// be served answers with. p2p carries no `Retry-After`, so the player
/// retries a 503 on its own interval.
pub fn session_file_error(err: &StreamingError) -> (u16, &'static str) {
    match err {
        StreamingError::PathTraversal => (403, "Forbidden"),
        StreamingError::ImageSubtitle => (415, "Image-based subtitles cannot be converted to text"),
        StreamingError::SubtitlePending => (503, "Subtitle not ready"),
        StreamingError::SubtitleFailed => (415, "Subtitle track could not be extracted"),
        StreamingError::SegmentNotReady => (503, "Segment not ready"),
        StreamingError::PlaylistTimeout => (503, "Transcoding not ready"),
        StreamingError::SessionNotFound => (404, "Session not found"),
        _ => (404, "Not found"),
    }
}

/// `StorageStream.stream/4`: an object's bytes, read from storage in
/// chunks. Ranges as Elixir's `StorageStream`: a start at or past the
/// object's end is 416 `Range not satisfiable`.
async fn storage(source: &Source, req: &HlsRequest) -> HlsReply {
    let size = match source.stat().await {
        Ok(entry) => entry.size,
        Err(err) if err.kind == StorageErrorKind::NotFound => return error(404, "Not found"),
        Err(err) => {
            tracing::warn!(path = %source.path, error = %err, "Storage stream: object stat failed");
            return error(502, "Storage unavailable");
        }
    };
    let content_type = files::content_type(&source.path).to_owned();
    let cache_control = cache_control(Path::new(&source.path));
    let body = |offset, length| HlsBody::Storage {
        source: source.clone(),
        offset,
        length,
    };
    if req.range_start.is_none() && req.range_end.is_none() {
        return HlsReply {
            header: HlsResponseHeader {
                status: 200,
                content_type,
                content_length: size,
                content_range: None,
                cache_control,
            },
            body: body(0, size),
        };
    }
    let start = req.range_start.unwrap_or(0);
    let end = size
        .checked_sub(1)
        .map(|last| req.range_end.map_or(last, |end| end.min(last)));
    match end.filter(|end| start <= *end) {
        Some(end) => HlsReply {
            header: HlsResponseHeader {
                status: 206,
                content_type,
                content_length: end - start + 1,
                content_range: Some(format!("bytes {start}-{end}/{size}")),
                cache_control,
            },
            body: body(start, end - start + 1),
        },
        None => error(416, "Range not satisfiable"),
    }
}

/// `FileStream.stream_file/4`: `path` whole (200) or, when the request
/// names a range, `bytes start-end/size` (206), the end clamped to the
/// file. A range the file cannot satisfy is a 416 with `bytes */size`, as
/// over HTTP.
pub async fn file(path: &Path, req: &HlsRequest) -> HlsReply {
    let size = match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return error(404, "Not found"),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!("HLS file not found: {}", path.display());
            return error(404, "Not found");
        }
        Err(err) => {
            tracing::warn!("HLS file error: {err}");
            return error(500, "Internal error");
        }
    };
    let content_type = files::content_type(&path.to_string_lossy()).to_owned();
    let cache_control = cache_control(path);
    let body = |offset, length| HlsBody::File {
        path: PathBuf::from(path),
        offset,
        length,
    };
    if req.range_start.is_none() && req.range_end.is_none() {
        return HlsReply {
            header: HlsResponseHeader {
                status: 200,
                content_type,
                content_length: size,
                content_range: None,
                cache_control,
            },
            body: body(0, size),
        };
    }
    let start = req.range_start.unwrap_or(0);
    let end = size
        .checked_sub(1)
        .map(|last| req.range_end.map_or(last, |end| end.min(last)));
    match end.filter(|end| start <= *end) {
        Some(end) => HlsReply {
            header: HlsResponseHeader {
                status: 206,
                content_type,
                content_length: end - start + 1,
                content_range: Some(format!("bytes {start}-{end}/{size}")),
                cache_control,
            },
            body: body(start, end - start + 1),
        },
        None => HlsReply {
            header: HlsResponseHeader {
                status: 416,
                content_type: "text/plain".to_owned(),
                content_length: 0,
                content_range: Some(format!("bytes */{size}")),
                cache_control: None,
            },
            body: HlsBody::Bytes(Vec::new()),
        },
    }
}

/// `HlsResponse.cache_control/1`: playlists and subtitles revalidate,
/// segments keep a day, anything else says nothing.
fn cache_control(path: &Path) -> Option<String> {
    match path.extension().and_then(|e| e.to_str()) {
        Some("m3u8" | "vtt" | "mks") => Some("no-cache".to_owned()),
        Some("ts") => Some("max-age=86400".to_owned()),
        _ => None,
    }
}

/// `HlsResponse.send_error/4`: a `text/plain` header and the message.
pub fn error(status: u16, message: &str) -> HlsReply {
    HlsReply {
        header: HlsResponseHeader {
            status,
            content_type: "text/plain".to_owned(),
            content_length: message.len() as u64,
            content_range: None,
            cache_control: None,
        },
        body: HlsBody::Bytes(message.as_bytes().to_vec()),
    }
}
