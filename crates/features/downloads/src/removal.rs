//! Requested download removal (`Mydia.Downloads.Removal`): mark the intent on
//! the row, run `Mydia.Jobs.RemoveDownload`, and finish by deleting the row.

use mydia_db::Backend;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set,
    SqliteTransactionMode, TransactionOptions, TransactionTrait as _,
};
use serde_json::json;
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::RemovalKind;
use crate::service::Downloads;

/// Result of asking to remove a download.
#[derive(Debug)]
pub enum RemovalOutcome {
    Requested(Box<downloads::Model>),
    AlreadyPending,
}

impl Downloads {
    async fn begin_write_txn(&self) -> Result<sea_orm::DatabaseTransaction, DownloadsError> {
        let options = TransactionOptions {
            sqlite_transaction_mode: (self.db.backend() == Backend::Sqlite)
                .then_some(SqliteTransactionMode::Immediate),
            ..TransactionOptions::default()
        };
        Ok(self.db.conn().begin_with_options(options).await?)
    }

    /// `Removal.request/3` / `request_reject/2`.
    pub async fn request_removal(
        &self,
        id: Uuid,
        kind: RemovalKind,
        delete_files: bool,
    ) -> Result<RemovalOutcome, DownloadsError> {
        let current = self
            .get_download(id)
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download"))?;
        if kind == RemovalKind::Cancel
            && current.stalled_since.is_some()
            && current.import_failed_at.is_none()
            && current.completed_at.is_none()
        {
            self.blacklist_download(&current, "cancelled_stalled", None)
                .await;
        }
        if kind == RemovalKind::Reject {
            self.blacklist_download(&current, "rejected_by_user", None)
                .await;
        }
        let delete_files = delete_files || kind == RemovalKind::Reject;
        let txn = self.begin_write_txn().await?;
        let result: Result<RemovalOutcome, DownloadsError> = async {
            let row = downloads::Entity::find_by_id(DbUuid(id))
                .one(&txn)
                .await?
                .ok_or_else(|| DownloadsError::not_found("Download"))?;
            if row.removal_requested_at.is_some() {
                return Ok(RemovalOutcome::AlreadyPending);
            }
            let now = UtcSeconds::new(self.now());
            let mut active = sea_orm::IntoActiveModel::into_active_model(row);
            active.removal_requested_at = Set(Some(now));
            active.removal_kind = Set(Some(kind.as_str().to_owned()));
            active.removal_delete_files = Set(delete_files);
            active.removal_error = Set(None);
            active.updated_at = Set(now);
            let updated = active.update(&txn).await?;
            let job = crate::jobs::REMOVE_DOWNLOAD.new_job(json!({ "download_id": updated.id.0 }));
            let inserted = self.jobs.insert_in(&txn, job).await?;
            if inserted.conflict {
                return Err(DownloadsError::conflict("removal_in_progress"));
            }
            Ok(RemovalOutcome::Requested(Box::new(updated)))
        }
        .await;
        match result {
            Ok(outcome) => {
                txn.commit().await?;
                Ok(outcome)
            }
            Err(error) => {
                let _ = txn.rollback().await;
                Err(error)
            }
        }
    }

    /// `Removal.request_clear_all_completed/1`.
    pub async fn request_clear_all_completed(
        &self,
        delete_files: bool,
    ) -> Result<u64, DownloadsError> {
        let rows = downloads::Entity::find()
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        let mut count = 0u64;
        for row in rows {
            if matches!(
                self.request_removal(row.id.0, RemovalKind::Clear, delete_files)
                    .await,
                Ok(RemovalOutcome::Requested(_))
            ) {
                count += 1;
            }
        }
        Ok(count)
    }

    /// `Removal.retry` for a row whose removal gave up: re-request its stored
    /// kind and delete-files flag.
    pub async fn retry_removal(&self, id: Uuid) -> Result<RemovalOutcome, DownloadsError> {
        let row = self
            .get_download(id)
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download"))?;
        let kind_text = row
            .removal_kind
            .as_deref()
            .ok_or_else(|| DownloadsError::invalid("download has no removal request to retry"))?;
        let kind = RemovalKind::parse(kind_text).map_err(DownloadsError::invalid)?;
        self.request_removal(id, kind, row.removal_delete_files)
            .await
    }

    /// `Removal.perform/2`: the `Mydia.Jobs.RemoveDownload` body.
    pub async fn perform_removal(
        &self,
        id: Uuid,
        last_attempt: bool,
    ) -> Result<(), DownloadsError> {
        let Some(download) = self.get_download(id).await? else {
            return Ok(());
        };
        if download.removal_requested_at.is_none() {
            return Ok(());
        }
        match self.remove_download_from_client(&download).await {
            Ok(()) => self.finish_removal(download).await,
            Err(RemoveError::NoClient) => {
                self.give_up_removal(&download, &RemoveError::NoClient)
                    .await
            }
            Err(error) if last_attempt => self.give_up_removal(&download, &error).await,
            Err(error) => Err(error.into_downloads_error()),
        }
    }

    async fn remove_download_from_client(
        &self,
        download: &downloads::Model,
    ) -> Result<(), RemoveError> {
        let (Some(client_name), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) else {
            return Ok(());
        };
        let Some((config, adapter)) = self
            .client_for_name(client_name)
            .await
            .map_err(RemoveError::Downloads)?
        else {
            if download.removal_kind.as_deref() == Some("cancel") {
                return Err(RemoveError::NoClient);
            }
            tracing::info!(
                download_id = %download.id.0,
                client = client_name,
                "Removing a download whose client is not configured or is disabled"
            );
            return Ok(());
        };
        if config.client_type == crate::model::ClientType::Debrid {
            self.debrid.cancel(download.id.0);
        }
        match adapter
            .remove_torrent(
                &config.adapter_config(),
                client_id,
                crate::model::RemoveOptions {
                    delete_files: download.removal_delete_files,
                },
            )
            .await
        {
            Ok(()) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(RemoveError::Client(error)),
        }
    }

    async fn finish_removal(&self, download: downloads::Model) -> Result<(), DownloadsError> {
        let search = if download.removal_kind.as_deref() == Some("reject") {
            self.replacement_search_job(&download).await?
        } else {
            None
        };
        let txn = self.begin_write_txn().await?;
        let result: Result<(), DownloadsError> = async {
            downloads::Entity::delete_by_id(DbUuid(download.id.0))
                .exec(&txn)
                .await?;
            if let Some(job) = search {
                self.jobs.insert_in(&txn, job).await?;
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) => txn.commit().await?,
            Err(error) => {
                let _ = txn.rollback().await;
                return Err(error);
            }
        }
        let kind = if download.removal_kind.as_deref() == Some("clear") {
            "download.cleared"
        } else {
            "download.cancelled"
        };
        self.emit_download_event(
            kind,
            &download,
            "user",
            "unknown",
            mydia_events::activity::Severity::Info,
            json!({}),
        )
        .await;
        Ok(())
    }

    async fn give_up_removal(
        &self,
        download: &downloads::Model,
        error: &RemoveError,
    ) -> Result<(), DownloadsError> {
        let message = error.describe();
        let row = self
            .get_download(download.id.0)
            .await?
            .unwrap_or_else(|| download.clone());
        let _ = self
            .update_download(row, |active| {
                active.removal_requested_at = Set(None);
                active.removal_error = Set(Some(message));
            })
            .await;
        Ok(())
    }
}

enum RemoveError {
    NoClient,
    Client(crate::clients::ClientError),
    Downloads(DownloadsError),
}

impl RemoveError {
    fn describe(&self) -> String {
        match self {
            Self::NoClient => "the client is disabled or no longer configured in Mydia".to_owned(),
            Self::Client(error) => error.message(),
            Self::Downloads(error) => error.to_string(),
        }
    }

    fn into_downloads_error(self) -> DownloadsError {
        match self {
            Self::NoClient => DownloadsError::unavailable(
                "the client is disabled or no longer configured in Mydia",
            ),
            Self::Client(error) => error.into(),
            Self::Downloads(error) => error,
        }
    }
}

impl From<RemoveError> for DownloadsError {
    fn from(error: RemoveError) -> Self {
        error.into_downloads_error()
    }
}
