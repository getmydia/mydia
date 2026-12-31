//! `TorrentRemoval`: the library's client-torrent cleanup hook over the
//! `RemoveClientTorrent` job (`Mydia.Jobs.RemoveClientTorrent.new_for/3`), and
//! the release of a torrent whose library files were deleted.

use async_trait::async_trait;
use mydia_jobs::Jobs;
use mydia_library::hooks::{ClientTorrentRef, TorrentRemoval};
use sea_orm::DatabaseTransaction;
use serde_json::json;
use uuid::Uuid;

use crate::jobs::REMOVE_CLIENT_TORRENT;
use crate::service::Downloads;

/// Enqueues one `RemoveClientTorrent` job per deleted item torrent in the
/// caller's delete transaction, and releases the built-in client's torrents
/// whose library files are gone.
#[derive(Clone)]
pub struct DownloadsTorrentRemoval {
    downloads: Downloads,
}

impl DownloadsTorrentRemoval {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

#[async_trait]
impl TorrentRemoval for DownloadsTorrentRemoval {
    async fn enqueue_removals_in(
        &self,
        txn: &DatabaseTransaction,
        _media_item_id: Uuid,
        _episode_ids: &[Uuid],
        torrents: &[ClientTorrentRef],
        delete_files: bool,
    ) -> Result<(), String> {
        let jobs = Jobs::new(self.downloads.db.clone(), self.downloads.clock.clone());
        for torrent in torrents {
            jobs.insert_in(
                txn,
                REMOVE_CLIENT_TORRENT.new_job(json!({
                    "client": torrent.client,
                    "client_id": torrent.client_id,
                    "delete_files": delete_files,
                })),
            )
            .await
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    async fn files_deleted(&self, torrents: &[ClientTorrentRef]) -> Result<(), String> {
        for torrent in torrents {
            self.downloads
                .release_torrent(torrent)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
