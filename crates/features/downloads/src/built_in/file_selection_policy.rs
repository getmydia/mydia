//! Deselects junk files once per built-in torrent, as soon as its file list
//! is known (`Mydia.Downloads.BuiltIn.FileSelectionPolicy`).
//!
//! `metadata["file_selection"]` records the outcome: `auto` once decided,
//! `auto_pending` after a failed attempt and `auto_failed` after the third.
//! `auto`, `manual` and `auto_failed` are final.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::Downloads;
use crate::clients::{AdapterConfig, DownloadClient};
use crate::error::DownloadsError;
use crate::file_selection;
use crate::model::{DownloadView, TorrentFile};
use crate::torrent_files::{KEY, TorrentFilesError};

const MAX_ATTEMPTS: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionOutcome {
    Applied,
    NothingToSkip,
    /// The files are not known yet.
    Waiting,
    Done,
}

fn is_final(entry: Option<&Value>) -> bool {
    entry
        .and_then(|entry| entry.get("source"))
        .and_then(Value::as_str)
        .is_some_and(|source| matches!(source, "auto" | "manual" | "auto_failed"))
}

impl Downloads {
    /// # Errors
    ///
    /// The client's or the database's error, recorded as a failed attempt.
    pub async fn apply_file_selection_policy(
        &self,
        row: &DownloadView,
    ) -> Result<SelectionOutcome, TorrentFilesError> {
        let entry = row.metadata.get(KEY);
        if row.imported_at.is_some() || is_final(entry) {
            return Ok(SelectionOutcome::Done);
        }
        if row.status == "checking" {
            return Ok(SelectionOutcome::Waiting);
        }
        let attempts = entry
            .and_then(|entry| entry.get("attempts"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let result = self.select_wanted(row).await;
        // A failed stamp is retried by the next poll as it is; only the
        // client's failures count as attempts.
        if let Err(TorrentFilesError::Client(_) | TorrentFilesError::Unsupported) = &result {
            self.record_failed_selection(row.id, attempts + 1).await?;
        }
        result
    }

    async fn select_wanted(
        &self,
        row: &DownloadView,
    ) -> Result<SelectionOutcome, TorrentFilesError> {
        let (Some(name), Some(client_id)) = (
            row.download_client.as_deref(),
            row.download_client_id.as_deref(),
        ) else {
            return Err(TorrentFilesError::Unsupported);
        };
        let Some((config, adapter)) = self.client_for_name(name).await? else {
            return Err(TorrentFilesError::Unsupported);
        };
        let config = self.adapter_config(&config);
        let files = adapter.torrent_files(&config, client_id).await?;
        if files.is_empty() {
            return Ok(SelectionOutcome::Waiting);
        }
        self.decide(row.id, &config, adapter, client_id, &files)
            .await
    }

    /// The final check, the client write and the stamp hold the lock the
    /// operator's save takes, so a save cannot land between them.
    async fn decide(
        &self,
        id: Uuid,
        config: &AdapterConfig,
        adapter: &dyn DownloadClient,
        client_id: &str,
        files: &[TorrentFile],
    ) -> Result<SelectionOutcome, TorrentFilesError> {
        let _lock = self.lock_selection(id).await;
        if self.selection_is_final(id).await? {
            return Ok(SelectionOutcome::Done);
        }
        let keep = file_selection::keep(files);
        let skipped = files.len() - keep.len();
        if skipped > 0 {
            adapter.set_file_selection(config, client_id, &keep).await?;
        }
        self.put_metadata_key(id, KEY, json!({ "source": "auto", "skipped": skipped }))
            .await?;
        Ok(if skipped > 0 {
            SelectionOutcome::Applied
        } else {
            SelectionOutcome::NothingToSkip
        })
    }

    async fn record_failed_selection(&self, id: Uuid, attempts: u64) -> Result<(), DownloadsError> {
        let value = if attempts >= MAX_ATTEMPTS {
            json!({ "source": "auto_failed", "attempts": MAX_ATTEMPTS })
        } else {
            json!({ "source": "auto_pending", "attempts": attempts })
        };
        let _lock = self.lock_selection(id).await;
        if self.selection_is_final(id).await? {
            return Ok(());
        }
        self.put_metadata_key(id, KEY, value).await
    }

    /// The row is the poll's snapshot: the operator may have saved a
    /// selection since, or the import may have finished, or the row is gone.
    async fn selection_is_final(&self, id: Uuid) -> Result<bool, DownloadsError> {
        Ok(self.get_download(id).await?.is_none_or(|download| {
            download.imported_at.is_some()
                || is_final(crate::blacklist::download_metadata(&download).get(KEY))
        }))
    }
}
