//! Offline downloads: quality options, transcode jobs and the service API
//! the REST routes ([`api`]) and the GraphQL fields share
//! (`Mydia.Downloads.DownloadService`).
//!
//! Access follows the caller's restrictions: the media of `options` and
//! `prepare` is resolved through [`Library::playable_file`], and a job is
//! visible when its file is (download jobs are shared per (file, resolution)
//! and have no owner). A job the caller may not see is `JobNotFound`, as if
//! it did not exist. A job whose file is gone is visible to an unrestricted
//! caller only, which keeps the admin cleanup path working.

pub(crate) mod api;
pub mod manager;
pub mod options;
pub(crate) mod transcodes;

use std::path::PathBuf;
use std::sync::Arc;

use mydia_core::auth::Principal;
use mydia_http::AppState;
use mydia_library::{FileRef, Library, LibraryError, PlayableFile};
use uuid::Uuid;

pub use manager::{DownloadJobUpdated, PrepareError, TranscodeJobs};
pub use options::{DownloadOption, options, options_with};

use crate::entities::transcode_jobs;

/// Why a download request failed; the texts are `DownloadController`'s.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("Media not found")]
    NotFound,
    #[error("No media file available for download")]
    NoMediaFile,
    #[error("Invalid resolution. Must be one of: original, 1080p, 720p, 480p")]
    InvalidResolution,
    #[error("Source file not found")]
    SourceFileNotFound,
    #[error("Job not found")]
    JobNotFound,
    #[error("{0}")]
    Internal(String),
}

impl mydia_core::error::Classify for DownloadError {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        use mydia_core::error::ErrorKind;
        match self {
            Self::NotFound | Self::NoMediaFile | Self::SourceFileNotFound | Self::JobNotFound => {
                ErrorKind::NotFound
            }
            Self::InvalidResolution => ErrorKind::Invalid,
            Self::Internal(_) => ErrorKind::Internal,
        }
    }
}

impl From<PrepareError> for DownloadError {
    fn from(error: PrepareError) -> Self {
        match error {
            PrepareError::InvalidResolution => Self::InvalidResolution,
            PrepareError::SourceNotFound => Self::SourceFileNotFound,
            PrepareError::Db(e) => Self::Internal(e.to_string()),
        }
    }
}

impl From<sea_orm::DbErr> for DownloadError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<LibraryError> for DownloadError {
    fn from(error: LibraryError) -> Self {
        match error {
            LibraryError::NotFound => Self::NotFound,
            LibraryError::NoFiles => Self::NoMediaFile,
            other => Self::Internal(other.to_string()),
        }
    }
}

/// What a job reports (`job_info`).
#[derive(Debug, Clone, PartialEq)]
pub struct JobInfo {
    pub job_id: Uuid,
    pub status: String,
    /// 0.0 to 1.0.
    pub progress: f64,
    pub error: Option<String>,
    pub file_size: Option<i64>,
}

impl From<&transcode_jobs::Model> for JobInfo {
    fn from(job: &transcode_jobs::Model) -> Self {
        Self {
            job_id: job.id.0,
            status: job.status.clone(),
            progress: job.progress.map_or(0.0, |p| p.0),
            error: job.error.clone(),
            file_size: job.file_size,
        }
    }
}

/// The registered [`TranscodeJobs`].
pub fn jobs(state: &AppState) -> Result<Arc<TranscodeJobs>, DownloadError> {
    state
        .services
        .get::<TranscodeJobs>()
        .ok_or_else(|| DownloadError::Internal("no download manager registered".to_owned()))
}

/// `get_media_file/3`: the first stored version file of the movie or episode
/// `id` the caller may see. Anything but `movie` or `episode`, a malformed id,
/// an item of another type and a hidden one are `NotFound`.
pub async fn target_file(
    state: &AppState,
    p: &Principal,
    content_type: &str,
    id: &str,
) -> Result<PlayableFile, DownloadError> {
    let Ok(id) = Uuid::parse_str(id) else {
        return Err(DownloadError::NotFound);
    };
    let library = Library::from_state(state);
    let file_ref = match content_type {
        "movie" => {
            if library.item_for(p, id).await?.r#type != "movie" {
                return Err(DownloadError::NotFound);
            }
            FileRef::Movie(id)
        }
        "episode" => FileRef::Episode(id),
        _ => return Err(DownloadError::NotFound),
    };
    Ok(library.downloadable_file(p, file_ref).await?)
}

/// A job the caller may see, with its file when that is still visible.
pub struct AccessibleJob {
    pub row: transcode_jobs::Model,
    pub file: Option<PlayableFile>,
}

impl AccessibleJob {
    /// The library paths of the job's file, which no cancel may delete.
    pub fn sources(&self) -> Vec<PathBuf> {
        self.file
            .iter()
            .filter_map(|file| file.local_path.clone())
            .collect()
    }
}

/// `get_job/2`: the job `job_id`, or `JobNotFound` for a malformed or
/// unknown id and for one whose file the caller may not see.
pub async fn accessible_job(
    state: &AppState,
    p: &Principal,
    job_id: &str,
) -> Result<AccessibleJob, DownloadError> {
    let Ok(id) = Uuid::parse_str(job_id) else {
        return Err(DownloadError::JobNotFound);
    };
    let Some(row) = jobs(state)?.get(id).await? else {
        return Err(DownloadError::JobNotFound);
    };
    match Library::from_state(state)
        .playable_file(p, FileRef::File(row.media_file_id.0))
        .await
    {
        Ok(file) => Ok(AccessibleJob {
            row,
            file: Some(file),
        }),
        Err(LibraryError::NotFound) if p.restrictions.is_unrestricted() => {
            Ok(AccessibleJob { row, file: None })
        }
        Err(LibraryError::NotFound | LibraryError::NoFiles) => Err(DownloadError::JobNotFound),
        Err(other) => Err(other.into()),
    }
}

/// `get_options/3`.
pub async fn download_options(
    state: &AppState,
    p: &Principal,
    content_type: &str,
    id: &str,
) -> Result<Vec<DownloadOption>, DownloadError> {
    let file = target_file(state, p, content_type, id).await?;
    let existing = jobs(state)?.list_for_file(file.id).await?;
    Ok(options_with(&file, &existing))
}

/// `prepare/4`.
pub async fn prepare_download(
    state: &AppState,
    p: &Principal,
    content_type: &str,
    id: &str,
    resolution: &str,
) -> Result<JobInfo, DownloadError> {
    let file = target_file(state, p, content_type, id).await?;
    let job = jobs(state)?.prepare(&file, resolution).await?;
    Ok(JobInfo::from(&job))
}

/// `get_job_status/2`.
pub async fn job_status(
    state: &AppState,
    p: &Principal,
    job_id: &str,
) -> Result<JobInfo, DownloadError> {
    Ok(JobInfo::from(&accessible_job(state, p, job_id).await?.row))
}

/// `cancel_job/2`.
pub async fn cancel_job(
    state: &AppState,
    p: &Principal,
    job_id: &str,
) -> Result<(), DownloadError> {
    let job = accessible_job(state, p, job_id).await?;
    jobs(state)?.cancel(&job.row, &job.sources()).await;
    Ok(())
}
