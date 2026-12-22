//! Port of `Mydia.Library.Scanner`: the recursive walk of a local library
//! directory and `detect_changes/3`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Utc};

use crate::entities::media_files;

/// Every extension the scanner treats as a video file, lowercase with the
/// dot (`@video_extensions`; the same for every library type).
pub const VIDEO_EXTENSIONS: &[&str] = &[
    ".mkv", ".mp4", ".avi", ".mov", ".wmv", ".flv", ".webm", ".m4v", ".mpg", ".mpeg", ".m2ts",
    ".ts",
];

/// The trash directory name (`TrashStore.dir_name/0`), never walked.
pub const TRASH_DIR: &str = ".mydia-trash";

/// One video file found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundFile {
    /// Absolute path (the library root joined with the entry names).
    pub path: String,
    pub size: i64,
    /// The file's mtime in whole seconds.
    pub modified_at: DateTime<Utc>,
}

/// Why a library directory could not be walked (`validate_directory/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkError {
    NotFound,
    NotDirectory,
    PermissionDenied,
    Other(String),
}

/// Whether `path`'s extension (lowercased, with the dot) is a video one.
pub fn video_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.contains(&format!(".{}", e.to_lowercase()).as_str()))
}

/// `Scanner.scan/2` on a local directory, recursive: video files by
/// extension, symlinks followed (to directories and regular files), the
/// trash directory skipped, unreadable entries skipped (Elixir collects them
/// in `errors`, which the job never reads). Blocking: run it on a blocking
/// thread.
pub fn scan(root: &Path) -> Result<Vec<FoundFile>, WalkError> {
    validate(root)?;
    let mut files = Vec::new();
    walk(root, true, &mut files);
    Ok(files)
}

/// `Scanner.scan(path, recursive: false)`: [`scan`] of one directory only.
pub fn scan_flat(root: &Path) -> Result<Vec<FoundFile>, WalkError> {
    validate(root)?;
    let mut files = Vec::new();
    walk(root, false, &mut files);
    Ok(files)
}

/// `Scanner.scan_location/2` on an `s3://` prefix: one prefix listing,
/// skipping the trash, each `FoundFile.path` its `s3://` storage path.
pub async fn scan_s3(
    location: &crate::storage::Location,
    root: &str,
) -> Result<Vec<FoundFile>, crate::storage::StorageError> {
    let entries = location.list().await?;
    Ok(entries
        .into_iter()
        .filter(|e| video_file(Path::new(&e.relative_path)))
        .map(|entry| FoundFile {
            path: crate::maintenance::dirs::join_storage(root, &entry.relative_path),
            size: i64::try_from(entry.size).unwrap_or(i64::MAX),
            modified_at: entry.mtime,
        })
        .collect())
}

fn validate(root: &Path) -> Result<(), WalkError> {
    let meta = match std::fs::metadata(root) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(WalkError::NotFound),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(WalkError::PermissionDenied);
        }
        Err(e) => return Err(WalkError::Other(e.to_string())),
    };
    if !meta.is_dir() {
        return Err(WalkError::NotDirectory);
    }
    match std::fs::read_dir(root) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            Err(WalkError::PermissionDenied)
        }
        Err(e) => Err(WalkError::Other(e.to_string())),
    }
}

fn walk(dir: &Path, recursive: bool, files: &mut Vec<FoundFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        tracing::warn!(path = %dir.display(), "Failed to read directory");
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(lmeta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let meta = if lmeta.file_type().is_symlink() {
            match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            lmeta
        };
        if meta.is_dir() {
            if recursive && path.file_name().and_then(|n| n.to_str()) != Some(TRASH_DIR) {
                walk(&path, true, files);
            }
        } else if meta.is_file() && video_file(&path) {
            let mtime = meta
                .modified()
                .ok()
                .map(DateTime::<Utc>::from)
                .and_then(|t| DateTime::from_timestamp(t.timestamp(), 0))
                .unwrap_or_default();
            files.push(FoundFile {
                path: mydia_core::paths::to_stored(&path),
                size: i64::try_from(meta.len()).unwrap_or(i64::MAX),
                modified_at: mtime,
            });
        }
    }
}

/// `Path.join(root, relative)`, as Elixir builds absolute paths from rows
/// (a leading `/` on `relative` is ignored).
pub fn absolute(root: &str, relative: &str) -> String {
    if root.starts_with("s3://") {
        return crate::maintenance::dirs::join_storage(root, relative);
    }
    mydia_core::paths::absolute(root, relative)
}

/// `Path.relative_to(path, root)`: `path` with the root prefix removed, or
/// `path` itself when it is not under `root`.
pub fn relative(path: &str, root: &str) -> String {
    if path.starts_with("s3://") || root.starts_with("s3://") {
        return crate::maintenance::dirs::relative_to(path, root);
    }
    mydia_core::paths::relative(path, root)
}

/// `Scanner.detect_changes/3` against a library's active rows.
#[derive(Debug, Default)]
pub struct Changes {
    pub new_files: Vec<FoundFile>,
    pub modified_files: Vec<FoundFile>,
    pub deleted_files: Vec<media_files::Model>,
}

/// New = on disk and no active row; deleted = active row and not on disk;
/// modified = both, and the size differs or the mtime is after the row's
/// `verified_at` (else `updated_at`).
pub fn detect_changes(found: &[FoundFile], active: &[media_files::Model], root: &str) -> Changes {
    let scanned: HashSet<&str> = found.iter().map(|f| f.path.as_str()).collect();
    let existing: HashMap<String, &media_files::Model> = active
        .iter()
        .map(|f| {
            (
                absolute(root, f.relative_path.as_deref().unwrap_or_default()),
                f,
            )
        })
        .collect();
    let mut changes = Changes::default();
    for file in found {
        match existing.get(&file.path) {
            None => changes.new_files.push(file.clone()),
            Some(row) => {
                let reference = row.verified_at.unwrap_or(row.updated_at).get();
                if row.size != Some(file.size) || file.modified_at > reference {
                    changes.modified_files.push(file.clone());
                }
            }
        }
    }
    for row in active {
        let path = absolute(root, row.relative_path.as_deref().unwrap_or_default());
        if !scanned.contains(path.as_str()) {
            changes.deleted_files.push(row.clone());
        }
    }
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_extensions_are_case_insensitive() {
        assert!(video_file(Path::new("/a/Movie.MKV")));
        assert!(video_file(Path::new("/a/b.m2ts")));
        assert!(!video_file(Path::new("/a/b.srt")));
        assert!(!video_file(Path::new("/a/.mkv")));
    }

    #[test]
    fn paths_join_and_relativize_like_elixir() {
        assert_eq!(absolute("/media/tv", "/Show/a.mkv"), "/media/tv/Show/a.mkv");
        assert_eq!(relative("/media/tv/Show/a.mkv", "/media/tv/"), "Show/a.mkv");
        assert_eq!(relative("/other/a.mkv", "/media/tv"), "/other/a.mkv");
    }
}
