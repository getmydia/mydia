//! Moves trashed media off the library path and back
//! (`Mydia.Library.TrashStore`).
//!
//! The file has to move: a trashed row's file left on the library path is
//! seen by the next scan as new and restored. By default the trash is a
//! `.mydia-trash` directory beside the library root when that is on the same
//! filesystem (an atomic rename), else inside the library root (the scanner
//! skips it). `MYDIA_TRASH_DIR` collects every local library's trash in one
//! directory. An S3 library trashes inside its own bucket at
//! `<library prefix>.mydia-trash/<media_file_id>/<basename>`. Each file gets
//! its own container `<root>/<media_file_id>/<basename>`.

use std::path::{Component, Path, PathBuf};

use crate::storage::{self, Storage, StorageError, StorageErrorKind, TRASH_DIR_NAME, join};

/// Where a trashed row's bytes are, as recorded on the row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashState {
    /// Moved to this stored path (absolute or `s3://`).
    Moved(String),
    /// Nothing was on disk to move when it was trashed. Nothing at the
    /// library path may ever be deleted for it.
    Missing,
    /// Trashed before the markers existed: the file is at the library path.
    Legacy,
}

/// The outcome of [`store`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    Moved(String),
    Missing,
}

/// Why a file could not be moved into (or out of) the trash.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    /// `move: false` and the file is present.
    #[error("file_present")]
    FilePresent,
    /// The library root no longer resolves.
    #[error("path_not_resolved")]
    PathNotResolved,
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// One media file as the trash store sees it.
#[derive(Debug, Clone)]
pub struct FileLocation {
    pub id: String,
    /// The library root (`library_paths.path`), when the row has one.
    pub root: Option<String>,
    pub relative_path: Option<String>,
}

impl FileLocation {
    fn is_s3(&self) -> bool {
        self.root.as_deref().is_some_and(storage::is_s3_path)
    }

    /// `MediaFile.absolute_path/1`: `None` for an S3 library.
    pub fn absolute_path(&self) -> Option<String> {
        match (&self.root, &self.relative_path) {
            (Some(root), Some(rel)) if !storage::is_s3_path(root) => Some(join(root, rel)),
            _ => None,
        }
    }

    /// `MediaFile.storage_path/1`: absolute or `s3://`.
    pub fn storage_path(&self) -> Option<String> {
        match (&self.root, &self.relative_path) {
            (Some(root), Some(rel)) => Some(join(root, rel)),
            _ => None,
        }
    }
}

/// The trash root of a library root (`root_for_library/1`).
pub fn root_for_library(root: &str, trash_dir: Option<&Path>) -> String {
    if storage::is_s3_path(root) {
        return join(root, TRASH_DIR_NAME);
    }
    match trash_dir {
        Some(dir) if !dir.as_os_str().is_empty() => mydia_core::paths::to_stored(dir),
        _ => default_root(root),
    }
}

/// `Path.expand/1` without touching the filesystem.
fn expand(path: &str) -> PathBuf {
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    };
    // The prefix (a Windows drive or share) and root are kept as they are;
    // `..` never climbs above them.
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            Component::Normal(s) => out.push(s),
            Component::Prefix(_) | Component::RootDir => out.push(c),
            Component::CurDir => {}
        }
    }
    out
}

/// Beside the library root when that is a usable sibling on the same
/// filesystem, else inside it.
pub fn default_root(path: &str) -> String {
    let expanded = expand(path);
    let parent = expanded.parent().map(Path::to_path_buf);
    match parent {
        Some(parent)
            if parent != expanded
                && parent.parent().is_some()
                && same_filesystem(&expanded, &parent) =>
        {
            mydia_core::paths::to_stored(&parent.join(TRASH_DIR_NAME))
        }
        _ => mydia_core::paths::to_stored(&expanded.join(TRASH_DIR_NAME)),
    }
}

fn same_filesystem(a: &Path, b: &Path) -> bool {
    crate::fs_identity::same_volume(a, b)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn dirname(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) => "/",
        Some(i) => &path[..i],
        None => ".",
    }
}

/// Moves the file into the trash (`store/2`). `Missing` when there is
/// nothing to move (no resolvable path, or the file is gone; on S3 only a
/// definite not-found). With `move_file == false` a present file is never
/// touched: [`StoreError::FilePresent`].
pub async fn store(
    storage: &Storage,
    file: &FileLocation,
    move_file: bool,
    trash_dir: Option<&Path>,
) -> Result<Stored, StoreError> {
    let (Some(root), Some(rel)) = (&file.root, &file.relative_path) else {
        return Ok(Stored::Missing);
    };
    if file.is_s3() {
        let source = storage.source(root, rel).await?;
        return match source.stat().await {
            Err(e) if e.is_not_found() => Ok(Stored::Missing),
            Err(e) => Err(e.into()),
            Ok(_) if !move_file => Err(StoreError::FilePresent),
            Ok(_) => {
                let destination = join(
                    &join(&root_for_library(root, trash_dir), &file.id),
                    basename(rel),
                );
                let target = storage.at(&destination).await?;
                storage::rename(&source, &target).await?;
                tracing::info!(media_file_id = %file.id, to = %destination, "Moved a media file into the trash directory");
                Ok(Stored::Moved(destination))
            }
        };
    }
    let source_path = join(root, rel);
    let source = storage::Source::local_file(&source_path);
    if !tokio::fs::try_exists(&source_path).await.unwrap_or(false) {
        return Ok(Stored::Missing);
    }
    if !move_file {
        return Err(StoreError::FilePresent);
    }
    let destination = join(
        &join(&root_for_library(root, trash_dir), &file.id),
        basename(&source_path),
    );
    let target = storage::Source::local_file(&destination);
    match storage::rename(&source, &target).await {
        Ok(()) => {
            tracing::info!(media_file_id = %file.id, from = %source_path, to = %destination, "Moved a media file into the trash directory");
            Ok(Stored::Moved(destination))
        }
        Err(e) => {
            tracing::error!(media_file_id = %file.id, from = %source_path, to = %destination, error = %e, "Could not move a media file into the trash directory; leaving it in the library");
            Err(e.into())
        }
    }
}

/// The outcome of [`restore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    /// Back at its library path (or there were no bytes to move).
    Restored,
    /// The library path is occupied; the trashed copy stays where it is and
    /// the row keeps pointing at it.
    TrashCopyRetained,
}

/// Moves a trashed file back to its library path (`restore/2`).
pub async fn restore(
    storage: &Storage,
    file: &FileLocation,
    trash_path: Option<&str>,
) -> Result<Restored, StoreError> {
    let Some(trash_path) = trash_path else {
        return Ok(Restored::Restored);
    };
    if storage::is_s3_path(trash_path) {
        let trashed = storage.at(trash_path).await?;
        let (Some(root), Some(rel)) = (&file.root, &file.relative_path) else {
            return Err(StoreError::PathNotResolved);
        };
        let original = storage.source(root, rel).await?;
        return match (trashed.stat().await, original.stat().await) {
            (Err(e), _) if e.is_not_found() => {
                tracing::warn!(media_file_id = %file.id, trashed_path = trash_path, "Restoring a media file whose trashed copy is gone from disk");
                Ok(Restored::Restored)
            }
            (Ok(_), Ok(_)) => {
                retained_warning(file, trash_path);
                Ok(Restored::TrashCopyRetained)
            }
            (Ok(_), Err(e)) if e.is_not_found() => {
                storage::rename(&trashed, &original).await?;
                Ok(Restored::Restored)
            }
            (Err(e), _) | (Ok(_), Err(e)) => Err(e.into()),
        };
    }
    if !tokio::fs::try_exists(trash_path).await.unwrap_or(false) {
        tracing::warn!(media_file_id = %file.id, trashed_path = trash_path, "Restoring a media file whose trashed copy is gone from disk");
        return Ok(Restored::Restored);
    }
    let Some(destination) = file.absolute_path() else {
        tracing::error!(media_file_id = %file.id, trashed_path = trash_path, "Cannot restore a trashed media file: its library path no longer resolves");
        return Err(StoreError::PathNotResolved);
    };
    if tokio::fs::try_exists(&destination).await.unwrap_or(false) {
        retained_warning(file, trash_path);
        return Ok(Restored::TrashCopyRetained);
    }
    let from = storage::Source::local_file(trash_path);
    let to = storage::Source::local_file(&destination);
    match storage::rename(&from, &to).await {
        Ok(()) => {
            prune_container(trash_path).await;
            tracing::info!(media_file_id = %file.id, from = trash_path, to = %destination, "Restored a media file from the trash directory");
            Ok(Restored::Restored)
        }
        Err(e) => {
            tracing::error!(media_file_id = %file.id, from = trash_path, to = %destination, error = %e, "Could not restore a media file from the trash directory");
            Err(e.into())
        }
    }
}

fn retained_warning(file: &FileLocation, trash_path: &str) {
    tracing::error!(
        media_file_id = %file.id,
        trashed_path = trash_path,
        "Restoring a media file whose library path is already occupied; leaving the trashed copy in place rather than overwriting what is there. The trashed copy stays referenced by the row so it remains recoverable, but nothing will delete it automatically - remove it by hand once you have decided which copy you want."
    );
}

/// Permanently deletes the bytes behind a trashed row (`discard/2`). `Ok`
/// only when nothing is left; on an error the caller keeps the row.
pub async fn discard(
    storage: &Storage,
    file: &FileLocation,
    state: &TrashState,
) -> Result<(), StoreError> {
    match state {
        TrashState::Moved(trash_path) if storage::is_s3_path(trash_path) => {
            storage.at(trash_path).await?.delete().await?;
            if let Some(path) = file.storage_path() {
                delete_nfo_for_file(storage, &path).await;
            }
            Ok(())
        }
        TrashState::Moved(trash_path) => {
            let result = delete_file(file, trash_path).await;
            prune_container(trash_path).await;
            result?;
            if let Some(path) = file.absolute_path() {
                delete_nfo_for_file(storage, &path).await;
            }
            Ok(())
        }
        TrashState::Missing => {
            tracing::debug!(media_file_id = %file.id, "Purging a media file that was already missing from disk when it was trashed; leaving the library path untouched");
            Ok(())
        }
        TrashState::Legacy => match file.absolute_path() {
            None => Ok(()),
            Some(path) => {
                delete_file(file, &path).await?;
                delete_nfo_for_file(storage, &path).await;
                Ok(())
            }
        },
    }
}

async fn delete_file(file: &FileLocation, path: &str) -> Result<(), StoreError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {
            tracing::info!(media_file_id = %file.id, path, "Permanently deleted a trashed media file");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            tracing::error!(media_file_id = %file.id, path, error = %e, "Could not permanently delete a trashed media file; keeping its row so the next purge retries rather than orphaning the bytes");
            Err(StorageError::from_io(&e, path).into())
        }
    }
}

/// The per-file container only ever holds one file; rmdir refuses a
/// non-empty one, which is the guard wanted.
async fn prune_container(trash_path: &str) {
    let _ = tokio::fs::remove_dir(dirname(trash_path)).await;
}

/// `NfoWriter.delete_nfo_for_file/1`: removes `<rootname>.nfo` beside a
/// stored path when it exists. Failures are logged.
pub async fn delete_nfo_for_file(storage: &Storage, path: &str) {
    let nfo = format!("{}.nfo", rootname(path));
    if storage.path_exists(&nfo).await {
        match storage.at(&nfo).await {
            Ok(source) => match source.delete().await {
                Ok(()) => tracing::info!(path = %nfo, "Deleted NFO file"),
                Err(e) => tracing::warn!("Failed to delete NFO file {nfo}: {e}"),
            },
            Err(e) => tracing::warn!("Failed to delete NFO file {nfo}: {e}"),
        }
    }
}

/// `Path.rootname/1`: the path without the last segment's extension.
fn rootname(path: &str) -> &str {
    let base_start = path.rfind('/').map_or(0, |i| i + 1);
    match path[base_start..].rfind('.') {
        Some(0) | None => path,
        Some(i) => &path[..base_start + i],
    }
}

/// One `<root>/<id>` container the audit found that nothing will purge.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct AuditEntry {
    pub path: String,
    /// The row that keeps it (`retained`), else `None`.
    pub media_file_id: Option<String>,
    pub bytes: u64,
}

/// `TrashStore.audit/0`'s result.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize, utoipa::ToSchema,
)]
pub struct Audit {
    pub retained: Vec<AuditEntry>,
    pub orphaned: Vec<AuditEntry>,
}

/// Both entries of an audit in the order [`sweep`] acts on them.
impl Audit {
    pub fn entries(&self) -> impl Iterator<Item = &AuditEntry> {
        self.retained.iter().chain(&self.orphaned)
    }
}

/// The container at `path` when it is still a direct child directory of
/// one of `roots`: the only paths [`sweep`] may delete. Its byte count is
/// read from disk now.
pub(crate) async fn container_at(roots: &[String], path: &str) -> Option<Container> {
    let parent = dirname(path);
    if !roots.iter().any(|root| root == parent) {
        return None;
    }
    let container = Path::new(path);
    if !tokio::fs::metadata(container)
        .await
        .is_ok_and(|m| m.is_dir())
    {
        return None;
    }
    Some(Container {
        id: basename(path).to_owned(),
        path: path.to_owned(),
        bytes: bytes_in(container).await,
    })
}

/// A container on disk.
#[derive(Debug, Clone)]
pub(crate) struct Container {
    pub id: String,
    pub path: String,
    pub bytes: u64,
}

/// The containers directly inside `root`; a missing root is empty, an
/// unreadable one is logged and skipped.
pub(crate) async fn containers_in(root: &str) -> Vec<Container> {
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            tracing::warn!(root, error = %e, "Could not list a trash root during audit");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            out.push(Container {
                id: entry.file_name().to_string_lossy().into_owned(),
                path: mydia_core::paths::to_stored(&path),
                bytes: bytes_in(&path).await,
            });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// Regular-file bytes under `path`; symlinks are not followed.
async fn bytes_in(path: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            match tokio::fs::symlink_metadata(entry.path()).await {
                Ok(m) if m.is_dir() => stack.push(entry.path()),
                Ok(m) if m.is_file() => total += m.len(),
                _ => {}
            }
        }
    }
    total
}

/// How the audit classifies a container against its row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Class {
    Tracked,
    Retained,
    Orphaned,
}

/// `classify/2`: no row is orphaned; a trashed row owns the container its
/// recorded path points into (no recorded path: tracked, it may be mid-trash);
/// an untrashed row still pointing here is retained.
pub(crate) fn classify(container: &Container, row: Option<(bool, Option<&str>)>) -> Class {
    match row {
        Some((true, path)) if path.is_none_or(|p| dirname(p) == container.path) => Class::Tracked,
        Some((false, Some(path))) if dirname(path) == container.path => Class::Retained,
        _ => Class::Orphaned,
    }
}

/// `TrashStore.sweep/1`'s result.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct SweepResult {
    pub swept: u64,
    pub bytes: u64,
    pub skipped: u64,
}

/// A container younger than this may be a trash still in flight.
const SWEEP_MIN_AGE_SECS: i64 = 3600;

/// Permanently deletes the audited containers, skipping any modified in
/// the last hour (`sweep/1`).
pub async fn sweep(entries: &[AuditEntry], now: chrono::DateTime<chrono::Utc>) -> SweepResult {
    let cutoff = now.timestamp() - SWEEP_MIN_AGE_SECS;
    let mut result = SweepResult::default();
    for entry in entries {
        let old_enough = tokio::fs::metadata(&entry.path)
            .await
            .ok()
            .and_then(|m| m.modified().ok())
            .is_some_and(|t| chrono::DateTime::<chrono::Utc>::from(t).timestamp() <= cutoff);
        if !old_enough {
            result.skipped += 1;
            continue;
        }
        match tokio::fs::remove_dir_all(&entry.path).await {
            Ok(()) => {
                result.swept += 1;
                result.bytes += entry.bytes;
            }
            Err(e) => {
                tracing::error!(path = %entry.path, error = %e, "Could not sweep a trash container");
                result.skipped += 1;
            }
        }
    }
    result
}

/// `true` when `e` says the file is simply absent.
pub fn is_missing(e: &StoreError) -> bool {
    matches!(e, StoreError::Storage(s) if s.kind == StorageErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rootname_drops_the_last_extension() {
        assert_eq!(rootname("/m/a.b/Film.mkv"), "/m/a.b/Film");
        assert_eq!(rootname("/m/.hidden"), "/m/.hidden");
        assert_eq!(rootname("s3://x/y/ep.mp4"), "s3://x/y/ep");
    }

    #[test]
    fn s3_trash_lives_in_the_library_prefix() {
        assert_eq!(
            root_for_library("s3://media/movies", Some(Path::new("/elsewhere"))),
            "s3://media/movies/.mydia-trash"
        );
        assert_eq!(
            root_for_library("/media/movies", Some(Path::new("/trash"))),
            "/trash"
        );
    }

    #[test]
    fn default_root_of_a_mount_root_is_inside() {
        #[cfg(unix)]
        assert_eq!(
            default_root("/nonexistent-root"),
            "/nonexistent-root/.mydia-trash"
        );
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("movies");
        std::fs::create_dir(&lib).unwrap();
        assert_eq!(
            default_root(&mydia_core::paths::to_stored(&lib)),
            mydia_core::paths::to_stored(&dir.path().join(".mydia-trash"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn default_root_keeps_the_drive() {
        assert_eq!(
            default_root(r"Q:\nonexistent\movies"),
            "Q:/nonexistent/movies/.mydia-trash"
        );
        assert_eq!(default_root("Q:/a/../b"), "Q:/b/.mydia-trash");
    }

    #[test]
    fn classify_follows_the_recorded_path() {
        let c = Container {
            id: "a".into(),
            path: "/t/a".into(),
            bytes: 0,
        };
        assert_eq!(classify(&c, None), Class::Orphaned);
        assert_eq!(
            classify(&c, Some((true, Some("/t/a/f.mkv")))),
            Class::Tracked
        );
        assert_eq!(
            classify(&c, Some((true, Some("/t/b/f.mkv")))),
            Class::Orphaned
        );
        assert_eq!(classify(&c, Some((true, None))), Class::Tracked);
        assert_eq!(
            classify(&c, Some((false, Some("/t/a/f.mkv")))),
            Class::Retained
        );
        assert_eq!(classify(&c, Some((false, None))), Class::Orphaned);
    }
}
