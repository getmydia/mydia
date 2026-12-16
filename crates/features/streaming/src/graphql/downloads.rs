//! The download fields (`DownloadResolver`): `downloadOptions`,
//! `prepareDownload`, `downloadJobStatus` and `cancelDownloadJob`. They are
//! mutations in Elixir's schema too. Thin: the service API in
//! [`crate::downloads`] does the work.

use async_graphql::{Context, ID, Object, Result, SimpleObject};
use mydia_graphql::{CtxExt as _, RequireAuth};

use crate::downloads::{self, DownloadError, DownloadOption as Option_, JobInfo};

/// A download quality option
#[derive(SimpleObject)]
#[graphql(name = "DownloadOption")]
pub struct DownloadOption {
    /// Resolution identifier (original, 1080p, 720p, 480p)
    pub resolution: String,
    /// Human-readable label
    pub label: String,
    /// Estimated file size in bytes
    pub estimated_size: i64,
    /// Pre-transcode status: ready, transcoding, pending, or null
    pub transcode_status: Option<String>,
    /// Transcode progress (0.0 to 1.0)
    pub transcode_progress: Option<f64>,
    /// Actual file size in bytes when transcoded
    pub actual_size: Option<i64>,
}

impl From<Option_> for DownloadOption {
    fn from(o: Option_) -> Self {
        Self {
            resolution: o.resolution,
            label: o.label,
            estimated_size: o.estimated_size,
            transcode_status: o.transcode_status,
            transcode_progress: o.transcode_progress,
            actual_size: o.actual_size,
        }
    }
}

/// Result of preparing a download job
#[derive(SimpleObject)]
pub struct PrepareDownloadResult {
    /// The transcode job ID
    pub job_id: ID,
    /// Job status (pending, transcoding, ready, failed)
    pub status: String,
    /// Transcoding progress (0.0 to 1.0)
    pub progress: f64,
    /// Final file size in bytes (when ready)
    pub file_size: Option<i64>,
}

/// Download job status
#[derive(SimpleObject)]
pub struct DownloadJobStatus {
    /// The transcode job ID
    pub job_id: ID,
    /// Job status (pending, transcoding, ready, failed)
    pub status: String,
    /// Transcoding progress (0.0 to 1.0)
    pub progress: f64,
    /// Error message if job failed
    pub error: Option<String>,
    /// Final file size in bytes (when ready)
    pub file_size: Option<i64>,
}

/// Result of cancelling a download job
#[derive(SimpleObject)]
pub struct CancelDownloadResult {
    /// Whether the cancellation succeeded
    pub success: bool,
}

/// `format_error/1`: the REST texts, with an unexpected failure as
/// `Error: ...`.
fn fail(error: &DownloadError) -> async_graphql::Error {
    match error {
        DownloadError::Internal(reason) => {
            tracing::error!(%reason, "download field failed");
            async_graphql::Error::new(format!("Error: {reason}"))
        }
        other => async_graphql::Error::new(other.to_string()),
    }
}

/// The download mutation fields.
#[derive(Default)]
pub struct DownloadMutation;

#[Object]
impl DownloadMutation {
    /// Get available download quality options for a media item
    #[graphql(guard = "RequireAuth")]
    async fn download_options(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Content type: 'movie' or 'episode'")] content_type: String,
        #[graphql(desc = "Media item ID (for movie) or Episode ID (for episode)")] id: ID,
    ) -> Result<Option<Vec<DownloadOption>>> {
        let p = ctx.user()?;
        downloads::download_options(&ctx.gql().state, p, &content_type, &id)
            .await
            .map(|options| Some(options.into_iter().map(Into::into).collect()))
            .map_err(|e| fail(&e))
    }

    /// Start or return existing transcode job for download
    #[graphql(guard = "RequireAuth")]
    async fn prepare_download(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "Content type: 'movie' or 'episode'")] content_type: String,
        #[graphql(desc = "Media item ID (for movie) or Episode ID (for episode)")] id: ID,
        #[graphql(default_with = "Some(\"720p\".to_owned())", desc = "Target resolution")]
        resolution: Option<String>,
    ) -> Result<Option<PrepareDownloadResult>> {
        let p = ctx.user()?;
        let resolution = resolution.unwrap_or_else(|| "720p".to_owned());
        let job: JobInfo =
            downloads::prepare_download(&ctx.gql().state, p, &content_type, &id, &resolution)
                .await
                .map_err(|e| fail(&e))?;
        Ok(Some(PrepareDownloadResult {
            job_id: ID(job.job_id.to_string()),
            status: job.status,
            progress: job.progress,
            file_size: job.file_size,
        }))
    }

    /// Get current status and progress of a transcode job
    #[graphql(guard = "RequireAuth")]
    async fn download_job_status(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The transcode job ID")] job_id: ID,
    ) -> Result<Option<DownloadJobStatus>> {
        let p = ctx.user()?;
        let job = downloads::job_status(&ctx.gql().state, p, &job_id)
            .await
            .map_err(|e| fail(&e))?;
        Ok(Some(DownloadJobStatus {
            job_id: ID(job.job_id.to_string()),
            status: job.status,
            progress: job.progress,
            error: job.error,
            file_size: job.file_size,
        }))
    }

    /// Cancel a transcode job
    #[graphql(guard = "RequireAuth")]
    async fn cancel_download_job(
        &self,
        ctx: &Context<'_>,
        #[graphql(desc = "The transcode job ID")] job_id: ID,
    ) -> Result<Option<CancelDownloadResult>> {
        let p = ctx.user()?;
        downloads::cancel_job(&ctx.gql().state, p, &job_id)
            .await
            .map_err(|e| fail(&e))?;
        Ok(Some(CancelDownloadResult { success: true }))
    }
}
