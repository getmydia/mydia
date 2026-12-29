//! The operator's choice of which files a client downloads for a torrent,
//! until the download is imported (`Mydia.Downloads.TorrentFiles`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use serde_json::json;
use uuid::Uuid;

use crate::clients::{ClientError, supports_file_selection};
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::file_selection;
use crate::model::TorrentFile;
use crate::service::Downloads;

/// The metadata key recording how a torrent's files were chosen.
pub(crate) const KEY: &str = "file_selection";

pub(crate) type SelectionLocks = Arc<Mutex<HashMap<Uuid, Weak<tokio::sync::Mutex<()>>>>>;

/// Why a torrent's files could not be read or chosen.
#[derive(Debug, thiserror::Error)]
pub enum TorrentFilesError {
    #[error("this download was already imported")]
    Imported,
    #[error("the selection has no video file that can be imported")]
    NoImportableFile,
    #[error("this download's client cannot select files")]
    Unsupported,
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error(transparent)]
    Downloads(#[from] DownloadsError),
}

impl Downloads {
    /// Waits for the download's file selection lock, so the operator's save
    /// and the automatic policy never interleave their check, client write
    /// and stamp.
    pub(crate) async fn lock_selection(&self, id: Uuid) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .selection_locks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            locks.retain(|_, lock| lock.strong_count() > 0);
            locks.get(&id).and_then(Weak::upgrade).unwrap_or_else(|| {
                let lock = Arc::default();
                locks.insert(id, Arc::downgrade(&lock));
                lock
            })
        };
        lock.lock_owned().await
    }

    async fn selecting_client(
        &self,
        download: &downloads::Model,
    ) -> Result<
        (
            crate::clients::AdapterConfig,
            &'static dyn crate::clients::DownloadClient,
            String,
        ),
        TorrentFilesError,
    > {
        let (Some(name), Some(client_id)) = (
            download.download_client.as_deref(),
            download
                .download_client_id
                .as_deref()
                .filter(|id| !id.is_empty()),
        ) else {
            return Err(TorrentFilesError::Unsupported);
        };
        match self.client_for_name(name).await? {
            Some((config, adapter)) if supports_file_selection(config.client_type) => {
                Ok((self.adapter_config(&config), adapter, client_id.to_owned()))
            }
            _ => Err(TorrentFilesError::Unsupported),
        }
    }

    /// The torrent's files as its client reports them, and whether the
    /// selection can still be changed.
    ///
    /// # Errors
    ///
    /// [`TorrentFilesError`] when the client cannot list or select files.
    pub async fn torrent_files(
        &self,
        download: &downloads::Model,
    ) -> Result<(Vec<TorrentFile>, bool), TorrentFilesError> {
        let (config, adapter, client_id) = self.selecting_client(download).await?;
        let files = adapter.torrent_files(&config, &client_id).await?;
        Ok((files, download.imported_at.is_none()))
    }

    /// Makes `indexes` the files to download and records the choice as the
    /// operator's, which the automatic policy never overrides. Whether the
    /// download was imported is read again under the lock.
    ///
    /// # Errors
    ///
    /// [`TorrentFilesError::Imported`] and
    /// [`TorrentFilesError::NoImportableFile`] leave the client untouched.
    pub async fn save_torrent_files(
        &self,
        id: Uuid,
        indexes: &[u32],
    ) -> Result<(), TorrentFilesError> {
        let _lock = self.lock_selection(id).await;
        let download = self
            .get_download(id)
            .await?
            .filter(|download| download.imported_at.is_none())
            .ok_or(TorrentFilesError::Imported)?;
        let (config, adapter, client_id) = self.selecting_client(&download).await?;
        let files = adapter.torrent_files(&config, &client_id).await?;
        if !file_selection::keeps_video(&files, indexes) {
            return Err(TorrentFilesError::NoImportableFile);
        }
        adapter
            .set_file_selection(&config, &client_id, indexes)
            .await?;
        self.put_metadata_key(id, KEY, json!({ "source": "manual" }))
            .await?;
        Ok(())
    }
}
