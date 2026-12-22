//! `Mydia.Downloads.Queue.Rematch`: corrects the title a download is matched
//! to. Before the import that only repoints the row and queues the import.
//! `rematch_imported_download/3` validates a re-match of an already-imported
//! download to a corrected movie or episode and enqueues
//! `Mydia.Jobs.MediaRematch` to move and relink its file.

use mydia_db::types::DbUuid;
use mydia_library::imports::{MEDIA_IMPORT, MEDIA_REMATCH};
use mydia_library::{Library, RematchDestination};
use sea_orm::Set;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::service::Downloads;

/// Result of a re-match request (`Queue.rematch_imported_download/3`'s
/// `{:ok, :enqueued | :unchanged}`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RematchOutcome {
    /// A `MediaRematch` job was scheduled.
    Enqueued,
    /// The target already matches the download's target; nothing to do.
    Unchanged,
}

impl RematchOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enqueued => "enqueued",
            Self::Unchanged => "unchanged",
        }
    }
}

fn library_error(error: &mydia_library::LibraryError) -> DownloadsError {
    DownloadsError::internal(error.to_string())
}

impl Downloads {
    /// The library service a re-match resolves its destination through, with
    /// the `LibraryPathDirectory` hook `from_state` picked up.
    fn rematch_library(&self) -> Library {
        let library = Library::from_parts(
            self.db.clone(),
            self.clock.clone(),
            self.events.clone(),
            &self.config,
        );
        match self.library_paths.get() {
            Some(paths) => library.with_library_paths(paths.clone()),
            None => library,
        }
    }

    /// `Queue.Rematch.manually_match_download/3`: points a download that has
    /// not been imported at another title and queues its import.
    /// `match_status` stays until that import succeeds and clears it.
    pub async fn match_download(
        &self,
        row: downloads::Model,
        media_item_id: Uuid,
        episode_id: Option<Uuid>,
    ) -> Result<downloads::Model, DownloadsError> {
        let updated = self
            .update_download(row, |active| {
                active.media_item_id = Set(Some(DbUuid(media_item_id)));
                active.episode_id = Set(episode_id.map(DbUuid));
            })
            .await?;
        let metadata = crate::blacklist::download_metadata(&updated);
        let save_path = metadata.get("save_path").and_then(Value::as_str);
        self.enqueue_matched_import(&updated, save_path).await?;
        Ok(updated)
    }

    /// The import of a download whose title the operator chose.
    pub(crate) async fn enqueue_matched_import(
        &self,
        download: &downloads::Model,
        save_path: Option<&str>,
    ) -> Result<(), DownloadsError> {
        self.jobs
            .insert(MEDIA_IMPORT.new_job(json!({
                "download_id": download.id.0,
                "save_path": save_path,
                "cleanup_client": true,
                "use_hardlinks": true,
            })))
            .await?;
        Ok(())
    }

    /// `Queue.Rematch.rematch_imported_download/3`.
    ///
    /// Validates, in Elixir's order: the download is imported (`not_imported`),
    /// `match_status` is nil (`not_single_target`), the target differs
    /// (`unchanged` when it already matches), the import resolves to exactly
    /// one file (`no_imported_file` / `multiple_files`), a destination library
    /// resolves for the new target (`no_library_path`) and accepts its type
    /// (`library_type_mismatch`). On success the download's target is updated
    /// and `Mydia.Jobs.MediaRematch` is enqueued.
    pub async fn rematch_imported_download(
        &self,
        download_id: Uuid,
        media_item_id: Option<Uuid>,
        episode_id: Option<Uuid>,
    ) -> Result<RematchOutcome, DownloadsError> {
        let row = self
            .get_download(download_id)
            .await?
            .ok_or_else(|| DownloadsError::not_found("Download"))?;
        if row.imported_at.is_none() {
            return Err(DownloadsError::invalid("not_imported"));
        }
        if row.match_status.is_some() {
            return Err(DownloadsError::invalid("not_single_target"));
        }
        if row.media_item_id.map(|id| id.0) == media_item_id
            && row.episode_id.map(|id| id.0) == episode_id
        {
            return Ok(RematchOutcome::Unchanged);
        }

        let library = self.rematch_library();
        let files = library
            .list_media_files_for_download(download_id)
            .await
            .map_err(|e| library_error(&e))?;
        match files.len() {
            0 => return Err(DownloadsError::invalid("no_imported_file")),
            1 => {}
            _ => return Err(DownloadsError::invalid("multiple_files")),
        }
        match library
            .rematch_destination(media_item_id, episode_id)
            .await
            .map_err(|e| library_error(&e))?
        {
            RematchDestination::Found(_) => {}
            RematchDestination::NoLibraryPath => {
                return Err(DownloadsError::invalid("no_library_path"));
            }
            RematchDestination::LibraryTypeMismatch => {
                return Err(DownloadsError::invalid("library_type_mismatch"));
            }
        }

        // `History.update_download/2`: persists and broadcasts
        // `{:download_updated, id}` (the `download.updated` event).
        let updated = self
            .update_download(row, |active| {
                active.media_item_id = Set(media_item_id.map(DbUuid));
                active.episode_id = Set(episode_id.map(DbUuid));
            })
            .await?;

        let job = MEDIA_REMATCH.new_job(json!({ "download_id": updated.id.0.to_string() }));
        self.jobs.insert(job).await?;
        Ok(RematchOutcome::Enqueued)
    }
}
