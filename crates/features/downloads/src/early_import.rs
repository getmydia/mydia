//! Imports finished files of a multi-file download that is still running
//! (`Mydia.Downloads.EarlyImport`): the monitor calls it on each poll, and it
//! enqueues a partial `MediaImport` job for each download with ready files.

use mydia_library::imports::MEDIA_IMPORT;
use serde_json::{Value, json};

use crate::Downloads;
use crate::error::DownloadsError;
use crate::model::{DownloadView, FileProgress};

fn episodes(row: &DownloadView) -> Option<&serde_json::Map<String, Value>> {
    row.metadata
        .get("file_episodes")
        .and_then(Value::as_object)
        .filter(|episodes| !episodes.is_empty())
}

fn listed(row: &DownloadView, key: &str, path: &str) -> bool {
    match row.metadata.get(key) {
        Some(Value::Array(paths)) => paths.iter().any(|value| value.as_str() == Some(path)),
        Some(Value::String(only)) => only == path,
        _ => false,
    }
}

impl Downloads {
    /// Only a download with recorded `file_episodes` is a candidate.
    pub(crate) async fn run_early_imports(&self, rows: &[&DownloadView]) {
        for row in rows
            .iter()
            .filter(|row| row.status == "downloading" && episodes(row).is_some())
        {
            if let Err(error) = self.early_import(row).await {
                tracing::debug!(download_id = %row.id, %error, "Early import skipped");
            }
        }
    }

    async fn early_import(&self, row: &DownloadView) -> Result<(), DownloadsError> {
        // rqbit's list endpoint carries no per-file progress.
        let progress = match &row.file_progress {
            Some(progress) => progress.clone(),
            None => self.fetch_file_progress(row).await?,
        };
        let targets = self.ready_targets(row, &progress).await?;
        if targets.is_empty() {
            return Ok(());
        }
        // Its queue has one slot, so two partial jobs never copy at once.
        self.jobs
            .insert(
                MEDIA_IMPORT
                    .new_job(json!({
                        "download_id": row.id,
                        "target_files": targets,
                        "partial": true,
                        "use_hardlinks": true,
                    }))
                    .queue("early_import"),
            )
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?;
        Ok(())
    }

    async fn fetch_file_progress(
        &self,
        row: &DownloadView,
    ) -> Result<Vec<FileProgress>, DownloadsError> {
        let (Some(name), Some(client_id)) = (
            row.download_client.as_deref(),
            row.download_client_id.as_deref(),
        ) else {
            return Ok(Vec::new());
        };
        let Some((config, _)) = self.client_for_name(name).await? else {
            return Ok(Vec::new());
        };
        Ok(self
            .client_status(&config, client_id)
            .await?
            .file_progress
            .unwrap_or_default())
    }

    /// Files that can be imported now (`EarlyImport.ready_targets/3`):
    /// complete, with a recorded episode, present on this host and neither
    /// imported early nor failed before, which the full import retries.
    pub async fn ready_targets(
        &self,
        row: &DownloadView,
        progress: &[FileProgress],
    ) -> Result<Vec<Value>, DownloadsError> {
        let Some(episodes) = episodes(row) else {
            return Ok(Vec::new());
        };
        if row.status != "downloading" || progress.len() < 2 {
            return Ok(Vec::new());
        }
        let client = match row.download_client.as_deref() {
            Some(name) => self.client_for_name(name).await?,
            None => None,
        };
        let paths = self
            .client_paths(client.as_ref().map(|(config, _)| config))
            .await?;
        let mut targets = Vec::new();
        for file in progress.iter().filter(|file| file.have == file.length) {
            let Some(episode_id) = episodes
                .get(&file.index.to_string())
                .filter(|id| !id.is_null())
            else {
                continue;
            };
            // The mapped path, as the full import's discovery sees it.
            let path = paths.local(&file.path).await;
            if listed(row, "early_imported_paths", &path)
                || listed(row, "early_import_failed_paths", &path)
                || !tokio::fs::try_exists(mydia_core::paths::to_native(&path))
                    .await
                    .unwrap_or(false)
            {
                continue;
            }
            targets.push(json!({ "path": path, "episode_id": episode_id }));
        }
        Ok(targets)
    }
}
