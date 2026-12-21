//! Trashing, restoring and purging media files (`Mydia.Library.Trash`),
//! the trash page's reads, the trash directory audit, and the logic of the
//! `TrashCleanup` and `TrashAction` jobs as plain service functions.
//!
//! A trashed row has `trashed_at`, an optional `trashed_reason`, and one of
//! two markers in `metadata` (top-level keys, Elixir's `FileMetadata.extra`):
//! `trashed_path` (where the bytes went) or `trashed_missing: true` (there
//! were none). A row with neither predates the markers. Rows trashed with
//! reason `missing` are hidden from the page (restore-on-reappear markers for
//! the scanner) but still purged by retention.

pub(crate) mod api;
pub mod jobs;
pub mod store;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, TimeDelta, Utc};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::{Audience, Event};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    PaginatorTrait as _, QueryFilter as _, QueryOrder as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::settings::TRASH_RETENTION_DAYS;
use crate::storage::{Storage, StorageErrorKind, is_s3_path};
use crate::{Library, LibraryError};
use store::{FileLocation, Restored, StoreError, Stored, TrashState};

/// `Trash.delete_path_from_disk/1`: removes a file and its NFO sidecar. An
/// absent path is success (and leaves any same-named NFO alone); a real
/// failure returns `false`.
async fn delete_path_from_disk(storage: &Storage, path: &str) -> bool {
    if is_s3_path(path) {
        let source = match storage.at(path).await {
            Ok(source) => source,
            Err(error) if error.kind == StorageErrorKind::NotFound => return true,
            Err(error) => {
                tracing::warn!(path, %error, "Could not resolve a media file on storage for delete");
                return false;
            }
        };
        match source.stat().await {
            Err(error) if error.is_not_found() => return true,
            Err(error) => {
                tracing::warn!(path, %error, "Could not stat a media file on storage for delete");
                return false;
            }
            Ok(_) => {}
        }
        match source.delete().await {
            Ok(()) => {
                store::delete_nfo_for_file(storage, path).await;
                true
            }
            Err(error) if error.is_not_found() => true,
            Err(error) => {
                tracing::warn!(path, %error, "Failed to delete a media file from storage");
                false
            }
        }
    } else {
        match tokio::fs::remove_file(path).await {
            Ok(()) => {
                store::delete_nfo_for_file(storage, path).await;
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => {
                tracing::warn!(path, %error, "Failed to delete a media file from disk");
                false
            }
        }
    }
}

/// Why a file was trashed (`media_files.trashed_reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrashReason {
    Missing,
    Upgraded,
    UpgradeRejected,
    Pruned,
    Manual,
    SmartSpace,
}

impl TrashReason {
    pub fn as_str(self) -> &'static str {
        match self {
            TrashReason::Missing => "missing",
            TrashReason::Upgraded => "upgraded",
            TrashReason::UpgradeRejected => "upgrade_rejected",
            TrashReason::Pruned => "pruned",
            TrashReason::Manual => "manual",
            TrashReason::SmartSpace => "smart_space",
        }
    }

    pub fn parse(s: &str) -> Option<TrashReason> {
        Some(match s {
            "missing" => TrashReason::Missing,
            "upgraded" => TrashReason::Upgraded,
            "upgrade_rejected" => TrashReason::UpgradeRejected,
            "pruned" => TrashReason::Pruned,
            "manual" => TrashReason::Manual,
            "smart_space" => TrashReason::SmartSpace,
            _ => return None,
        })
    }
}

/// The trash page's reason filter (`list_trashed_media_files/1` `:reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonFilter {
    /// Every visible row.
    All,
    /// Rows whose reason is NULL.
    Unknown,
    Reason(TrashReason),
}

impl ReasonFilter {
    /// `TrashAction.parse_reason/1`: `""`/missing and anything unknown mean
    /// all; `unknown` means NULL.
    pub fn parse(s: Option<&str>) -> ReasonFilter {
        match s {
            Some("unknown") => ReasonFilter::Unknown,
            Some(r) => TrashReason::parse(r).map_or(ReasonFilter::All, ReasonFilter::Reason),
            None => ReasonFilter::All,
        }
    }
}

/// Errors from trash actions.
#[derive(Debug, thiserror::Error)]
pub enum TrashError {
    #[error(transparent)]
    Library(#[from] LibraryError),
    /// The row is not (or no longer) in the trash.
    #[error("not_trashed")]
    NotTrashed,
    /// The bytes could not be moved into the trash; the row is unchanged.
    #[error("trash_move_failed: {0}")]
    MoveFailed(StoreError),
    /// The bytes could not be moved back.
    #[error("trash_restore_failed: {0}")]
    RestoreFailed(StoreError),
    /// The bytes could not be deleted; the row is kept.
    #[error("{0}")]
    Discard(StoreError),
}

impl From<sea_orm::DbErr> for TrashError {
    fn from(e: sea_orm::DbErr) -> Self {
        TrashError::Library(e.into())
    }
}

impl mydia_core::error::Classify for TrashError {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        use mydia_core::error::ErrorKind;
        match self {
            TrashError::Library(e) => e.kind(),
            TrashError::NotTrashed => ErrorKind::NotFound,
            TrashError::MoveFailed(_) | TrashError::RestoreFailed(_) | TrashError::Discard(_) => {
                ErrorKind::Conflict
            }
        }
    }
}

/// A trashed file came back out of the trash. Smart Space keeps the episode
/// of a file it trashed when the file is restored (through the `EpisodeKeeps`
/// hook).
#[derive(Debug, Clone, Serialize)]
pub struct TrashedFileRestored {
    pub media_file_id: Uuid,
    pub episode_id: Option<Uuid>,
    /// The reason it had been trashed with.
    pub reason: Option<String>,
}

impl Event for TrashedFileRestored {
    const TOPIC: &'static str = "library.file_restored";

    fn audience(&self) -> Audience {
        Audience::Nobody
    }
}

/// A background bulk action finished (`TrashAction`'s `trash_action_done`
/// broadcast). Admins only.
#[derive(Debug, Clone, Serialize)]
pub struct TrashActionDone {
    pub action: BulkAction,
    #[serde(flatten)]
    pub result: BulkResult,
}

impl Event for TrashActionDone {
    const TOPIC: &'static str = "library.trash_action_done";

    fn audience(&self) -> Audience {
        Audience::MinRole(mydia_core::auth::Role::Admin)
    }
}

/// Progress update for a background bulk trash action (`TrashAction`). Admins only.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct TrashActionProgress {
    pub done: u64,
    pub total: u64,
}

impl Event for TrashActionProgress {
    const TOPIC: &'static str = "library.trash_action_progress";

    fn audience(&self) -> Audience {
        Audience::MinRole(mydia_core::auth::Role::Admin)
    }
}

/// What deleting a single media file did (`Trash.delete_media_file/2`).
#[derive(Debug, Clone)]
pub struct DeletedMediaFile {
    pub media_file: media_files::Model,
    /// `{:ok, file, :file_delete_failed}`: the row went, the bytes did not.
    pub file_delete_failed: bool,
}

/// The result of a batch trash (`trash_media_files/2`).
#[derive(Debug, Clone, Default)]
pub struct TrashBatch {
    pub trashed: Vec<media_files::Model>,
    pub failed: Vec<(Uuid, String)>,
    pub bytes: u64,
}

/// One row of the trash page.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct TrashedFile {
    pub id: Uuid,
    /// `Show S01E02`, the movie title, else the relative path, else
    /// `Unknown file` (`Components.label_for/1`).
    pub label: String,
    pub size: Option<i64>,
    pub trashed_at: Option<DateTime<Utc>>,
    /// `null` when unknown.
    pub trashed_reason: Option<String>,
}

/// Count and total bytes of the visible trash (`trashed_summary/0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct TrashSummary {
    pub count: u64,
    pub bytes: u64,
}

/// The outcome of a bulk restore or purge (`TrashAction`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct BulkResult {
    pub ok: u64,
    pub retained: u64,
    pub failed: u64,
}

/// What a bulk action acts on: ids, or every visible row matching a reason
/// filter (the page is paginated, so "all matching" cannot be an id list).
#[derive(Debug, Clone)]
pub enum Selection {
    Ids(Vec<Uuid>),
    AllMatching(ReasonFilter),
}

/// A bulk action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Restore,
    Purge,
}

/// `media.trash_retention_days` (default 30, never negative).
pub fn retention_days(config: &mydia_config::Config) -> i64 {
    config
        .typed(&TRASH_RETENTION_DAYS)
        .and_then(|v| v.as_i64())
        .filter(|d| *d >= 0)
        .unwrap_or(30)
}

fn metadata_map(text: Option<&str>) -> Map<String, Value> {
    match text.and_then(|t| serde_json::from_str(t).ok()) {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// `trash_state/1` from the row's markers.
fn trash_state(m: &media_files::Model) -> TrashState {
    let meta = metadata_map(m.metadata.as_deref());
    match meta.get("trashed_path") {
        Some(Value::String(p)) if !p.is_empty() => TrashState::Moved(p.clone()),
        _ if meta.get("trashed_missing") == Some(&Value::Bool(true)) => TrashState::Missing,
        _ => TrashState::Legacy,
    }
}

fn trashed_path(m: &media_files::Model) -> Option<String> {
    match trash_state(m) {
        TrashState::Moved(p) => Some(p),
        _ => None,
    }
}

/// `put_trash_state/2` / `drop_trash_state/1` on the metadata JSON.
fn with_trash_state(text: Option<&str>, stored: Option<&Stored>) -> String {
    let mut meta = metadata_map(text);
    meta.remove("trashed_path");
    meta.remove("trashed_missing");
    match stored {
        Some(Stored::Moved(path)) => {
            meta.insert("trashed_path".into(), Value::String(path.clone()));
        }
        Some(Stored::Missing) => {
            meta.insert("trashed_missing".into(), Value::Bool(true));
        }
        None => {}
    }
    Value::Object(meta).to_string()
}

/// `visible_trash/0`: trashed, and not trashed for reason `missing`.
fn visible() -> Condition {
    Condition::all()
        .add(media_files::Column::TrashedAt.is_not_null())
        .add(
            Condition::any()
                .add(media_files::Column::TrashedReason.is_null())
                .add(media_files::Column::TrashedReason.ne("missing")),
        )
}

fn reason_condition(filter: ReasonFilter) -> Condition {
    match filter {
        ReasonFilter::All => Condition::all(),
        ReasonFilter::Unknown => Condition::all().add(media_files::Column::TrashedReason.is_null()),
        ReasonFilter::Reason(r) => {
            Condition::all().add(media_files::Column::TrashedReason.eq(r.as_str()))
        }
    }
}

impl Library {
    /// The trash directory override (`MYDIA_TRASH_DIR`).
    fn trash_dir(&self) -> Option<&std::path::Path> {
        self.trash_dir.as_deref()
    }

    /// Where each row lives: its library root through the library paths
    /// hook (stored libraries, disabled included).
    async fn locations(
        &self,
        rows: &[media_files::Model],
    ) -> Result<HashMap<Uuid, FileLocation>, LibraryError> {
        let lib_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.library_path_id.map(|i| i.0))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let roots = match (&self.paths, lib_ids.is_empty()) {
            (Some(paths), false) => paths
                .roots(&lib_ids)
                .await
                .map_err(LibraryError::LibraryPaths)?,
            _ => HashMap::new(),
        };
        Ok(rows
            .iter()
            .map(|r| {
                (
                    r.id.0,
                    FileLocation {
                        id: r.id.0.to_string(),
                        root: r.library_path_id.and_then(|l| roots.get(&l.0).cloned()),
                        relative_path: r.relative_path.clone(),
                    },
                )
            })
            .collect())
    }

    async fn location(&self, row: &media_files::Model) -> Result<FileLocation, LibraryError> {
        let mut map = self.locations(std::slice::from_ref(row)).await?;
        map.remove(&row.id.0).ok_or(LibraryError::NotFound)
    }

    /// `Trash.delete_media_file/2`: deletes one media file row, and with
    /// `delete_files` also its physical file and `.nfo` sidecar after the row
    /// commit. A file that could not be removed is reported in
    /// [`DeletedMediaFile::file_delete_failed`]; the row is gone either way.
    pub async fn delete_media_file(
        &self,
        id: Uuid,
        delete_files: bool,
    ) -> Result<DeletedMediaFile, TrashError> {
        let row = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        let path = if delete_files {
            self.location(&row).await?.storage_path()
        } else {
            None
        };
        media_files::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        let file_delete_failed = if let Some(path) = path {
            !delete_path_from_disk(&self.storage(), &path).await
        } else {
            delete_files
        };
        Ok(DeletedMediaFile {
            media_file: row,
            file_delete_failed,
        })
    }

    /// Moves a media file to the trash and stamps the row
    /// (`trash_media_file/2`). With `move_file == false` a file still on disk
    /// is refused instead of moved. A file that could not be moved leaves the
    /// row untouched; a row update that fails puts the bytes back.
    pub async fn trash_media_file(
        &self,
        id: Uuid,
        reason: Option<TrashReason>,
        move_file: bool,
    ) -> Result<media_files::Model, TrashError> {
        let row = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        let location = self.location(&row).await?;
        let storage = self.storage();
        let stored = store::store(&storage, &location, move_file, self.trash_dir())
            .await
            .map_err(TrashError::MoveFailed)?;
        let metadata = with_trash_state(row.metadata.as_deref(), Some(&stored));
        let mut active = row.clone().into_active_model();
        active.trashed_at = Set(Some(UtcSeconds::new(self.clock.now())));
        active.trashed_reason = Set(reason.map(|r| r.as_str().to_owned()));
        active.metadata = Set(Some(metadata));
        match active.update(self.db.conn()).await {
            Ok(saved) => Ok(saved),
            Err(e) => {
                if let Stored::Moved(path) = &stored {
                    let _ = store::restore(&storage, &location, Some(path)).await;
                }
                Err(e.into())
            }
        }
    }

    /// Trashes exactly the listed files that are still live, oldest first,
    /// and keeps going when one fails (`trash_media_files/2`).
    pub async fn trash_media_files(
        &self,
        ids: &[Uuid],
        reason: Option<TrashReason>,
    ) -> Result<TrashBatch, LibraryError> {
        let mut batch = TrashBatch::default();
        if ids.is_empty() {
            return Ok(batch);
        }
        let mut rows = Vec::new();
        for chunk in ids.chunks(500) {
            rows.extend(
                media_files::Entity::find()
                    .filter(media_files::Column::Id.is_in(chunk.iter().copied().map(DbUuid)))
                    .filter(media_files::Column::TrashedAt.is_null())
                    .all(self.db.conn())
                    .await?,
            );
        }
        rows.sort_by_key(|r| (r.inserted_at, r.id.0));
        for row in rows {
            match self.trash_media_file(row.id.0, reason, true).await {
                Ok(trashed) => {
                    batch.bytes += u64::try_from(trashed.size.unwrap_or(0)).unwrap_or(0);
                    batch.trashed.push(trashed);
                }
                Err(e) => batch.failed.push((row.id.0, e.to_string())),
            }
        }
        Ok(batch)
    }

    /// Restores a trashed file: the bytes move back and `trashed_at` is
    /// cleared (`restore_media_file/1`). An occupied library path keeps the
    /// trashed copy, still recorded on the row: [`Restored::TrashCopyRetained`].
    pub async fn restore_media_file(&self, id: Uuid) -> Result<Restored, TrashError> {
        let row = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)?;
        let location = self.location(&row).await?;
        let outcome = store::restore(&self.storage(), &location, trashed_path(&row).as_deref())
            .await
            .map_err(|e| {
                tracing::error!(media_file_id = %id, error = %e, "Could not restore a trashed media file");
                TrashError::RestoreFailed(e)
            })?;
        let reason = row.trashed_reason.clone();
        let episode_id = row.episode_id.map(|e| e.0);
        let mut active = row.clone().into_active_model();
        active.trashed_at = Set(None);
        active.trashed_reason = Set(None);
        if outcome == Restored::Restored {
            active.metadata = Set(Some(with_trash_state(row.metadata.as_deref(), None)));
        }
        active.update(self.db.conn()).await?;
        self.keep_after_smart_space_restore(&row).await;
        self.events.publish(TrashedFileRestored {
            media_file_id: id,
            episode_id,
            reason,
        });
        Ok(outcome)
    }

    /// `keep_after_smart_space_restore/2`: restoring a file Smart Space
    /// trashed also keeps its episode, so the next Smart Space run does not
    /// trash it again. The show comes from the episode, since episode files
    /// may carry no `media_item_id`. A missing episode or a failed keep is
    /// logged, never returned: the file is already back.
    pub(crate) async fn keep_after_smart_space_restore(&self, row: &media_files::Model) {
        if row.trashed_reason.as_deref() != Some("smart_space") {
            return;
        }
        let Some(episode_id) = row.episode_id.map(|e| e.0) else {
            return;
        };
        let Some(keeps) = &self.episode_keeps else {
            return;
        };
        let media_item_id = match episodes::Entity::find_by_id(DbUuid(episode_id))
            .one(self.db.conn())
            .await
        {
            Ok(Some(episode)) => episode.media_item_id.0,
            Ok(None) => {
                tracing::warn!(
                    episode_id = %episode_id,
                    reason = "episode not found",
                    "Could not keep a restored Smart Space episode"
                );
                return;
            }
            Err(error) => {
                tracing::warn!(
                    episode_id = %episode_id,
                    %error,
                    "Could not keep a restored Smart Space episode"
                );
                return;
            }
        };
        if let Err(error) = keeps.keep_restored_episode(media_item_id, episode_id).await {
            tracing::warn!(
                episode_id = %episode_id,
                %error,
                "Could not keep a restored Smart Space episode"
            );
        }
    }

    /// Permanently deletes one trashed file: its bytes, then its row, only
    /// while it is still trashed (`purge_media_file/1`).
    pub async fn purge_media_file(&self, id: Uuid) -> Result<(), TrashError> {
        let row = media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(TrashError::NotTrashed)?;
        if row.trashed_at.is_none() {
            return Err(TrashError::NotTrashed);
        }
        let location = self.location(&row).await?;
        store::discard(&self.storage(), &location, &trash_state(&row))
            .await
            .map_err(TrashError::Discard)?;
        let deleted = media_files::Entity::delete_many()
            .filter(media_files::Column::Id.eq(DbUuid(id)))
            .filter(media_files::Column::TrashedAt.is_not_null())
            .exec(self.db.conn())
            .await?;
        if deleted.rows_affected == 1 {
            Ok(())
        } else {
            Err(TrashError::NotTrashed)
        }
    }

    /// Permanently deletes every file trashed at least `days` ago, bytes
    /// first; a row whose bytes could not be deleted is kept for the next run
    /// (`purge_old_trashed_media_files/1`). Returns the rows deleted.
    pub async fn purge_old_trashed_media_files(&self, days: i64) -> Result<u64, LibraryError> {
        self.purge_trashed(Condition::all(), days).await
    }

    /// Purges everything the trash page shows, now (`empty_trash/0`).
    pub async fn empty_trash(&self) -> Result<u64, LibraryError> {
        self.purge_trashed(visible(), 0).await
    }

    /// The `TrashCleanup` job: purges with `media.trash_retention_days`.
    pub async fn trash_cleanup(&self, config: &mydia_config::Config) -> Result<u64, LibraryError> {
        let days = retention_days(config);
        tracing::info!(retention_days = days, "Starting trash cleanup job");
        let count = self.purge_old_trashed_media_files(days).await?;
        tracing::info!(
            deleted_count = count,
            retention_days = days,
            "Trash cleanup completed"
        );
        Ok(count)
    }

    async fn purge_trashed(&self, scope: Condition, days: i64) -> Result<u64, LibraryError> {
        let cutoff = UtcSeconds::new(self.clock.now() - TimeDelta::days(days));
        let expired = media_files::Entity::find()
            .filter(scope)
            .filter(media_files::Column::TrashedAt.is_not_null())
            .filter(media_files::Column::TrashedAt.lte(cutoff))
            .all(self.db.conn())
            .await?;
        let locations = self.locations(&expired).await?;
        let storage = self.storage();
        let mut discarded = Vec::new();
        let mut retained = Vec::new();
        for row in &expired {
            let Some(location) = locations.get(&row.id.0) else {
                continue;
            };
            match store::discard(&storage, location, &trash_state(row)).await {
                Ok(()) => discarded.push(row.id.0),
                Err(_) => retained.push(row.id.0),
            }
        }
        if !retained.is_empty() {
            tracing::warn!(
                count = retained.len(),
                media_file_ids = ?retained,
                "Kept trashed media file rows whose bytes could not be deleted; the next purge will retry them. Dropping the rows would leave the files on disk with nothing tracking them."
            );
        }
        let mut count = 0;
        for chunk in discarded.chunks(500) {
            count += media_files::Entity::delete_many()
                .filter(media_files::Column::Id.is_in(chunk.iter().copied().map(DbUuid)))
                .filter(media_files::Column::TrashedAt.is_not_null())
                .filter(media_files::Column::TrashedAt.lte(cutoff))
                .exec(self.db.conn())
                .await?
                .rows_affected;
        }
        Ok(count)
    }

    /// One visible trashed row by id, else `None` (`get_trashed_media_file/2`).
    pub async fn get_trashed_media_file(
        &self,
        id: Uuid,
    ) -> Result<Option<media_files::Model>, LibraryError> {
        Ok(media_files::Entity::find()
            .filter(visible())
            .filter(media_files::Column::Id.eq(DbUuid(id)))
            .one(self.db.conn())
            .await?)
    }

    /// Visible trashed files, newest first (`list_trashed_media_files/1`).
    pub async fn list_trashed_media_files(
        &self,
        filter: ReasonFilter,
        limit: Option<u64>,
        offset: Option<u64>,
    ) -> Result<Vec<TrashedFile>, LibraryError> {
        let mut query = media_files::Entity::find()
            .filter(visible())
            .filter(reason_condition(filter))
            .order_by_desc(media_files::Column::TrashedAt)
            .order_by_desc(media_files::Column::Id);
        if let Some(limit) = limit {
            query = query.limit(limit);
        }
        if let Some(offset) = offset {
            query = query.offset(offset);
        }
        let rows = query.all(self.db.conn()).await?;
        let labels = self.file_labels(&rows).await?;
        Ok(rows
            .into_iter()
            .map(|r| TrashedFile {
                id: r.id.0,
                label: labels.get(&r.id.0).cloned().unwrap_or_default(),
                size: r.size,
                trashed_at: r.trashed_at.map(UtcSeconds::get),
                trashed_reason: r.trashed_reason,
            })
            .collect())
    }

    /// `label_for/1` for each row: `Show S01E02` through the episode, else
    /// the item title, else the relative path, else `Unknown file`.
    pub(crate) async fn file_labels(
        &self,
        rows: &[media_files::Model],
    ) -> Result<HashMap<Uuid, String>, LibraryError> {
        let episode_ids: Vec<DbUuid> = rows.iter().filter_map(|r| r.episode_id).collect();
        let episodes: HashMap<Uuid, episodes::Model> = if episode_ids.is_empty() {
            HashMap::new()
        } else {
            episodes::Entity::find()
                .filter(episodes::Column::Id.is_in(episode_ids))
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|e| (e.id.0, e))
                .collect()
        };
        let item_ids: HashSet<DbUuid> = rows
            .iter()
            .filter_map(|r| r.media_item_id)
            .chain(episodes.values().map(|e| e.media_item_id))
            .collect();
        let items: HashMap<Uuid, String> = if item_ids.is_empty() {
            HashMap::new()
        } else {
            media_items::Entity::find()
                .filter(media_items::Column::Id.is_in(item_ids))
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|i| (i.id.0, i.title))
                .collect()
        };
        let pad = |n: Option<i32>| n.map_or_else(|| "??".to_owned(), |n| format!("{n:02}"));
        Ok(rows
            .iter()
            .map(|r| {
                let episode_label = r.episode_id.and_then(|e| episodes.get(&e.0)).and_then(|e| {
                    items.get(&e.media_item_id.0).map(|title| {
                        format!(
                            "{title} S{}E{}",
                            pad(Some(e.season_number)),
                            pad(Some(e.episode_number))
                        )
                    })
                });
                let label = episode_label
                    .or_else(|| r.media_item_id.and_then(|i| items.get(&i.0).cloned()))
                    .or_else(|| r.relative_path.clone())
                    .unwrap_or_else(|| "Unknown file".to_owned());
                (r.id.0, label)
            })
            .collect())
    }

    /// Visible trashed rows by reason, `None` for NULL; reasons with no rows
    /// are absent (`count_trashed_media_files/0`).
    pub async fn count_trashed_media_files(
        &self,
    ) -> Result<BTreeMap<Option<String>, u64>, LibraryError> {
        let rows: Vec<(Option<String>, i64)> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::TrashedReason)
            .column_as(media_files::Column::Id.count(), "count")
            .filter(visible())
            .group_by(media_files::Column::TrashedReason)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(r, n)| (r, u64::try_from(n).unwrap_or(0)))
            .collect())
    }

    /// Count and bytes of the visible trash, from the rows alone
    /// (`trashed_summary/0`).
    pub async fn trashed_summary(&self) -> Result<TrashSummary, LibraryError> {
        let count = media_files::Entity::find()
            .filter(visible())
            .count(self.db.conn())
            .await?;
        let sizes: Vec<Option<i64>> = media_files::Entity::find()
            .select_only()
            .column(media_files::Column::Size)
            .filter(visible())
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let bytes = sizes
            .into_iter()
            .flatten()
            .map(|s| u64::try_from(s).unwrap_or(0))
            .sum();
        Ok(TrashSummary { count, bytes })
    }

    /// Restores or purges a selection, one file at a time, counting
    /// outcomes; one failure never stops the rest (`TrashAction.perform/1`).
    pub async fn bulk_trash_action(
        &self,
        action: BulkAction,
        selection: Selection,
    ) -> Result<BulkResult, LibraryError> {
        self.bulk_trash_action_with_progress(action, selection, |_, _| {})
            .await
    }

    /// Like [`Self::bulk_trash_action`], reporting `(done, total)` after each file.
    pub async fn bulk_trash_action_with_progress(
        &self,
        action: BulkAction,
        selection: Selection,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<BulkResult, LibraryError> {
        let ids: Vec<Uuid> = match selection {
            Selection::Ids(ids) => {
                let mut out = Vec::new();
                for id in ids {
                    if self.get_trashed_media_file(id).await?.is_some() {
                        out.push(id);
                    }
                }
                out
            }
            Selection::AllMatching(filter) => media_files::Entity::find()
                .select_only()
                .column(media_files::Column::Id)
                .filter(visible())
                .filter(reason_condition(filter))
                .order_by_desc(media_files::Column::TrashedAt)
                .order_by_desc(media_files::Column::Id)
                .into_tuple::<DbUuid>()
                .all(self.db.conn())
                .await?
                .into_iter()
                .map(|i| i.0)
                .collect(),
        };
        let total = u64::try_from(ids.len()).unwrap_or(u64::MAX);
        let mut result = BulkResult::default();
        for (idx, id) in ids.iter().enumerate() {
            match action {
                BulkAction::Restore => match self.restore_media_file(*id).await {
                    Ok(Restored::Restored) => result.ok += 1,
                    Ok(Restored::TrashCopyRetained) => result.retained += 1,
                    Err(_) => result.failed += 1,
                },
                BulkAction::Purge => match self.purge_media_file(*id).await {
                    Ok(()) => result.ok += 1,
                    Err(_) => result.failed += 1,
                },
            }
            let done = u64::try_from(idx + 1).unwrap_or(total);
            on_progress(done, total);
        }
        tracing::info!(
            ?action,
            total = ids.len(),
            ok = result.ok,
            retained = result.retained,
            failed = result.failed,
            "Bulk trash action complete"
        );
        Ok(result)
    }

    /// Every distinct local trash root (`TrashStore.roots/0`): the
    /// `MYDIA_TRASH_DIR` override when set, else one default root per local
    /// library path; S3 roots are skipped.
    async fn trash_roots(&self) -> Result<Vec<String>, LibraryError> {
        match self.trash_dir() {
            Some(dir) if !dir.as_os_str().is_empty() => Ok(vec![mydia_core::paths::to_stored(dir)]),
            _ => {
                let all = match &self.paths {
                    Some(paths) => paths
                        .all_roots()
                        .await
                        .map_err(LibraryError::LibraryPaths)?,
                    None => Vec::new(),
                };
                let mut roots: Vec<String> = all
                    .into_iter()
                    .map(|(_, p)| p)
                    .filter(|p| !is_s3_path(p))
                    .map(|p| store::default_root(&p))
                    .collect();
                let mut seen = HashSet::new();
                roots.retain(|r| seen.insert(r.clone()));
                Ok(roots)
            }
        }
    }

    /// Trash containers nothing will purge on its own: `retained` (kept by a
    /// restore that found the path occupied) and `orphaned` (no row points
    /// there). Walks only local roots (`TrashStore.audit/0`).
    pub async fn trash_audit(&self) -> Result<store::Audit, LibraryError> {
        let roots = self.trash_roots().await?;
        let mut containers = Vec::new();
        for root in &roots {
            containers.extend(store::containers_in(root).await);
        }
        let ids: Vec<DbUuid> = containers
            .iter()
            .filter_map(|c| Uuid::parse_str(&c.id).ok().map(DbUuid))
            .collect();
        let mut rows: HashMap<String, (bool, Option<String>)> = HashMap::new();
        for chunk in ids.chunks(500) {
            for row in media_files::Entity::find()
                .filter(media_files::Column::Id.is_in(chunk.to_vec()))
                .all(self.db.conn())
                .await?
            {
                let path = trashed_path(&row);
                rows.insert(row.id.0.to_string(), (row.trashed_at.is_some(), path));
            }
        }
        let mut audit = store::Audit::default();
        for c in &containers {
            let key = Uuid::parse_str(&c.id).map(|u| u.to_string()).ok();
            let row = key
                .as_ref()
                .and_then(|k| rows.get(k))
                .map(|(t, p)| (*t, p.as_deref()));
            match store::classify(c, row) {
                store::Class::Tracked => {}
                store::Class::Retained => audit.retained.push(store::AuditEntry {
                    path: c.path.clone(),
                    media_file_id: Some(c.id.clone()),
                    bytes: c.bytes,
                }),
                store::Class::Orphaned => audit.orphaned.push(store::AuditEntry {
                    path: c.path.clone(),
                    media_file_id: None,
                    bytes: c.bytes,
                }),
            }
        }
        Ok(audit)
    }

    /// Sweeps the containers the given audit reported (`TrashStore.sweep/1`
    /// on the audit the page showed), skipping containers younger than an
    /// hour. A path is swept only when it is still a container directly under
    /// a trash root, and its size is read from disk now, so a caller cannot
    /// name an arbitrary path.
    pub async fn trash_sweep(
        &self,
        audit: &store::Audit,
    ) -> Result<store::SweepResult, LibraryError> {
        let roots = self.trash_roots().await?;
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for entry in audit.entries() {
            if !seen.insert(entry.path.as_str()) {
                continue;
            }
            if let Some(container) = store::container_at(&roots, &entry.path).await {
                entries.push(store::AuditEntry {
                    path: container.path,
                    media_file_id: entry.media_file_id.clone(),
                    bytes: container.bytes,
                });
            }
        }
        Ok(store::sweep(&entries, self.clock.now()).await)
    }

    /// The live files on `episode_ids`, each once (`episode_files_for_removal/1`):
    /// `removable` cover only episodes in the set, `blocked` also cover one
    /// outside it. Exposed for the episode delete flows.
    pub async fn episode_files_for_removal(
        &self,
        episode_ids: &[Uuid],
    ) -> Result<(Vec<Uuid>, Vec<Uuid>), LibraryError> {
        if episode_ids.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let wanted: HashSet<Uuid> = episode_ids.iter().copied().collect();
        let ids: Vec<DbUuid> = episode_ids.iter().copied().map(DbUuid).collect();
        let linked: Vec<DbUuid> = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::MediaFileId)
            .filter(media_file_episodes::Column::EpisodeId.is_in(ids.clone()))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let files = media_files::Entity::find()
            .filter(
                Condition::any()
                    .add(media_files::Column::EpisodeId.is_in(ids))
                    .add(media_files::Column::Id.is_in(linked)),
            )
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_asc(media_files::Column::InsertedAt)
            .order_by_asc(media_files::Column::Id)
            .all(self.db.conn())
            .await?;
        let file_ids: Vec<DbUuid> = files.iter().map(|f| f.id).collect();
        let links: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::MediaFileId)
            .column(media_file_episodes::Column::EpisodeId)
            .filter(media_file_episodes::Column::MediaFileId.is_in(file_ids))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut covered: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for f in &files {
            let set = covered.entry(f.id.0).or_default();
            if let Some(e) = f.episode_id {
                set.insert(e.0);
            }
        }
        for (f, e) in links {
            covered.entry(f.0).or_default().insert(e.0);
        }
        let (removable, blocked): (Vec<_>, Vec<_>) = files.iter().map(|f| f.id.0).partition(|id| {
            covered
                .get(id)
                .is_none_or(|c| c.iter().all(|e| wanted.contains(e)))
        });
        Ok((removable, blocked))
    }
}
