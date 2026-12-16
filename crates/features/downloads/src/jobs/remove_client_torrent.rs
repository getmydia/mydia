//! `Mydia.Jobs.RemoveClientTorrent`: removes one torrent from a client for a
//! download row that is already gone.

use mydia_jobs::{Job, Outcome, Worker, WorkerDef};

use super::REMOVE_CLIENT_TORRENT;
use crate::client_removal::RemoveTorrentError;
use crate::entities::downloads;
use crate::service::Downloads;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};

pub struct RemoveClientTorrent {
    downloads: Downloads,
}

impl RemoveClientTorrent {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }
}

#[mydia_jobs::async_trait]
impl Worker for RemoveClientTorrent {
    fn def(&self) -> &WorkerDef {
        &REMOVE_CLIENT_TORRENT
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let (Some(client), Some(client_id), Some(delete_files)) = (
            job.arg("client").and_then(serde_json::Value::as_str),
            job.arg("client_id").and_then(serde_json::Value::as_str),
            job.arg("delete_files").and_then(serde_json::Value::as_bool),
        ) else {
            return Outcome::Cancel("missing client removal args".to_owned());
        };
        let tracked = match downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(client))
            .filter(downloads::Column::DownloadClientId.eq(client_id))
            .one(self.downloads.db.conn())
            .await
        {
            Ok(row) => row.is_some(),
            Err(error) => return Outcome::Error(error.to_string()),
        };
        if tracked {
            return Outcome::Ok;
        }
        match self
            .downloads
            .remove_client_torrent(client, client_id, delete_files)
            .await
        {
            Ok(()) => Outcome::Ok,
            Err(RemoveTorrentError::NoClient) => {
                tracing::info!(
                    client,
                    client_id,
                    "Not removing a deleted item's torrent: its client is gone"
                );
                Outcome::Ok
            }
            Err(error) => Outcome::Error(error.to_string()),
        }
    }
}
