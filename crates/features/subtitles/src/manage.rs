//! Subtitle management beyond search and delivery: `Mydia.Subtitles.delete_subtitle/1`,
//! `Mydia.Subtitles.ResyncEnqueue.enqueue/2` and the `subtitles` file deletion
//! shared with the library's sidecar removal hook.

use mydia_db::types::DbUuid;
use mydia_jobs::Inserted;
use mydia_library::storage::StorageErrorKind;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::{subtitle_track_settings as settings, subtitles};
use crate::error::SubtitlesError;

impl Subtitles {
    /// `Subtitles.delete_subtitle/1`: deletes the stored file first (a file
    /// already gone counts as deleted) and then the track's settings and row
    /// in one transaction. A malformed id is not found, like a missing one.
    pub async fn delete_subtitle(&self, subtitle_id: Uuid) -> Result<(), SubtitlesError> {
        let Some(row) = subtitles::Entity::find_by_id(DbUuid(subtitle_id))
            .one(self.db.conn())
            .await?
        else {
            return Err(SubtitlesError::SubtitleNotFound);
        };
        if let Err(reason) = self.delete_stored_path(&row.file_path).await {
            tracing::warn!(
                subtitle_id = %subtitle_id,
                path = %row.file_path,
                reason,
                "Failed to delete subtitle file"
            );
            return Err(SubtitlesError::Internal(format!(
                "file_deletion_failed: {reason}"
            )));
        }
        let (media_file_id, track_ref) = (row.media_file_id, row.id.0.to_string());
        let id = row.id;
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    settings::Entity::delete_many()
                        .filter(settings::Column::MediaFileId.eq(media_file_id))
                        .filter(settings::Column::TrackRef.eq(track_ref))
                        .exec(txn)
                        .await?;
                    subtitles::Entity::delete_by_id(id).exec(txn).await?;
                    Ok(())
                })
            })
            .await
            .map_err(|error| SubtitlesError::Internal(error.to_string()))?;
        Ok(())
    }

    /// The media file a subtitle row belongs to (`None` for a missing row).
    /// Lets a REST handler apply the caller's visibility check before delete.
    pub async fn subtitle_media_file(
        &self,
        subtitle_id: Uuid,
    ) -> Result<Option<Uuid>, SubtitlesError> {
        Ok(subtitles::Entity::find_by_id(DbUuid(subtitle_id))
            .one(self.db.conn())
            .await?
            .map(|row| row.media_file_id.0))
    }

    /// `Mydia.Subtitles.ResyncEnqueue.enqueue/2`: enqueues one
    /// `Mydia.Jobs.SubtitleResync` for the track. A failed enqueue (or no jobs
    /// service) is logged and reported as `None`.
    pub async fn enqueue_resync(&self, media_file_id: Uuid, track_ref: &str) -> Option<Inserted> {
        let Some(jobs) = &self.jobs else {
            tracing::warn!(
                %media_file_id,
                track_ref,
                "Failed to enqueue subtitle re-sync"
            );
            return None;
        };
        let job = crate::jobs::SUBTITLE_RESYNC.new_job(serde_json::json!({
            "media_file_id": media_file_id.to_string(),
            "track_ref": track_ref,
        }));
        match jobs.insert(job).await {
            Ok(inserted) => Some(inserted),
            Err(error) => {
                tracing::warn!(
                    %media_file_id,
                    track_ref,
                    %error,
                    "Failed to enqueue subtitle re-sync"
                );
                None
            }
        }
    }

    /// `Mydia.Storage.delete_path/1` for a stored subtitle path: a local file
    /// or an `s3://` object. A missing path counts as deleted.
    pub(crate) async fn delete_stored_path(&self, path: &str) -> Result<(), String> {
        if path.starts_with("s3://") {
            let storage = self.storage().ok_or("storage unavailable")?;
            match storage.at(path).await {
                Ok(source) => match source.delete().await {
                    Ok(())
                    | Err(mydia_library::storage::StorageError {
                        kind: StorageErrorKind::NotFound,
                        ..
                    }) => Ok(()),
                    Err(error) => Err(error.to_string()),
                },
                Err(error) if error.is_not_found() => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        } else {
            match tokio::fs::remove_file(path).await {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.to_string()),
            }
        }
    }
}
