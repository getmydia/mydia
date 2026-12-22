//! Errors of the streaming service API (HLS sessions).

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use mydia_core::error::{Classify, ErrorKind};
use mydia_library::storage::redact_text;
use mydia_media::MediaError;
use sea_orm::DbErr;
use serde_json::json;

/// Why an HLS session could not be started, found or read from.
#[derive(Debug, thiserror::Error)]
pub enum StreamingError {
    /// No such session, or it belongs to someone else.
    #[error("HLS session not found")]
    SessionNotFound,
    /// The media file cannot be read locally.
    #[error("Media file not found")]
    MediaFileNotFound,
    /// ffmpeg is not on `PATH`, or would not start.
    #[error("transcoding failed to start: {0}")]
    StartFailed(String),
    /// The encoder has not reached this segment within the wait.
    #[error("Segment not ready")]
    SegmentNotReady,
    /// A windowed session's playlist did not appear within the wait.
    #[error("Transcoding initialization timeout, please try again")]
    PlaylistTimeout,
    /// The segment or file does not exist and never will.
    #[error("Segment not found")]
    NotFound,
    /// A track directory has no playlist.
    #[error("Variant playlist not found")]
    VariantNotFound,
    /// The name escapes the session directory.
    #[error("Forbidden")]
    PathTraversal,
    /// A bitmap subtitle track asked for as text.
    #[error("Image-based subtitles cannot be converted to text")]
    ImageSubtitle,
    /// A bitmap subtitle track is still being copied.
    #[error("Subtitle not ready")]
    SubtitlePending,
    /// A subtitle track could not be extracted.
    #[error("Subtitle track could not be extracted")]
    SubtitleFailed,
    /// A database statement failed.
    #[error("database: {0}")]
    Db(#[from] DbErr),
    /// Creating or reading a session file failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl From<MediaError> for StreamingError {
    fn from(err: MediaError) -> Self {
        StreamingError::StartFailed(redact_text(&err.to_string()))
    }
}

impl Classify for StreamingError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::SessionNotFound
            | Self::MediaFileNotFound
            | Self::NotFound
            | Self::VariantNotFound => ErrorKind::NotFound,
            Self::PathTraversal => ErrorKind::Forbidden,
            Self::ImageSubtitle | Self::SubtitleFailed => ErrorKind::Invalid,
            Self::SegmentNotReady | Self::PlaylistTimeout | Self::SubtitlePending => {
                ErrorKind::Unavailable
            }
            Self::StartFailed(_) | Self::Db(_) | Self::Io(_) => ErrorKind::Internal,
        }
    }
}

impl IntoResponse for StreamingError {
    /// The HLS controller's answers (`HlsController`): `{"error": ...}` with
    /// Elixir's status and text; a pending segment or subtitle adds
    /// `Retry-After` so players retry instead of failing.
    fn into_response(self) -> Response {
        let (status, retry_after, message) = match &self {
            Self::SessionNotFound => (StatusCode::NOT_FOUND, None, "HLS session not found"),
            Self::MediaFileNotFound => (StatusCode::NOT_FOUND, None, "Media file not found"),
            Self::NotFound => (StatusCode::NOT_FOUND, None, "Segment not found"),
            Self::VariantNotFound => (StatusCode::NOT_FOUND, None, "Variant playlist not found"),
            Self::PathTraversal => (StatusCode::FORBIDDEN, None, "Forbidden"),
            Self::SegmentNotReady => (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("1"),
                "Segment not ready",
            ),
            Self::SubtitlePending => (
                StatusCode::SERVICE_UNAVAILABLE,
                Some("2"),
                "Subtitle not ready",
            ),
            Self::PlaylistTimeout => (
                StatusCode::SERVICE_UNAVAILABLE,
                None,
                "Transcoding initialization timeout, please try again",
            ),
            Self::ImageSubtitle => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                None,
                "Image-based subtitles cannot be converted to text",
            ),
            Self::SubtitleFailed => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                None,
                "Subtitle track could not be extracted",
            ),
            Self::StartFailed(_) | Self::Db(_) | Self::Io(_) => {
                tracing::error!(error = %self, "HLS request failed");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    None,
                    "Failed to start HLS session",
                )
            }
        };
        let mut response = (status, Json(json!({ "error": message }))).into_response();
        if let Some(seconds) = retry_after {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static(seconds));
        }
        response
    }
}
