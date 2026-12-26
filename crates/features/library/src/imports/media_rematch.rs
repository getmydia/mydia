//! `Mydia.Jobs.MediaRematch`: applying a post-import re-match, moving the
//! imported file to the corrected destination, relinking its `media_files`
//! row (parent flip), stamping provenance, and cleaning up the source.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::SecondsFormat;
use mydia_db::dialect::json_text;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_jobs::{Job, Outcome, Unique, UniqueStates, Worker, WorkerDef};
use sea_orm::sea_query::{Expr, ExprTrait as _};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::media_import::paths::{build_destination_path, generate_filename};
use crate::Library;
use crate::entities::{media_files, media_items};
use crate::hooks::{DownloadImporter, DownloadRecord, LibraryPathData};
use crate::maintenance::dirs;
use crate::maintenance::organizer::{self, FallbackMode, PlaceOpts, PlacedKind};
use crate::storage::{StorageErrorKind, is_s3_path};

/// `use Oban.Worker, queue: :default, max_attempts: 10,
/// unique: [period: :infinity, keys: [:download_id],
/// states: [:suspended, :available, :scheduled, :retryable, :executing]]`.
pub const MEDIA_REMATCH: WorkerDef = WorkerDef::new("Mydia.Jobs.MediaRematch")
    .queue("default")
    .max_attempts(10)
    .unique(
        Unique::new()
            .infinity()
            .keys(&["download_id"])
            .states(UniqueStates::List(&[
                mydia_jobs::JobState::Suspended,
                mydia_jobs::JobState::Available,
                mydia_jobs::JobState::Scheduled,
                mydia_jobs::JobState::Retryable,
                mydia_jobs::JobState::Executing,
            ])),
    );

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RematchError {
    NotImported,
    NotSingleTarget,
    NoImportedFile,
    MultipleFiles,
    NoLibraryPath,
    NoSourcePath,
    SourceMissing,
    Conflict,
    PathEscape(String),
    MediaFileGone,
    MediaFileTrashed,
    MediaFileMoved,
    ProvenanceFailed(String),
    Storage(String),
    Db(String),
}

impl RematchError {
    pub(crate) fn inspect(&self) -> String {
        match self {
            Self::NotImported => ":not_imported".into(),
            Self::NotSingleTarget => ":not_single_target".into(),
            Self::NoImportedFile => ":no_imported_file".into(),
            Self::MultipleFiles => ":multiple_files".into(),
            Self::NoLibraryPath => ":no_library_path".into(),
            Self::NoSourcePath => ":no_source_path".into(),
            Self::SourceMissing => ":source_missing".into(),
            Self::Conflict => ":conflict".into(),
            Self::PathEscape(path) => format!("{{:path_escape, {path:?}}}"),
            Self::MediaFileGone => ":media_file_gone".into(),
            Self::MediaFileTrashed => ":media_file_trashed".into(),
            Self::MediaFileMoved => ":media_file_moved".into(),
            Self::ProvenanceFailed(message) => format!("{{:provenance_failed, {message:?}}}"),
            Self::Storage(reason) | Self::Db(reason) => reason.clone(),
        }
    }
}

impl RematchError {
    /// What the download shows the operator, in place of Elixir's inspected
    /// term (`re-match failed: :conflict`).
    fn message(&self) -> String {
        let reason = match self {
            Self::NotImported => "the download has not been imported yet".into(),
            Self::NotSingleTarget => "the download has more than one title".into(),
            Self::NoImportedFile => "the imported file is no longer in the library".into(),
            Self::MultipleFiles => "the download has more than one imported file".into(),
            Self::NoLibraryPath => "no library accepts the new title's type".into(),
            Self::NoSourcePath => "the imported file's library no longer exists".into(),
            Self::SourceMissing => "the imported file is missing from the disk".into(),
            Self::Conflict => "another file is already at the new title's place".into(),
            Self::PathEscape(path) => format!("the destination {path} is outside its library"),
            Self::MediaFileGone => "the file was removed from the library meanwhile".into(),
            Self::MediaFileTrashed => "the file was moved to the trash meanwhile".into(),
            Self::MediaFileMoved => "the file was moved by something else meanwhile".into(),
            Self::ProvenanceFailed(error) => format!("the download could not be updated ({error})"),
            Self::Storage(error) => format!("the file could not be moved ({error})"),
            Self::Db(error) => format!("the database could not be read or written ({error})"),
        };
        format!("Re-match failed: {reason}")
    }
}

impl std::fmt::Display for RematchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.inspect())
    }
}

impl From<sea_orm::DbErr> for RematchError {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Db(error.to_string())
    }
}

impl From<mydia_db::DbError> for RematchError {
    fn from(error: mydia_db::DbError) -> Self {
        Self::Db(error.to_string())
    }
}

fn topic_map(metadata: Option<&Value>) -> Map<String, Value> {
    metadata
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

async fn locate_file(lib: &Library, download_id: Uuid) -> Result<media_files::Model, RematchError> {
    let value = json_text(
        lib.db.backend(),
        Expr::col((media_files::Entity, media_files::Column::Metadata)),
        &["imported_from_download_id"],
    )
    .eq(download_id.to_string());
    let files = media_files::Entity::find()
        .filter(media_files::Column::TrashedAt.is_null())
        .filter(value)
        .all(lib.db.conn())
        .await
        .map_err(|e| RematchError::Db(e.to_string()))?;
    let mut files = files;
    match files.len() {
        1 => files.pop().ok_or(RematchError::NoImportedFile),
        0 => Err(RematchError::NoImportedFile),
        _ => Err(RematchError::MultipleFiles),
    }
}

async fn load_context(
    lib: &Library,
    download: DownloadRecord,
) -> Result<super::media_import::ImportContext, RematchError> {
    let item = match download.media_item_id {
        Some(id) => media_items::Entity::find_by_id(DbUuid(id))
            .one(lib.db.conn())
            .await
            .map_err(|e| RematchError::Db(e.to_string()))?,
        None => None,
    };
    let episode = match download.episode_id {
        Some(id) => crate::entities::episodes::Entity::find_by_id(DbUuid(id))
            .one(lib.db.conn())
            .await
            .map_err(|e| RematchError::Db(e.to_string()))?,
        None => None,
    };
    Ok(super::media_import::ImportContext {
        download,
        item,
        episode,
    })
}

async fn library_path(lib: &Library, id: &str) -> Result<Option<LibraryPathData>, RematchError> {
    match &lib.paths {
        Some(paths) => paths.get(id).await.map_err(RematchError::Db),
        None => Ok(None),
    }
}

fn source_path(root: &str, media_file: &media_files::Model) -> Result<String, RematchError> {
    let rel = media_file
        .relative_path
        .as_deref()
        .ok_or(RematchError::NoSourcePath)?;
    Ok(dirs::join_storage(root, rel))
}

async fn local_identical_copy(source: &str, dest: &str) -> bool {
    use tokio::io::AsyncReadExt as _;
    let (Ok(sm), Ok(dm)) = (
        tokio::fs::metadata(source).await,
        tokio::fs::metadata(dest).await,
    ) else {
        return false;
    };
    if sm.len() != dm.len() {
        return false;
    }
    let (Ok(mut sf), Ok(mut df)) = (
        tokio::fs::File::open(source).await,
        tokio::fs::File::open(dest).await,
    ) else {
        return false;
    };
    let mut sb = vec![0u8; 65_536];
    let mut db = vec![0u8; 65_536];
    loop {
        let (Ok(sn), Ok(dn)) = (sf.read(&mut sb).await, df.read(&mut db).await) else {
            return false;
        };
        if sn != dn {
            return false;
        }
        if sn == 0 {
            return true;
        }
        if sb[..sn] != db[..dn] {
            return false;
        }
    }
}

async fn storage_identical_copy(
    lib: &Library,
    source: &str,
    dest: &str,
) -> Result<bool, RematchError> {
    let storage = lib.storage();
    let from = storage
        .at(source)
        .await
        .map_err(|e| RematchError::Storage(e.to_string()))?;
    let to = storage
        .at(dest)
        .await
        .map_err(|e| RematchError::Storage(e.to_string()))?;
    let (se, de) = match (from.stat().await, to.stat().await) {
        (Ok(se), Ok(de)) => (se, de),
        (Err(e), _) if e.kind == StorageErrorKind::NotFound => return Ok(false),
        (_, Err(e)) if e.kind == StorageErrorKind::NotFound => return Ok(false),
        (Err(e), _) | (_, Err(e)) => return Err(RematchError::Storage(e.to_string())),
    };
    if se.size != de.size {
        return Ok(false);
    }
    let chunk = 8 * 1024 * 1024u64;
    let mut offset = 0u64;
    while offset < se.size {
        let len = std::cmp::min(se.size - offset, chunk);
        let (ba, bb) = match (
            from.read_range(offset, len).await,
            to.read_range(offset, len).await,
        ) {
            (Ok(a), Ok(b)) => (a, b),
            (Err(e), _) | (_, Err(e)) => return Err(RematchError::Storage(e.to_string())),
        };
        if ba != bb {
            return Ok(false);
        }
        offset += len;
    }
    Ok(true)
}

async fn path_exists(lib: &Library, path: &str) -> bool {
    if is_s3_path(path) {
        match lib.storage().at(path).await {
            Ok(source) => source.stat().await.is_ok(),
            Err(_) => false,
        }
    } else {
        tokio::fs::try_exists(path).await.unwrap_or(false)
    }
}

async fn place(
    lib: &Library,
    source: &str,
    dest: &str,
    target: &LibraryPathData,
    expected_size: Option<i64>,
) -> Result<PlacedKind, RematchError> {
    dirs::confine(dest, Some(&target.path)).map_err(RematchError::PathEscape)?;
    if dest == source {
        return Ok(PlacedKind::Skip);
    }
    let source_exists = path_exists(lib, source).await;
    let dest_exists = path_exists(lib, dest).await;
    if !source_exists && !dest_exists {
        return Err(RematchError::SourceMissing);
    }
    let s3 = is_s3_path(dest) || is_s3_path(source);
    if s3 {
        let opts = PlaceOpts {
            use_hardlinks: true,
            fallback: FallbackMode::Copy,
            remove_source_after_hardlink: false,
            confine_to: Some(&target.path),
            expected_size: expected_size.and_then(|s| u64::try_from(s).ok()),
        };
        return match organizer::place_file(&lib.storage(), source, dest, opts).await {
            Ok(PlacedKind::Exists) => {
                if storage_identical_copy(lib, source, dest).await? {
                    Ok(PlacedKind::Exists)
                } else {
                    Err(RematchError::Conflict)
                }
            }
            Ok(kind) => Ok(kind),
            Err(reason) if reason.starts_with("path_escape:") => {
                Err(RematchError::PathEscape(dest.to_owned()))
            }
            Err(reason) if reason.starts_with("destination_exists:") => Err(RematchError::Conflict),
            Err(reason) => Err(RematchError::Storage(reason)),
        };
    }
    if !dest_exists {
        let opts = PlaceOpts {
            use_hardlinks: true,
            fallback: FallbackMode::Copy,
            remove_source_after_hardlink: false,
            confine_to: Some(&target.path),
            expected_size: None,
        };
        return match organizer::place_file(&lib.storage(), source, dest, opts).await {
            Ok(kind) => Ok(kind),
            Err(reason) if reason.starts_with("path_escape:") => {
                Err(RematchError::PathEscape(dest.to_owned()))
            }
            Err(reason) => Err(RematchError::Storage(reason)),
        };
    }
    if organizer::same_file(source, dest).await || local_identical_copy(source, dest).await {
        Ok(PlacedKind::Exists)
    } else {
        Err(RematchError::Conflict)
    }
}

async fn cleanup_source(
    lib: &Library,
    importer: &dyn DownloadImporter,
    download_id: Uuid,
    source: &str,
    dest: &str,
) {
    if source == dest {
        return;
    }
    let result = if is_s3_path(source) {
        match lib.storage().at(source).await {
            Ok(source) => source.delete().await.map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        }
    } else if tokio::fs::try_exists(source).await.unwrap_or(false) {
        tokio::fs::remove_file(source)
            .await
            .map_err(|e| e.to_string())
    } else {
        Ok(())
    };
    if let Err(error) = result {
        tracing::warn!(
            source,
            %error,
            download_id = %download_id,
            "Re-match source delete failed; recording for cleanup sweep"
        );
        if let Ok(Some(row)) = importer.get_download(download_id).await {
            let mut metadata = topic_map(row.metadata.as_ref());
            metadata.insert(
                "rematch_pending_source_delete".into(),
                Value::String(source.to_owned()),
            );
            let _ = importer
                .update_rematch_metadata(download_id, Value::Object(metadata))
                .await;
        }
    }
}

async fn relink(
    lib: &Library,
    importer: Arc<dyn DownloadImporter>,
    snapshot: &media_files::Model,
    target: &LibraryPathData,
    new_rel: &str,
    download: &DownloadRecord,
    placed: &PlacedKind,
) -> Result<media_files::Model, RematchError> {
    let target_id = Uuid::parse_str(&target.id).map_err(|_| RematchError::NoLibraryPath)?;
    let snapshot_id = snapshot.id;
    let snapshot_rel = snapshot.relative_path.clone();
    let snapshot_lp = snapshot.library_path_id;
    let new_rel_owned = new_rel.to_owned();
    let parent_episode = download.episode_id;
    let parent_item = if parent_episode.is_some() {
        None
    } else {
        download.media_item_id
    };
    let fresh = matches!(
        placed,
        PlacedKind::Hardlink | PlacedKind::Copy | PlacedKind::Move
    );
    let now = UtcSeconds::new(lib.clock.now());
    let provenance = provenance_metadata(lib, snapshot, download);
    let download_id = download.id;
    lib.db
        .write_txn_with(move |txn| {
            Box::pin(async move {
                let Some(current) = media_files::Entity::find_by_id(snapshot_id)
                    .one(txn)
                    .await?
                else {
                    return Err(RematchError::MediaFileGone);
                };
                if current.trashed_at.is_some() {
                    return Err(RematchError::MediaFileTrashed);
                }
                if current.relative_path != snapshot_rel || current.library_path_id != snapshot_lp {
                    return Err(RematchError::MediaFileMoved);
                }
                if let Some(duplicate) = media_files::Entity::find()
                    .filter(media_files::Column::LibraryPathId.eq(DbUuid(target_id)))
                    .filter(media_files::Column::RelativePath.eq(&new_rel_owned))
                    .one(txn)
                    .await?
                    && duplicate.id != current.id
                {
                    let same_parent = if let Some(episode_id) = parent_episode {
                        duplicate.episode_id.map(|u| u.0) == Some(episode_id)
                    } else {
                        duplicate.episode_id.is_none()
                            && duplicate.media_item_id == parent_item.map(DbUuid)
                    };
                    if fresh || same_parent {
                        media_files::Entity::delete_by_id(duplicate.id)
                            .exec(txn)
                            .await?;
                    } else {
                        return Err(RematchError::Conflict);
                    }
                }
                let mut active = current.into_active_model();
                active.relative_path = Set(Some(new_rel_owned));
                active.library_path_id = Set(Some(DbUuid(target_id)));
                active.media_item_id = Set(parent_item.map(DbUuid));
                active.episode_id = Set(parent_episode.map(DbUuid));
                active.updated_at = Set(now);
                let updated = active.update(txn).await?;
                // A relink can change which episode (or item) the file belongs
                // to; episode-facing queries read `media_file_episodes`, so the
                // old parent's links must not linger and the new parent must
                // be linked.
                let covered: Vec<Uuid> = parent_episode.into_iter().collect();
                crate::episode_links::replace_episode_links(txn, updated.id, &covered, now).await?;
                importer
                    .update_rematch_metadata_in(txn, download_id, provenance)
                    .await
                    .map_err(RematchError::ProvenanceFailed)?;
                Ok(updated)
            })
        })
        .await
}

fn provenance_metadata(
    lib: &Library,
    snapshot: &media_files::Model,
    download: &DownloadRecord,
) -> Value {
    let mut metadata = topic_map(download.metadata.as_ref());
    metadata.insert(
        "rematched_from_media_item_id".into(),
        match snapshot.media_item_id {
            Some(id) => Value::String(id.0.to_string()),
            None => Value::Null,
        },
    );
    metadata.insert(
        "rematched_from_episode_id".into(),
        match snapshot.episode_id {
            Some(id) => Value::String(id.0.to_string()),
            None => Value::Null,
        },
    );
    metadata.insert(
        "rematched_at".into(),
        Value::String(lib.clock.now().to_rfc3339_opts(SecondsFormat::Secs, true)),
    );
    Value::Object(metadata)
}

async fn run(
    lib: &Library,
    importer: Arc<dyn DownloadImporter>,
    download: &DownloadRecord,
) -> Result<(), RematchError> {
    if download.imported_at.is_none() {
        return Err(RematchError::NotImported);
    }
    if download.match_status.is_some() {
        return Err(RematchError::NotSingleTarget);
    }
    let media_file = locate_file(lib, download.id).await?;
    let ctx = load_context(lib, download.clone()).await?;
    let target = lib
        .resolve_import_library_path(&ctx)
        .await
        .map_err(|e| RematchError::Db(e.to_string()))?
        .ok_or(RematchError::NoLibraryPath)?;
    let old_lp_id = media_file
        .library_path_id
        .map(|u| u.0)
        .ok_or(RematchError::NoSourcePath)?;
    let old_lp = library_path(lib, &old_lp_id.to_string())
        .await?
        .ok_or(RematchError::NoSourcePath)?;
    let source = source_path(&old_lp.path, &media_file)?;
    let dest_dir = build_destination_path(lib, &ctx, &target)
        .await
        .map_err(|e| RematchError::Db(e.to_string()))?;
    let original = Path::new(media_file.relative_path.as_deref().unwrap_or(""))
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let rename = target.auto_rename;
    let filename = generate_filename(&ctx, ctx.episode.as_ref(), original, rename);
    let dest = dirs::join_storage(&dest_dir, &filename);
    let new_rel = dirs::relative_to(&dest, &target.path);
    let placed = place(lib, &source, &dest, &target, media_file.size).await?;

    let _updated = relink(
        lib,
        Arc::clone(&importer),
        &media_file,
        &target,
        &new_rel,
        download,
        &placed,
    )
    .await?;
    cleanup_source(lib, importer.as_ref(), download.id, &source, &dest).await;
    lib.notify_media_servers(Some(&dest)).await;
    if let Err(error) = importer.broadcast_download_update(download.id).await {
        tracing::warn!(
            download_id = %download.id,
            %error,
            "Could not broadcast the re-match download update"
        );
    }
    tracing::info!(download_id = %download.id, %dest, "Re-match complete");
    Ok(())
}

impl Library {
    pub(crate) async fn run_media_rematch_job(&self, download_id: Uuid, _attempt: i32) -> Outcome {
        let Some(importer) = self.download_importer.clone() else {
            return Outcome::Error("download importer unavailable".into());
        };
        let download = match importer.get_download(download_id).await {
            Ok(Some(download)) => download,
            Ok(None) => {
                tracing::info!(
                    download_id = %download_id,
                    "Re-match short-circuit: download row no longer exists"
                );
                return Outcome::Ok;
            }
            Err(error) => return Outcome::Error(error),
        };
        match run(self, Arc::clone(&importer), &download).await {
            Ok(()) => Outcome::Ok,
            Err(error) => {
                tracing::error!(
                    download_id = %download_id,
                    reason = %error.inspect(),
                    "Re-match failed"
                );
                if let Err(hook_error) = importer
                    .record_rematch_failure(download_id, &error.message())
                    .await
                {
                    tracing::warn!(
                        download_id = %download_id,
                        %hook_error,
                        "Could not record re-match failure"
                    );
                }
                Outcome::Error(error.inspect())
            }
        }
    }
}

/// `Mydia.Jobs.MediaRematch` worker.
pub struct MediaRematchWorker {
    lib: Library,
}

impl MediaRematchWorker {
    pub fn new(lib: Library) -> Self {
        Self { lib }
    }
}

#[async_trait]
impl Worker for MediaRematchWorker {
    fn def(&self) -> &WorkerDef {
        &MEDIA_REMATCH
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let Some(download_id) = job
            .arg("download_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Outcome::Discard("invalid MediaRematch args: missing download_id".into());
        };
        self.lib
            .run_media_rematch_job(download_id, job.attempt)
            .await
    }
}
