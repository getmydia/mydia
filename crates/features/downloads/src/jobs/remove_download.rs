//! `Mydia.Jobs.RemoveDownload`: the `Mydia.Downloads.Removal.perform/2` body.

use mydia_jobs::{Job, Outcome, Worker, WorkerDef};
use uuid::Uuid;

use super::REMOVE_DOWNLOAD;
use crate::service::Downloads;

pub struct RemoveDownload {
    downloads: Downloads,
}

impl RemoveDownload {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

#[mydia_jobs::async_trait]
impl Worker for RemoveDownload {
    fn def(&self) -> &WorkerDef {
        &REMOVE_DOWNLOAD
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(id) = job.arg("download_id").and_then(serde_json::Value::as_str) else {
            return Outcome::Cancel("missing download_id".to_owned());
        };
        let Ok(id) = Uuid::parse_str(id) else {
            return Outcome::Cancel("invalid download_id".to_owned());
        };
        let last_attempt = job.attempt >= job.max_attempts;
        match self.downloads.perform_removal(id, last_attempt).await {
            Ok(()) => Outcome::Ok,
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}
