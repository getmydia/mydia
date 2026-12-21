//! `TorrentRemoval`: the library's client-torrent cleanup hook over the
//! `RemoveClientTorrent` job (`Mydia.Jobs.RemoveClientTorrent.new_for/3`).

use std::sync::Arc;

use async_trait::async_trait;
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_jobs::Jobs;
use mydia_library::hooks::{ClientTorrentRef, TorrentRemoval};
use sea_orm::DatabaseTransaction;
use serde_json::json;
use uuid::Uuid;

use crate::jobs::REMOVE_CLIENT_TORRENT;

/// Enqueues one `RemoveClientTorrent` job per deleted item torrent in the
/// caller's delete transaction.
#[derive(Clone)]
pub struct DownloadsTorrentRemoval {
    db: Db,
    clock: Arc<dyn Clock>,
}

impl DownloadsTorrentRemoval {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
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
        let jobs = Jobs::new(self.db.clone(), self.clock.clone());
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
}
