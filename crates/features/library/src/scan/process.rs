//! Port of `LibraryScanner.scan_library_path/2` and `process_scan_result/3`:
//! known-file maintenance (modified, relinked, trashed as missing, restored,
//! candidates reaped) for every library, then discovery of unknown paths into
//! `import_candidates` when the library has `auto_import`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use mydia_events::EventBus;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, ConnectionTrait, EntityTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _, Set, TransactionTrait as _,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::anchor::anchor_for;
use super::events::{ScanCompleted, ScanFailed, ScanStarted};
use super::parse::{self, episode_identity, type_compatible};
use super::walk::{self, Changes, FoundFile, WalkError, Walked, absolute, relative};
use super::{CandidateMatcher, OutstandingCandidate, ScanSummary};
use crate::Library;
use crate::entities::{import_candidates, media_file_episodes, media_files};
use crate::hooks::{LibraryPathData, LibraryPathDirectory, ScanRecord};

/// Page size and page cap for matching outstanding candidates.
const DISCOVERY_CHUNK: u64 = 50;
const MAX_MATCH_PAGES: usize = 20;
/// Sizes per relink-candidate lookup (`@relink_candidate_chunk`).
const RELINK_CHUNK: usize = 500;

/// Runs scans. Cheap to clone.
#[derive(Clone)]
pub struct Scanner {
    pub(crate) db: Db,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) events: EventBus,
    pub(crate) paths: Option<Arc<dyn LibraryPathDirectory>>,
    pub(crate) matcher: Option<Arc<dyn CandidateMatcher>>,
    pub(crate) lib: Option<Library>,
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("{0}")]
    Db(#[from] DbError),
    #[error("{0}")]
    Paths(String),
}

impl From<sea_orm::DbErr> for ScanError {
    fn from(e: sea_orm::DbErr) -> Self {
        Self::Db(DbError::from(e))
    }
}

fn updatable(id: &str) -> Option<Uuid> {
    if id.starts_with("runtime::") {
        None
    } else {
        Uuid::parse_str(id).ok()
    }
}

fn drop_trash_state(metadata: Option<&str>) -> String {
    let mut map = metadata
        .and_then(|m| serde_json::from_str::<Map<String, Value>>(m).ok())
        .unwrap_or_default();
    map.remove("trashed_path");
    map.remove("trashed_missing");
    Value::Object(map).to_string()
}

fn trashed_path(metadata: Option<&str>) -> Option<String> {
    let map: Map<String, Value> = serde_json::from_str(metadata?).ok()?;
    map.get("trashed_path")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
}

/// The rows a walk shows to be missing: none when it found no file at all, and
/// none at or below a path it could not read.
fn known_missing(
    mut not_found: Vec<media_files::Model>,
    walked: &Walked,
    root: &str,
) -> Vec<media_files::Model> {
    if !not_found.is_empty() && walked.files.is_empty() {
        tracing::warn!(library_path = %root, "Scan found no files; marking none missing");
        return Vec::new();
    }
    if !walked.unreadable.is_empty() {
        tracing::warn!(
            library_path = %root,
            unreadable = walked.unreadable.len(),
            "Scan could not read some paths; marking nothing below them missing"
        );
        not_found.retain(|row| {
            let rel = row.relative_path.as_deref().unwrap_or_default();
            !walked.hides(&absolute(root, rel))
        });
    }
    not_found
}

impl Scanner {
    pub fn new(db: Db, clock: Arc<dyn Clock>, events: EventBus) -> Self {
        Self {
            db,
            clock,
            events,
            paths: None,
            matcher: None,
            lib: None,
        }
    }

    #[must_use]
    pub fn with_library_paths(mut self, paths: Arc<dyn LibraryPathDirectory>) -> Self {
        if let Some(lib) = &mut self.lib {
            lib.paths = Some(paths.clone());
        }
        self.paths = Some(paths);
        self
    }

    #[must_use]
    pub fn with_matcher(mut self, matcher: Arc<dyn CandidateMatcher>) -> Self {
        self.matcher = Some(matcher);
        self
    }

    /// The library service sidecar reconciliation runs through (its storage,
    /// library path hook and `subtitles` hook). Without one, scans index video
    /// files but adopt no subtitle sidecars.
    #[must_use]
    pub fn with_library(mut self, lib: Library) -> Self {
        self.lib = Some(lib);
        self
    }

    fn now(&self) -> DateTime<Utc> {
        UtcSeconds::new(self.clock.now()).get()
    }

    pub(crate) async fn library_paths(&self) -> Result<Vec<LibraryPathData>, ScanError> {
        match &self.paths {
            Some(p) => p.list().await.map_err(ScanError::Paths),
            None => Ok(Vec::new()),
        }
    }

    pub(crate) async fn library_path(
        &self,
        id: &str,
    ) -> Result<Option<LibraryPathData>, ScanError> {
        match &self.paths {
            Some(p) => p.get(id).await.map_err(ScanError::Paths),
            None => Ok(None),
        }
    }

    async fn record(&self, lp: &LibraryPathData, record: ScanRecord) {
        let (Some(id), Some(paths)) = (updatable(&lp.id), &self.paths) else {
            return;
        };
        if let Err(error) = paths.record_scan(id, record).await {
            tracing::error!(library_path_id = %lp.id, %error, "Failed to record scan state");
        }
    }

    /// `scan_library_path/2`: `Ok(summary)` or `Err(message)` (the message
    /// stored as `last_scan_error`).
    pub async fn scan_library_path(&self, lp: &LibraryPathData) -> Result<ScanSummary, String> {
        self.events.publish(ScanStarted {
            library_path_id: lp.id.clone(),
            r#type: lp.r#type.clone(),
        });
        self.record(
            lp,
            ScanRecord {
                status: "in_progress",
                error: None,
                at: None,
            },
        )
        .await;

        let walked = if lp.path.starts_with("s3://") {
            let Some(lib) = &self.lib else {
                return Err(self
                    .scan_failed(
                        lp,
                        format!("Scan failed: storage unavailable ({})", lp.path),
                    )
                    .await);
            };
            let storage = lib.storage();
            let location = match storage.location(&lp.path).await {
                Ok(location) => location,
                Err(error) => return Err(self.scan_failed(lp, error.message).await),
            };
            match walk::scan_s3(&location, &lp.path).await {
                Ok(files) => Walked {
                    files,
                    unreadable: Vec::new(),
                },
                Err(error) => return Err(self.scan_failed(lp, error.message).await),
            }
        } else {
            let root = lp.path.clone();
            let walked = tokio::task::spawn_blocking(move || walk::scan(Path::new(&root)))
                .await
                .unwrap_or_else(|e| Err(WalkError::Other(e.to_string())));
            match walked {
                Ok(walked) => walked,
                Err(WalkError::NotFound) => {
                    return Err(self
                        .scan_failed(lp, format!("Library path does not exist: {}", lp.path))
                        .await);
                }
                Err(WalkError::NotDirectory) => {
                    return Err(self
                        .scan_failed(lp, format!("Path is not a directory: {}", lp.path))
                        .await);
                }
                Err(WalkError::PermissionDenied) => {
                    return Err(self
                        .scan_failed(
                            lp,
                            format!("Permission denied when accessing path: {}", lp.path),
                        )
                        .await);
                }
                Err(WalkError::Other(reason)) => {
                    return Err(self.scan_failed(lp, format!("Scan failed: {reason}")).await);
                }
            }
        };

        // Sidecar adoption (EDL commercial breaks, then subtitles) runs after
        // media files are upserted, because it needs their rows to attach to.
        match self.process(lp, &walked).await {
            Ok(summary) => {
                if let Some(lib) = &self.lib
                    && let Some(id) = updatable(&lp.id)
                {
                    lib.reconcile_library_edl(id).await;
                    let tally = lib.reconcile_library_sidecars(id).await;
                    if !tally.errors.is_empty() {
                        tracing::warn!(
                            library_path_id = %lp.id,
                            errors = ?tally.errors,
                            "Sidecar reconciliation errors"
                        );
                    }
                }
                Ok(summary)
            }
            Err(error) => Err(self.scan_failed(lp, error.to_string()).await),
        }
    }

    async fn scan_failed(&self, lp: &LibraryPathData, message: String) -> String {
        tracing::error!(library_path_id = %lp.id, error = %message, "Library scan error");
        self.record(
            lp,
            ScanRecord {
                status: "failed",
                error: Some(message.clone()),
                at: Some(self.now()),
            },
        )
        .await;
        self.events.publish(ScanFailed {
            library_path_id: lp.id.clone(),
            r#type: lp.r#type.clone(),
            error: message.clone(),
        });
        message
    }

    async fn process(
        &self,
        lp: &LibraryPathData,
        walked: &Walked,
    ) -> Result<ScanSummary, ScanError> {
        let found = walked.files.as_slice();
        let lp_uuid = updatable(&lp.id);
        let all = match lp_uuid {
            Some(id) => {
                media_files::Entity::find()
                    .filter(media_files::Column::LibraryPathId.eq(DbUuid(id)))
                    .all(self.db.conn())
                    .await?
            }
            None => Vec::new(),
        };
        let (trashed, active): (Vec<_>, Vec<_>) =
            all.into_iter().partition(|f| f.trashed_at.is_some());
        let active_by_path: HashMap<String, media_files::Model> = active
            .iter()
            .filter_map(|f| f.relative_path.clone().map(|r| (r, f.clone())))
            .collect();
        let trashed_by_path: HashMap<String, media_files::Model> = trashed
            .into_iter()
            .filter_map(|f| f.relative_path.clone().map(|r| (r, f)))
            .collect();

        let Changes {
            new_files,
            modified_files,
            deleted_files,
        } = walk::detect_changes(found, &active, &lp.path);

        self.process_modified(&modified_files, lp, &active_by_path)
            .await?;

        let library_paths = self.library_paths().await?;

        let deleted_files = known_missing(deleted_files, walked, &lp.path);
        let (deleted_files, new_files) = self
            .relink_within(deleted_files, new_files, &library_paths)
            .await;
        let deleted_files = self.trash_missing(&deleted_files, &lp.path).await;

        let (restored, unknown) = self
            .partition_and_restore(new_files.clone(), lp, &trashed_by_path)
            .await?;
        let (unknown, new_files) = self
            .relink_across(unknown, new_files, lp, &library_paths)
            .await;

        let on_disk: Vec<String> = found.iter().map(|f| relative(&f.path, &lp.path)).collect();
        let reaped = match lp_uuid {
            Some(_) if on_disk.is_empty() => {
                tracing::warn!(library_path_id = %lp.id, "Skipping import candidate reap: scan found no files on disk");
                0
            }
            Some(id) => {
                self.delete_missing_candidates(id, &lp.path, &on_disk, walked)
                    .await?
            }
            None => 0,
        };

        let (candidates, auto_promoted) = match (lp.auto_import, lp_uuid) {
            (true, Some(id)) => self.discover(lp, id, &unknown).await?,
            _ => (0, 0),
        };

        self.record(
            lp,
            ScanRecord {
                status: "success",
                error: None,
                at: Some(self.now()),
            },
        )
        .await;

        let summary = ScanSummary {
            new_files: new_files.len(),
            modified_files: modified_files.len(),
            deleted_files,
            auto_linked: auto_promoted,
            restored,
            reaped_candidates: reaped,
            candidates,
        };
        self.events.publish(ScanCompleted {
            library_path_id: lp.id.clone(),
            r#type: lp.r#type.clone(),
            new_files: summary.new_files,
            modified_files: summary.modified_files,
            deleted_files: summary.deleted_files,
            auto_linked: summary.auto_linked,
        });
        Ok(summary)
    }

    /// `process_modified_files/3`: new `size`, `verified_at` now, and the
    /// row's episode link ensured (`EpisodeLinks.ensure_episode_link/1`).
    async fn process_modified(
        &self,
        modified: &[FoundFile],
        lp: &LibraryPathData,
        active_by_path: &HashMap<String, media_files::Model>,
    ) -> Result<(), ScanError> {
        let now = UtcSeconds::new(self.now());
        for file in modified {
            let rel = relative(&file.path, &lp.path);
            let Some(row) = active_by_path.get(&rel) else {
                tracing::warn!(path = %file.path, relative_path = %rel, "Modified file not found in database");
                continue;
            };
            let mut model: media_files::ActiveModel = row.clone().into();
            model.size = Set(Some(file.size));
            model.verified_at = Set(Some(now));
            model.updated_at = Set(now);
            model.update(self.db.conn()).await?;
            if let Some(episode) = row.episode_id {
                ensure_episode_link(self.db.conn(), row.id.0, episode.0, now).await?;
            }
        }
        Ok(())
    }

    /// `Relink.Scan.trash_missing/1` (`Trash.trash_media_file(reason:
    /// :missing, move: false)`): a row whose file is absent is stamped
    /// trashed as `missing` (metadata `trashed_missing: true`); a file that
    /// is back on disk, or that storage does not answer for, leaves its row
    /// active. Returns how many were trashed.
    async fn trash_missing(&self, missing: &[media_files::Model], root: &str) -> usize {
        let now = UtcSeconds::new(self.now());
        let mut trashed = 0;
        for row in missing {
            if let Some(rel) = &row.relative_path
                && !self.missing(&absolute(root, rel)).await
            {
                tracing::info!(media_file_id = %row.id.0, "A file the scan called missing may be on disk; leaving it in place");
                continue;
            }
            let mut meta: Map<String, Value> =
                serde_json::from_str(&drop_trash_state(row.metadata.as_deref()))
                    .unwrap_or_default();
            meta.insert("trashed_missing".to_owned(), Value::Bool(true));
            let mut model: media_files::ActiveModel = row.clone().into();
            model.trashed_at = Set(Some(now));
            model.trashed_reason = Set(Some("missing".to_owned()));
            model.metadata = Set(Some(Value::Object(meta).to_string()));
            model.updated_at = Set(now);
            match model.update(self.db.conn()).await {
                Ok(_) => trashed += 1,
                Err(error) => {
                    tracing::error!(media_file_id = %row.id.0, %error, "Failed to trash a media file missing from disk");
                }
            }
        }
        trashed
    }

    /// `partition_and_restore/3`: a new path where a trashed row of this
    /// library sits is restored (`Trash.restore_media_file/1`); the rest are
    /// unknown.
    async fn partition_and_restore(
        &self,
        new_files: Vec<FoundFile>,
        lp: &LibraryPathData,
        trashed_by_path: &HashMap<String, media_files::Model>,
    ) -> Result<(usize, Vec<FoundFile>), ScanError> {
        let now = UtcSeconds::new(self.now());
        let mut restored = 0;
        let mut unknown = Vec::new();
        for file in new_files {
            let rel = relative(&file.path, &lp.path);
            let Some(row) = trashed_by_path.get(&rel) else {
                unknown.push(file);
                continue;
            };
            // `TrashStore.restore/2`: the library path is occupied (this file),
            // so a trash copy that still exists stays in place and the row keeps
            // its `trashed_path`; otherwise the trash state is dropped.
            let copy_kept = match trashed_path(row.metadata.as_deref()) {
                Some(copy) => !self.missing(&copy).await,
                None => false,
            };
            let mut model: media_files::ActiveModel = row.clone().into();
            model.trashed_at = Set(None);
            model.trashed_reason = Set(None);
            if !copy_kept {
                model.metadata = Set(Some(drop_trash_state(row.metadata.as_deref())));
            }
            model.updated_at = Set(now);
            match model.update(self.db.conn()).await {
                Ok(_) => {
                    if let Some(lib) = &self.lib {
                        lib.keep_after_smart_space_restore(row).await;
                    }
                    if copy_kept {
                        tracing::warn!(path = %file.path, "Restored a trashed media file whose library path was already occupied; the trashed copy was left in place");
                    } else {
                        tracing::info!(path = %file.path, "Restored trashed media file");
                    }
                    restored += 1;
                }
                Err(error) => {
                    tracing::error!(path = %file.path, %error, "Failed to restore trashed media file");
                }
            }
        }
        Ok((restored, unknown))
    }

    /// `Relink.Scan.within/3`: pairs this library's deleted rows with its new
    /// paths (renames). Never fails the scan.
    pub(crate) async fn relink_within(
        &self,
        deleted: Vec<media_files::Model>,
        new_files: Vec<FoundFile>,
        library_paths: &[LibraryPathData],
    ) -> (Vec<media_files::Model>, Vec<FoundFile>) {
        if deleted.is_empty() || new_files.is_empty() {
            return (deleted, new_files);
        }
        let roots = self.roots_of(&deleted).await;
        let mut absent = Vec::new();
        let mut unconfirmed = Vec::new();
        for row in deleted {
            if self.absent(&row, &roots).await {
                absent.push(row);
            } else {
                unconfirmed.push(row);
            }
        }
        let (pairs, gone_left, new_left) = pair(absent, new_files, &roots);
        let (_relinked, failed) = self.relink_all(pairs, library_paths).await;
        let mut gone = unconfirmed;
        gone.extend(gone_left);
        let mut news = new_left;
        for (row, info) in failed {
            gone.push(row);
            news.push(info);
        }
        (gone, news)
    }

    /// `Relink.Scan.across/4`: pairs unknown paths with rows of other
    /// libraries whose files are gone, or rows trashed as missing.
    async fn relink_across(
        &self,
        unknown: Vec<FoundFile>,
        new_files: Vec<FoundFile>,
        lp: &LibraryPathData,
        library_paths: &[LibraryPathData],
    ) -> (Vec<FoundFile>, Vec<FoundFile>) {
        if unknown.is_empty() {
            return (unknown, new_files);
        }
        let candidates = match self.relink_candidates(&unknown, lp).await {
            Ok(c) => c,
            Err(error) => {
                tracing::warn!(library_path_id = %lp.id, %error, "Cross-library relink failed; treating found files as new");
                return (unknown, new_files);
            }
        };
        let roots = self.roots_of(&candidates).await;
        let mut gone = Vec::new();
        for row in candidates {
            if trashed_path(row.metadata.as_deref()).is_some() {
                continue;
            }
            let is_gone =
                if row.trashed_at.is_some() && row.trashed_reason.as_deref() == Some("missing") {
                    self.not_present(&row, &roots).await
                } else {
                    self.absent(&row, &roots).await
                };
            if is_gone {
                gone.push(row);
            }
        }
        let (pairs, _, unknown_left) = pair(gone, unknown, &roots);
        let (relinked, failed) = self.relink_all(pairs, library_paths).await;
        let relinked_paths: HashSet<String> = relinked.into_iter().map(|(_, f)| f.path).collect();
        let mut unknown = unknown_left;
        unknown.extend(failed.into_iter().map(|(_, f)| f));
        let new_files = new_files
            .into_iter()
            .filter(|f| !relinked_paths.contains(&f.path))
            .collect();
        (unknown, new_files)
    }

    async fn relink_candidates(
        &self,
        unknown: &[FoundFile],
        lp: &LibraryPathData,
    ) -> Result<Vec<media_files::Model>, ScanError> {
        let mut sizes: Vec<i64> = unknown.iter().map(|f| f.size).collect();
        sizes.sort_unstable();
        sizes.dedup();
        let this = updatable(&lp.id);
        let mut out = Vec::new();
        for chunk in sizes.chunks(RELINK_CHUNK) {
            let mut elsewhere = Condition::all().add(media_files::Column::TrashedAt.is_null());
            if let Some(id) = this {
                elsewhere = elsewhere.add(media_files::Column::LibraryPathId.ne(DbUuid(id)));
            }
            let rows = media_files::Entity::find()
                .filter(media_files::Column::Size.is_in(chunk.iter().copied()))
                .filter(
                    Condition::any()
                        .add(
                            Condition::all()
                                .add(media_files::Column::TrashedAt.is_not_null())
                                .add(media_files::Column::TrashedReason.eq("missing")),
                        )
                        .add(elsewhere),
                )
                .all(self.db.conn())
                .await?;
            out.extend(rows);
        }
        Ok(out)
    }

    pub(crate) async fn roots_of(&self, rows: &[media_files::Model]) -> HashMap<Uuid, String> {
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.library_path_id.map(|i| i.0))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        match &self.paths {
            Some(p) if !ids.is_empty() => p.roots(&ids).await.unwrap_or_default(),
            _ => HashMap::new(),
        }
    }

    /// Whether nothing is at a stored path (absolute local or `s3://`). Only a
    /// definite not-found says so; a permission or I/O error, or a storage
    /// outage, does not.
    async fn missing(&self, path: &str) -> bool {
        if path.starts_with("s3://") {
            let Some(lib) = &self.lib else {
                return false;
            };
            return match lib.storage().at(path).await {
                Ok(source) => source.stat().await.is_err_and(|error| error.is_not_found()),
                Err(error) => error.is_not_found(),
            };
        }
        match tokio::fs::metadata(mydia_core::paths::to_native(path)).await {
            Ok(_) => false,
            Err(error) => matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ),
        }
    }

    /// `Relink.Scan.absent?/1`: the file is definitely not where the row
    /// says: a local library whose root exists and is non-empty, and no file
    /// at the row's path; for S3 only a definite not-found from a stat.
    pub(crate) async fn absent(
        &self,
        row: &media_files::Model,
        roots: &HashMap<Uuid, String>,
    ) -> bool {
        let Some(root) = row.library_path_id.and_then(|l| roots.get(&l.0)) else {
            return false;
        };
        let Some(rel) = &row.relative_path else {
            return false;
        };
        if root.starts_with("s3://") {
            let Some(lib) = &self.lib else {
                return false;
            };
            return match lib.storage().source(root, rel).await {
                Ok(source) => source.stat().await.is_err_and(|error| error.is_not_found()),
                Err(error) => error.is_not_found(),
            };
        }
        let root_present = match std::fs::read_dir(root) {
            Ok(mut entries) => entries.next().is_some(),
            Err(_) => false,
        };
        root_present
            && !tokio::fs::try_exists(absolute(root, rel))
                .await
                .unwrap_or(true)
    }

    /// Whether the file of a row trashed as missing is still gone. A row whose
    /// library is no longer configured has no place to be at.
    async fn not_present(&self, row: &media_files::Model, roots: &HashMap<Uuid, String>) -> bool {
        let (Some(root), Some(rel)) = (
            row.library_path_id.and_then(|l| roots.get(&l.0)),
            &row.relative_path,
        ) else {
            return true;
        };
        self.missing(&absolute(root, rel)).await
    }

    /// `Relink.relink_all/2` in one transaction, each relink in a
    /// savepoint: `(relinked, failed)`. A raise rolls every relink back and
    /// counts them all as failed.
    async fn relink_all(
        &self,
        pairs: Vec<(media_files::Model, FoundFile)>,
        library_paths: &[LibraryPathData],
    ) -> (
        Vec<(media_files::Model, FoundFile)>,
        Vec<(media_files::Model, FoundFile)>,
    ) {
        if pairs.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let now = UtcSeconds::new(self.now());
        let lps: Vec<(Uuid, String)> = library_paths
            .iter()
            .filter_map(|lp| updatable(&lp.id).map(|id| (id, lp.path.clone())))
            .collect();
        let work = pairs.clone();
        let result = self
            .db
            .write_txn(move |txn| {
                Box::pin(async move {
                    let mut relinked = Vec::new();
                    let mut failed = Vec::new();
                    for (row, info) in work {
                        let Some((lp_id, rel)) = calculate_relative_path(&info.path, &lps) else {
                            tracing::warn!(media_file_id = %row.id.0, to = %info.path, "Could not relink a renamed or moved file; treating it as new");
                            failed.push((row, info));
                            continue;
                        };
                        let sp = txn.begin().await?;
                        let row_id = row.id;
                        let row_episode = row.episode_id;
                        let mut model: media_files::ActiveModel = row.clone().into();
                        model.library_path_id = Set(Some(DbUuid(lp_id)));
                        model.relative_path = Set(Some(rel));
                        model.path = Set(Some(info.path.clone()));
                        model.size = Set(Some(info.size));
                        model.verified_at = Set(Some(now));
                        model.trashed_at = Set(None);
                        model.trashed_reason = Set(None);
                        model.metadata = Set(Some(drop_trash_state(row.metadata.as_deref())));
                        model.updated_at = Set(now);
                        match model.update(&sp).await {
                            Ok(updated) => {
                                // `Library.update_media_file_scan/2` taps
                                // `EpisodeLinks.ensure_episode_link/1`.
                                if let Some(episode) = row_episode
                                    && let Err(error) = ensure_episode_link(
                                        &sp,
                                        updated.id.0,
                                        episode.0,
                                        now,
                                    )
                                    .await
                                {
                                    sp.rollback().await?;
                                    tracing::warn!(media_file_id = %row_id.0, to = %info.path, %error, "Could not relink a renamed or moved file; treating it as new");
                                    failed.push((row, info));
                                    continue;
                                }
                                sp.commit().await?;
                                tracing::info!(media_file_id = %row_id.0, to = %info.path, "Relinked a file renamed or moved outside Mydia");
                                relinked.push((row, info));
                            }
                            Err(error) => {
                                sp.rollback().await?;
                                tracing::warn!(media_file_id = %row_id.0, to = %info.path, %error, "Could not relink a renamed or moved file; treating it as new");
                                failed.push((row, info));
                            }
                        }
                    }
                    Ok((relinked, failed))
                })
            })
            .await;
        match result {
            Ok(r) => r,
            Err(error) => {
                tracing::warn!(%error, "Relinking renamed files failed; handling them as deleted and new");
                (Vec::new(), pairs)
            }
        }
    }

    /// `ImportCandidates.delete_missing/3`: deletes this library's
    /// candidates whose path is not on disk.
    async fn delete_missing_candidates(
        &self,
        lp: Uuid,
        root: &str,
        on_disk: &[String],
        walked: &Walked,
    ) -> Result<u64, ScanError> {
        let on_disk: HashSet<&str> = on_disk.iter().map(String::as_str).collect();
        let rows: Vec<(DbUuid, String)> = import_candidates::Entity::find()
            .select_only()
            .column(import_candidates::Column::Id)
            .column(import_candidates::Column::RelativePath)
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp)))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let missing: Vec<DbUuid> = rows
            .into_iter()
            .filter(|(_, rel)| {
                !on_disk.contains(rel.as_str()) && !walked.hides(&absolute(root, rel))
            })
            .map(|(id, _)| id)
            .collect();
        let mut deleted = 0;
        for chunk in missing.chunks(500) {
            deleted += import_candidates::Entity::delete_many()
                .filter(import_candidates::Column::Id.is_in(chunk.iter().copied()))
                .exec(self.db.conn())
                .await?
                .rows_affected;
        }
        Ok(deleted)
    }

    /// `discover_unknown_paths/3`: every unknown path of a compatible parsed
    /// type becomes or refreshes a candidate, then outstanding candidates go
    /// to the matcher. Returns `(candidate writes, promoted)`.
    async fn discover(
        &self,
        lp: &LibraryPathData,
        lp_id: Uuid,
        unknown: &[FoundFile],
    ) -> Result<(usize, usize), ScanError> {
        let mut writes = 0;
        for file in unknown {
            let parsed = parse::parse_with_path(&file.path);
            if !type_compatible(&lp.r#type, parsed.r#type) {
                tracing::debug!(path = %file.path, "Skipping a library-type-incompatible file during discovery");
                continue;
            }
            match self.upsert_candidate(lp, lp_id, file, &parsed).await {
                Ok(()) => writes += 1,
                Err(error) => {
                    tracing::warn!(library_path_id = %lp.id, path = %file.path, %error, "Could not upsert an import candidate during a scan");
                }
            }
        }
        let promoted = self.match_outstanding(lp, lp_id).await?;
        if writes > 0 {
            tracing::info!(library_path_id = %lp.id, count = writes, "Discovered unrecognized paths during scan");
        }
        Ok((writes, promoted))
    }

    async fn upsert_candidate(
        &self,
        lp: &LibraryPathData,
        lp_id: Uuid,
        file: &FoundFile,
        parsed: &parse::Parsed,
    ) -> Result<(), ScanError> {
        let now = UtcSeconds::new(self.now());
        let rel = relative(&file.path, &lp.path);
        let mtime = UtcSeconds::new(file.modified_at);
        let anchor = anchor_for(&file.path, &lp.path);
        let mut info = BTreeMap::new();
        info.insert("episodes", json!(parsed.episodes));
        info.insert("is_extra", json!(parsed.is_extra));
        info.insert("is_sample", json!(parsed.is_sample));
        info.insert("is_trailer", json!(parsed.is_trailer));
        info.insert("season", json!(parsed.season));
        info.insert("type", json!(parsed.r#type));
        let parsed_info = serde_json::to_string(&info).unwrap_or_else(|_| "{}".to_owned());
        let existing = import_candidates::Entity::find()
            .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
            .filter(import_candidates::Column::RelativePath.eq(rel.clone()))
            .one(self.db.conn())
            .await?;
        match existing {
            None => {
                let model = import_candidates::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    library_path_id: Set(DbUuid(lp_id)),
                    relative_path: Set(rel),
                    anchor_key: Set(anchor.cluster_key),
                    size: Set(Some(file.size)),
                    mtime: Set(Some(mtime)),
                    parsed_info: Set(Some(parsed_info)),
                    provider_type: Set(None),
                    provider_id: Set(None),
                    title: Set(None),
                    year: Set(None),
                    media_type: Set(Some(parsed.r#type.to_owned())),
                    confidence: Set(None),
                    attempts: Set(0),
                    last_error: Set(None),
                    next_retry_at: Set(None),
                    dismissed_at: Set(None),
                    discovered_at: Set(now),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                    queued_op: Set(None),
                    queued_at: Set(None),
                    queue_error: Set(None),
                    returned_at: Set(None),
                };
                model.insert(self.db.conn()).await?;
            }
            Some(row) => {
                let changed = row.size != Some(file.size) || row.mtime.is_some_and(|m| m != mtime);
                let mut model: import_candidates::ActiveModel = row.clone().into();
                model.anchor_key = Set(anchor.cluster_key);
                model.size = Set(Some(file.size));
                model.mtime = Set(Some(mtime));
                model.media_type = Set(Some(parsed.r#type.to_owned()));
                // JsonMapType compares decoded maps, so key order is irrelevant.
                let same_info = row
                    .parsed_info
                    .as_deref()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    == serde_json::from_str::<Value>(&parsed_info).ok();
                if !same_info {
                    model.parsed_info = Set(Some(parsed_info));
                }
                if changed {
                    model.provider_type = Set(None);
                    model.provider_id = Set(None);
                    model.title = Set(None);
                    model.year = Set(None);
                    model.confidence = Set(None);
                    model.attempts = Set(0);
                    model.last_error = Set(None);
                    model.next_retry_at = Set(None);
                }
                // Ecto writes nothing (not even `updated_at`) when no field changed.
                if model.is_changed() {
                    model.updated_at = Set(now);
                    model.update(self.db.conn()).await?;
                }
            }
        }
        Ok(())
    }

    /// `match_outstanding_candidates/4`: keyset pages of outstanding
    /// candidates (undismissed, no `provider_id`, retry time reached) handed
    /// to the matcher. Without a matcher, nothing is promoted: every candidate
    /// stays outstanding for the import review.
    async fn match_outstanding(
        &self,
        lp: &LibraryPathData,
        lp_id: Uuid,
    ) -> Result<usize, ScanError> {
        let Some(matcher) = &self.matcher else {
            return Ok(0);
        };
        let now = UtcSeconds::new(self.now());
        let mut after: Option<DbUuid> = None;
        let mut promoted = 0;
        for _ in 0..MAX_MATCH_PAGES {
            let mut q = import_candidates::Entity::find()
                .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(lp_id)))
                .filter(import_candidates::Column::DismissedAt.is_null())
                .filter(import_candidates::Column::ProviderId.is_null())
                .filter(
                    Condition::any()
                        .add(import_candidates::Column::NextRetryAt.is_null())
                        .add(import_candidates::Column::NextRetryAt.lte(now)),
                );
            if let Some(after) = after {
                q = q.filter(import_candidates::Column::Id.gt(after));
            }
            let page = q
                .order_by_asc(import_candidates::Column::Id)
                .limit(DISCOVERY_CHUNK)
                .all(self.db.conn())
                .await?;
            let Some(last) = page.last() else {
                break;
            };
            after = Some(last.id);
            let chunk: Vec<OutstandingCandidate> = page
                .into_iter()
                .map(|c| OutstandingCandidate {
                    id: c.id.0,
                    absolute_path: absolute(&lp.path, &c.relative_path),
                    relative_path: c.relative_path,
                    media_type: c.media_type,
                })
                .collect();
            match matcher.match_and_ingest(lp, chunk).await {
                Ok(n) => promoted += n,
                Err(error) => {
                    tracing::warn!(library_path_id = %lp.id, %error, "Candidate matching failed");
                }
            }
        }
        Ok(promoted)
    }
}

/// `EpisodeLinks.ensure_episode_link/1`: inserts the `(file, episode)`
/// link, doing nothing on conflict.
async fn ensure_episode_link(
    conn: &impl ConnectionTrait,
    file: Uuid,
    episode: Uuid,
    now: UtcSeconds,
) -> Result<(), ScanError> {
    let model = media_file_episodes::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        media_file_id: Set(DbUuid(file)),
        episode_id: Set(DbUuid(episode)),
        inserted_at: Set(now),
        updated_at: Set(now),
    };
    media_file_episodes::Entity::insert(model)
        .on_conflict_do_nothing_on([
            media_file_episodes::Column::MediaFileId,
            media_file_episodes::Column::EpisodeId,
        ])
        .exec(conn)
        .await?;
    Ok(())
}

/// `MediaFiles.calculate_relative_path/2`: the stored library (longest
/// matching root, compared with a trailing `/`) and the path under it.
/// Roots saved with native Windows separators compare in their stored form.
pub(crate) fn calculate_relative_path(
    path: &str,
    lps: &[(Uuid, String)],
) -> Option<(Uuid, String)> {
    let path = mydia_core::paths::to_stored(Path::new(path));
    lps.iter()
        .map(|(id, root)| (id, mydia_core::paths::to_stored(Path::new(root))))
        .filter(|(_, root)| path.starts_with(&format!("{}/", root.trim_end_matches('/'))))
        .max_by_key(|(_, root)| root.chars().count())
        .map(|(id, root)| {
            (
                *id,
                path.strip_prefix(root.as_str())
                    .unwrap_or(&path)
                    .trim_start_matches('/')
                    .to_owned(),
            )
        })
}

/// `Relink.pair/2`: a gone row and a found file pair when their sizes are
/// equal, they share a directory or a file name, and they do not name
/// different episodes; only one-to-one edges pair. Rows holding a trash copy
/// never pair.
fn pair(
    gone: Vec<media_files::Model>,
    found: Vec<FoundFile>,
    roots: &HashMap<Uuid, String>,
) -> (
    Vec<(media_files::Model, FoundFile)>,
    Vec<media_files::Model>,
    Vec<FoundFile>,
) {
    let gone_path = |g: &media_files::Model| -> Option<String> {
        let rel = g.relative_path.as_deref()?;
        match g.library_path_id.and_then(|l| roots.get(&l.0)) {
            Some(root) => Some(absolute(root, rel)),
            None => Some(rel.to_owned()),
        }
    };
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for (gi, g) in gone.iter().enumerate() {
        let (Some(gp), Some(size)) = (gone_path(g), g.size) else {
            continue;
        };
        if trashed_path(g.metadata.as_deref()).is_some() {
            continue;
        }
        for (fi, f) in found.iter().enumerate() {
            if f.size == size && same_dir_or_name(&gp, &f.path) && same_episode(&gp, &f.path) {
                edges.push((gi, fi));
            }
        }
    }
    let mut gdeg: HashMap<usize, usize> = HashMap::new();
    let mut fdeg: HashMap<usize, usize> = HashMap::new();
    for (g, f) in &edges {
        *gdeg.entry(*g).or_default() += 1;
        *fdeg.entry(*f).or_default() += 1;
    }
    let pairs: Vec<(usize, usize)> = edges
        .into_iter()
        .filter(|(g, f)| gdeg[g] == 1 && fdeg[f] == 1)
        .collect();
    let paired_g: HashSet<usize> = pairs.iter().map(|p| p.0).collect();
    let paired_f: HashSet<usize> = pairs.iter().map(|p| p.1).collect();
    let out = pairs
        .iter()
        .map(|(g, f)| (gone[*g].clone(), found[*f].clone()))
        .collect();
    let gone_left = gone
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !paired_g.contains(i))
        .map(|(_, g)| g)
        .collect();
    let found_left = found
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !paired_f.contains(i))
        .map(|(_, f)| f)
        .collect();
    (out, gone_left, found_left)
}

fn same_dir_or_name(a: &str, b: &str) -> bool {
    let (a, b) = (Path::new(a), Path::new(b));
    a.parent() == b.parent() || a.file_name() == b.file_name()
}

fn same_episode(a: &str, b: &str) -> bool {
    match (episode_identity(a), episode_identity(b)) {
        (Some(x), Some(y)) => x == y,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_pairing_refuses_a_rename_across_different_episodes() {
        // A pair naming different episodes is a renumber, not a rename.
        assert!(!same_episode("/tv/Show S01E01.mkv", "/tv/Show S01E02.mkv"));
        // A name with no episode marker on either side says nothing either way.
        assert!(same_episode(
            "/m/10x10 (2018)/10x10 (2018).mkv",
            "/m/10x10 (2018)/10x10 (2018) copy.mkv"
        ));
        assert!(same_episode("/m/Heat (1995).mkv", "/m/Heat.mkv"));
    }

    #[test]
    fn relative_path_picks_the_longest_root() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let lps = vec![
            (a, "/media/tv".to_owned()),
            (b, "/media/tv/kids/".to_owned()),
        ];
        assert_eq!(
            calculate_relative_path("/media/tv/kids/x.mkv", &lps),
            Some((b, "x.mkv".to_owned()))
        );
        assert_eq!(
            calculate_relative_path("/media/tv_extras/x.mkv", &lps),
            None
        );
    }

    #[test]
    fn trash_state_is_dropped_and_other_keys_kept() {
        let out = drop_trash_state(Some(
            r#"{"duration":1.5,"trashed_path":"/t","trashed_missing":true}"#,
        ));
        assert_eq!(out, r#"{"duration":1.5}"#);
        assert_eq!(trashed_path(Some(r#"{"trashed_path":""}"#)), None);
    }
}
