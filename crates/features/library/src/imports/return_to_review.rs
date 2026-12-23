//! `ImportCandidates.Store.return_to_review/2`: detaches a media file that
//! was filed against the wrong item and returns it to the import review
//! inbox. The row goes and the bytes stay.
//!
//! A candidate is written at the file's `(library_path_id, relative_path)`
//! with `returned_at` (holds it out of unattended promotion), `queued_op =
//! "rematch"` (so `RematchImportCandidates` gives it a fresh suggestion under
//! the review policy) and `dismissed_at` cleared. The candidate, the row
//! delete and the rematch job commit together; the
//! `media_file.returned_to_review` activity record goes out after the commit
//! (Elixir records it inside the transaction, whose broadcast waits for the
//! commit).

use mydia_db::DbError;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_jobs::JobsError;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use serde_json::json;
use uuid::Uuid;

use super::review::REMATCH_IMPORT_CANDIDATES;
use super::runs::ImportCandidatesChanged;
use crate::entities::{episodes, import_candidates, media_files, media_items};
use crate::maintenance::dirs;
use crate::scan::anchor::anchor_for;
use crate::{Library, LibraryError};

/// Why a file could not be returned to review.
#[derive(Debug, thiserror::Error)]
pub enum ReturnToReviewError {
    /// The file has no library path, relative path or owning item, so no
    /// `(library_path_id, relative_path)` candidate can be keyed
    /// (`{:error, :no_library_path}`).
    #[error("no_library_path")]
    NoLibraryPath,
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sea_orm::DbErr> for ReturnToReviewError {
    fn from(e: sea_orm::DbErr) -> Self {
        Self::Db(DbError::Query(e))
    }
}

impl Library {
    /// Detaches `file_id` from its item and queues it for a fresh match in
    /// the review inbox. Returns the detached row (still populated after
    /// its row is gone).
    pub async fn return_to_review(
        &self,
        file_id: Uuid,
        actor_id: &str,
    ) -> Result<media_files::Model, ReturnToReviewError> {
        let file = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        let item = self
            .owning_item(&file)
            .await?
            .ok_or(ReturnToReviewError::NoLibraryPath)?;
        let (Some(library_path_id), Some(relative_path)) =
            (file.library_path_id, file.relative_path.clone())
        else {
            return Err(ReturnToReviewError::NoLibraryPath);
        };
        let roots = self.library_roots(&[library_path_id.0]).await?;
        let root = roots
            .get(&library_path_id.0)
            .ok_or(ReturnToReviewError::NoLibraryPath)?
            .clone();
        let anchor = anchor_for(&dirs::join_storage(&root, &relative_path), &root);
        let now = UtcSeconds::new(self.clock.now());

        let jobs = self.jobs.clone();
        let (file_row, size, media_type, anchor_key) = (
            file.clone(),
            file.size,
            item.r#type.clone(),
            anchor.cluster_key,
        );
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    upsert_returned_candidate(
                        txn,
                        library_path_id,
                        relative_path,
                        anchor_key,
                        size,
                        media_type,
                        now,
                    )
                    .await?;
                    media_files::Entity::delete_by_id(file_row.id)
                        .exec(txn)
                        .await?;
                    if let Some(jobs) = jobs {
                        jobs.insert_in(
                            txn,
                            REMATCH_IMPORT_CANDIDATES.new_job(
                                json!({ "library_path_id": library_path_id.0.to_string() }),
                            ),
                        )
                        .await
                        .map_err(|e| match e {
                            JobsError::Db(db) => db,
                            other => DbError::Query(sea_orm::DbErr::Custom(other.to_string())),
                        })?;
                    }
                    Ok(())
                })
            })
            .await?;

        self.file_returned_to_review(&file, &item, actor_id);
        self.events.publish(ImportCandidatesChanged {
            library_path_id: library_path_id.0,
        });
        Ok(file)
    }

    /// `Events.file_returned_to_review/3`.
    fn file_returned_to_review(
        &self,
        file: &media_files::Model,
        item: &media_items::Model,
        actor_id: &str,
    ) {
        let (resource_type, resource_id) = match file.episode_id {
            Some(episode) => ("episode", episode.0),
            None => ("media_item", item.id.0),
        };
        self.events.publish(ActivityRecord {
            category: "media".into(),
            kind: "media_file.returned_to_review".into(),
            actor_type: Some("user".into()),
            actor_id: Some(actor_id.to_owned()),
            resource_type: Some(resource_type.into()),
            resource_id: Some(resource_id),
            severity: Severity::Info,
            metadata: json!({
                "title": item.title,
                "media_type": item.r#type,
                "file_path": file.relative_path,
                "file_id": file.id.0.to_string(),
            }),
        });
    }

    /// The movie or show a file belongs to: through its episode when it has
    /// one (a TV file carries `episode_id` with `media_item_id` NULL).
    pub(crate) async fn owning_item(
        &self,
        file: &media_files::Model,
    ) -> Result<Option<media_items::Model>, sea_orm::DbErr> {
        let item_id = match file.episode_id {
            Some(episode) => episodes::Entity::find_by_id(episode)
                .one(self.db.conn())
                .await?
                .map(|e| e.media_item_id),
            None => file.media_item_id,
        };
        match item_id {
            Some(id) => {
                media_items::Entity::find_by_id(id)
                    .one(self.db.conn())
                    .await
            }
            None => Ok(None),
        }
    }
}

/// The candidate the file is returned as: an existing row at the path
/// changes only the attributes below (its earlier match fields are kept, as
/// Elixir's changeset casts only what the attrs carry), else a new row.
async fn upsert_returned_candidate(
    txn: &sea_orm::DatabaseTransaction,
    library_path_id: DbUuid,
    relative_path: String,
    anchor_key: String,
    size: Option<i64>,
    media_type: String,
    now: UtcSeconds,
) -> Result<(), sea_orm::DbErr> {
    let existing = import_candidates::Entity::find()
        .filter(import_candidates::Column::LibraryPathId.eq(library_path_id))
        .filter(import_candidates::Column::RelativePath.eq(relative_path.clone()))
        .one(txn)
        .await?;
    match existing {
        Some(row) => {
            // Only the supplied attributes change: a candidate's
            // earlier match fields are kept, as Elixir's
            // changeset casts only what the attrs carry.
            let mut am = row.into_active_model();
            am.anchor_key = Set(anchor_key);
            am.size = Set(size);
            am.media_type = Set(Some(media_type));
            am.discovered_at = Set(now);
            am.returned_at = Set(Some(now));
            am.dismissed_at = Set(None);
            am.queued_op = Set(Some("rematch".to_owned()));
            am.queued_at = Set(Some(now));
            am.queue_error = Set(None);
            am.updated_at = Set(now);
            am.update(txn).await?;
        }
        None => {
            import_candidates::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                library_path_id: Set(library_path_id),
                relative_path: Set(relative_path),
                anchor_key: Set(anchor_key),
                size: Set(size),
                mtime: Set(None),
                parsed_info: Set(None),
                provider_type: Set(None),
                provider_id: Set(None),
                title: Set(None),
                year: Set(None),
                media_type: Set(Some(media_type)),
                confidence: Set(None),
                attempts: Set(0),
                last_error: Set(None),
                next_retry_at: Set(None),
                dismissed_at: Set(None),
                discovered_at: Set(now),
                inserted_at: Set(now),
                updated_at: Set(now),
                queued_op: Set(Some("rematch".to_owned())),
                queued_at: Set(Some(now)),
                queue_error: Set(None),
                returned_at: Set(Some(now)),
            }
            .insert(txn)
            .await?;
        }
    }
    Ok(())
}
