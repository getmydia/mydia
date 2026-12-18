//! Errors of the `subtitles` service API.

use mydia_core::error::{Classify, ErrorKind};
use mydia_media::MediaError;
use sea_orm::DbErr;

/// Why a subtitle track could not be listed or delivered.
#[derive(Debug, thiserror::Error)]
pub enum SubtitlesError {
    /// The requested format is not `srt`, `ass` or `vtt`.
    #[error("Unsupported subtitle format")]
    UnsupportedFormat(String),
    /// A bitmap track (PGS, `VobSub`, ...) cannot become text.
    #[error("Image-based subtitles cannot be converted to text")]
    ImageSubtitle,
    /// No such track, or its id is malformed.
    #[error("Subtitle track not found")]
    SubtitleNotFound,
    /// The sidecar's file is gone.
    #[error("Subtitle file not found on disk")]
    FileNotFound,
    /// The external track belongs to another media file.
    #[error("Unauthorized access to subtitle")]
    Unauthorized,
    /// The media file cannot be read locally.
    #[error("Media file not found on disk")]
    MediaFileNotFound,
    /// ffmpeg failed or is missing.
    #[error("Failed to extract subtitle track")]
    Extraction(String),
    /// A value was refused; the text is shown to the caller as is.
    #[error("{0}")]
    Invalid(String),
    /// Something else is missing; the text is shown to the caller as is.
    #[error("{0}")]
    NotFound(String),
    /// A server-side management failure; the text is logged.
    #[error("{0}")]
    Internal(String),
    /// A database statement failed.
    #[error("database: {0}")]
    Db(#[from] DbErr),
    /// Reading or writing a file failed.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl From<MediaError> for SubtitlesError {
    fn from(err: MediaError) -> Self {
        SubtitlesError::Extraction(err.to_string())
    }
}

impl Classify for SubtitlesError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::UnsupportedFormat(_) | Self::ImageSubtitle | Self::Invalid(_) => {
                ErrorKind::Invalid
            }
            Self::SubtitleNotFound
            | Self::FileNotFound
            | Self::MediaFileNotFound
            | Self::NotFound(_) => ErrorKind::NotFound,
            Self::Unauthorized => ErrorKind::Forbidden,
            Self::Extraction(_) | Self::Db(_) | Self::Io(_) | Self::Internal(_) => {
                ErrorKind::Internal
            }
        }
    }
}
