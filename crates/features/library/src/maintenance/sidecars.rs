//! Sidecar ownership, moving, and orphan cleanup
//! (`Mydia.Library.LibraryMove.Sidecars`, `Mydia.Library.SidecarCleanup`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use super::dirs;
use super::organizer::{FallbackMode, PlaceOpts, place_file};
use crate::Library;
use crate::entities::media_files;
use crate::hooks::LibraryPathData;
use crate::ranking;
use crate::scan::walk::video_file;
use crate::storage::{TRASH_DIR_NAME, is_s3_path};
use crate::trash::store::default_root;

/// `Subtitles.Sidecars.extensions/0` plus `.nfo` and `.edl`
/// (`LibraryMove.Sidecars`' `@extensions`).
const SIDECAR_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "nfo", "edl"];
const THUMB_EXTENSIONS: &[&str] = &["jpg", "png"];
const EXACT_DENY: &[&str] = &["tvshow.nfo", "movie.nfo", "season.nfo"];
const DENY_PREFIXES: &[&str] = &[
    "poster.",
    "fanart.",
    "folder.",
    "banner.",
    "clearlogo.",
    "landscape.",
];

#[allow(clippy::expect_used, reason = "static regex pattern")]
static SEASON_ART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^season\d+-").expect("season art regex"));

fn ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn stem_str(name: &str) -> &str {
    Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name)
}

/// Whether `entry` is a sidecar form of the video named `video_name`
/// (`Sidecars.sidecar_name?/2`).
pub fn sidecar_name(entry: &str, video_name: &str) -> bool {
    if entry == video_name {
        return false;
    }
    let root = stem_str(video_name);
    let ext = ext_lower(entry);
    (entry.starts_with(&format!("{root}.")) && SIDECAR_EXTENSIONS.contains(&ext.as_str()))
        || (THUMB_EXTENSIONS.contains(&ext.as_str())
            && stem_str(entry).eq_ignore_ascii_case(&format!("{root}-thumb")))
}

/// Whether `entry` has a sidecar shape regardless of owner (`Sidecars.sidecar_form?/1`).
pub fn sidecar_form(entry: &str) -> bool {
    let ext = ext_lower(entry);
    SIDECAR_EXTENSIONS.contains(&ext.as_str())
        || (THUMB_EXTENSIONS.contains(&ext.as_str())
            && stem_str(entry).to_ascii_lowercase().ends_with("-thumb"))
}

/// Destination path for `sidecar` when `source_video` moves to `dest_video`
/// (`Sidecars.dest_for/3`).
pub fn dest_for(sidecar: &str, source_video: &str, dest_video: &str) -> String {
    let old_base = Path::new(source_video)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(source_video);
    let new_base = Path::new(dest_video)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(dest_video);
    let old_root = stem_str(old_base);
    let new_root = stem_str(new_base);
    let sidecar_base = Path::new(sidecar)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(sidecar);
    let tail = sidecar_base.strip_prefix(old_root).unwrap_or(sidecar_base);
    let dest_dir = Path::new(dest_video)
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    dirs::join_storage(&dest_dir, &format!("{new_root}{tail}"))
}

/// Sidecar paths belonging to `mf` at `root` (`Sidecars.for/1`), respecting
/// sibling ownership in the same directory (`Subtitles.Sidecars.owned_by/2`).
pub async fn sidecars_for(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
) -> Result<Vec<String>, String> {
    let Some(rel) = mf.relative_path.as_deref() else {
        return Ok(Vec::new());
    };
    let video = dirs::join_storage(root, rel);
    let video_name = Path::new(&video)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&video);
    let dir = Path::new(&video)
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());

    let entries = match lib.storage().ls(&dir).await {
        Ok(list) => list,
        Err(e) if e.kind == crate::storage::StorageErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };

    let candidates: Vec<String> = entries
        .into_iter()
        .filter(|e| sidecar_name(e, video_name))
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let Some(lp_id) = mf.library_path_id else {
        return Ok(candidates
            .into_iter()
            .map(|c| dirs::join_storage(&dir, &c))
            .collect());
    };

    let all_rows = media_files::Entity::find()
        .filter(media_files::Column::LibraryPathId.eq(lp_id))
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;
    let mut siblings: Vec<media_files::Model> = all_rows
        .into_iter()
        .filter(|row| row.id.0 != mf.id.0)
        .filter(|row| {
            row.relative_path.as_deref().is_some_and(|r| {
                let p = dirs::join_storage(root, r);
                Path::new(&p)
                    .parent()
                    .is_some_and(|d| d.to_string_lossy() == dir)
            })
        })
        .collect();
    // `owned_by/2` weighs `media_file` among its siblings even when its row
    // no longer sits there (a move asks which sidecars it left behind).
    siblings.insert(0, mf.clone());

    Ok(candidates
        .into_iter()
        .filter(|entry| owned_by_file(entry, mf.id.0, &siblings, root))
        .map(|entry| dirs::join_storage(&dir, &entry))
        .collect())
}

/// Whether `entry` belongs to the sibling `target_id`
/// (`Subtitles.Sidecars.owned_by/2` through its `owning_media_file/2`): the
/// sibling whose basename without its extension is the longest prefix of
/// `entry`, ties broken by `FileRanking.best/1`. Every sidecar extension —
/// subtitles, `.nfo`, `.edl` and `-thumb` images alike — follows this one
/// rule, so `Movie.mkv` never takes `Movie.Extended.nfo` from the
/// `Movie.Extended.mkv` beside it.
fn owned_by_file(
    entry: &str,
    target_id: Uuid,
    siblings: &[media_files::Model],
    root: &str,
) -> bool {
    let mut best_len = 0usize;
    let mut tied: Vec<media_files::Model> = Vec::new();
    for sib in siblings {
        let Some(rel) = sib.relative_path.as_deref() else {
            continue;
        };
        let path = dirs::join_storage(root, rel);
        let base = Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .map_or("", stem_str);
        if entry.starts_with(base) {
            let len = base.chars().count();
            if len > best_len {
                best_len = len;
                tied.clear();
                tied.push(sib.clone());
            } else if len == best_len {
                tied.push(sib.clone());
            }
        }
    }
    ranking::best(tied).is_some_and(|winner| winner.id.0 == target_id)
}

/// Moves `sidecars` from `source_video` to `dest_video` (`Sidecars.move_all/5`).
/// Returns the paths that could not be moved and stayed at the source.
pub async fn move_all(
    lib: &Library,
    sidecars: &[String],
    source_video: &str,
    dest_video: &str,
    media_file_id: Uuid,
    confine_root: &str,
) -> Vec<String> {
    let storage = lib.storage();
    let mut left_behind = Vec::new();
    for sidecar in sidecars {
        let dest = dest_for(sidecar, source_video, dest_video);
        let dest_exists = if is_s3_path(&dest) {
            match storage.at(&dest).await {
                Ok(src) => src.stat().await.is_ok(),
                Err(_) => false,
            }
        } else {
            tokio::fs::try_exists(&dest).await.unwrap_or(false)
        };
        if dest_exists {
            tracing::warn!(
                sidecar,
                "Library move/rename left sidecar behind: destination exists"
            );
            left_behind.push(sidecar.clone());
            continue;
        }
        // SIMPLIFIED(job:Mydia.Jobs.LibraryMove, job:Mydia.Jobs.LibraryRename):
        // subtitle rows' `file_path` is repointed via
        // `SubtitleTracks::repoint_paths` when implemented; `subtitles` does
        // not override it yet (defaults to no-op).
        if let Some(subs) = &lib.subtitles {
            let _ = subs
                .repoint_paths(Some(media_file_id), sidecar, &dest)
                .await;
        }
        let opts = PlaceOpts {
            use_hardlinks: true,
            fallback: FallbackMode::Move,
            remove_source_after_hardlink: true,
            confine_to: Some(confine_root),
            expected_size: None,
        };
        if let Err(reason) = place_file(&storage, sidecar, &dest, opts).await {
            tracing::warn!(sidecar, %reason, "Sidecar move failed");
            if let Some(subs) = &lib.subtitles {
                let _ = subs
                    .repoint_paths(Some(media_file_id), &dest, sidecar)
                    .await;
            }
            left_behind.push(sidecar.clone());
        }
    }
    left_behind
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarPreview {
    pub folders: Vec<(String, Vec<String>)>,
    pub count: usize,
    pub bytes: u64,
    pub destination: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidecarCleanupResult {
    pub moved: usize,
    pub kept: usize,
    pub container: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("library_unavailable")]
    LibraryUnavailable,
    #[error("s3_unsupported")]
    S3Unsupported,
}

fn trash_root_for(lib: &Library, lp: &LibraryPathData) -> String {
    if let Some(dir) = lib.trash_dir.as_deref()
        && !dir.as_os_str().is_empty()
    {
        return dir.to_string_lossy().into_owned();
    }
    default_root(&lp.path)
}

async fn check_local_available(lp: &LibraryPathData) -> Result<(), SidecarError> {
    if lp.path.is_empty() {
        return Err(SidecarError::LibraryUnavailable);
    }
    if is_s3_path(&lp.path) {
        return Err(SidecarError::S3Unsupported);
    }
    match tokio::fs::read_dir(&lp.path).await {
        Ok(_) => Ok(()),
        Err(_) => Err(SidecarError::LibraryUnavailable),
    }
}

/// Lists orphaned sidecars in `lp` (`SidecarCleanup.preview/1`).
pub async fn preview_orphans(
    lib: &Library,
    lp: &LibraryPathData,
) -> Result<SidecarPreview, SidecarError> {
    check_local_available(lp).await?;
    let root = dirs::normalize(&lp.path);
    let trash = dirs::normalize(&trash_root_for(lib, lp));
    let walked = walk_dirs(&root, &trash).await;

    let mut folders = Vec::new();
    let mut total_count = 0usize;
    let mut total_bytes = 0u64;
    for (dir, entries) in walked {
        let orphans = orphans_in(lib, &dir, &entries, &entries, &root, &trash).await;
        if !orphans.is_empty() {
            for p in &orphans {
                if let Ok(meta) = tokio::fs::metadata(p).await {
                    total_bytes += meta.len();
                }
            }
            total_count += orphans.len();
            folders.push((dir, orphans));
        }
    }
    folders.sort_by(|a, b| a.0.cmp(&b.0));

    Ok(SidecarPreview {
        folders,
        count: total_count,
        bytes: total_bytes,
        destination: trash_root_for(lib, lp),
    })
}

/// Moves the given orphaned sidecar paths in `lp` to a trash container
/// (`SidecarCleanup.run/2`).
pub async fn cleanup_orphans(
    lib: &Library,
    lp: &LibraryPathData,
    paths: &[String],
    now: DateTime<Utc>,
) -> Result<SidecarCleanupResult, SidecarError> {
    check_local_available(lp).await?;
    let root = dirs::normalize(&lp.path);
    let trash = dirs::normalize(&trash_root_for(lib, lp));
    let container_name = format!("sidecar-cleanup-{}-{}", lp.id, now.format("%Y%m%dT%H%M%SZ"));
    let container = dirs::join_storage(&trash_root_for(lib, lp), &container_name);

    let mut unique: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in paths {
        let norm = dirs::normalize(raw);
        if seen.insert(norm.clone()) {
            unique.push(norm);
        }
    }

    let mut by_dir: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in unique {
        let dir = Path::new(&p)
            .parent()
            .map_or_else(String::new, |d| d.to_string_lossy().into_owned());
        by_dir.entry(dir).or_default().push(p);
    }

    let mut moved = 0usize;
    let mut kept = 0usize;
    for (dir, dir_paths) in by_dir {
        let batch_orphans: HashSet<String> = dir_orphans(lib, &dir, &dir_paths, &root, &trash)
            .await
            .into_iter()
            .collect();
        for path in dir_paths {
            let still = batch_orphans.contains(&path)
                && dir_orphans(lib, &dir, std::slice::from_ref(&path), &root, &trash)
                    .await
                    .contains(&path);
            if still && move_to_container(&path, &root, &container).await.is_ok() {
                moved += 1;
            } else {
                kept += 1;
            }
        }
    }

    Ok(SidecarCleanupResult {
        moved,
        kept,
        container: (moved > 0).then_some(container),
    })
}

/// Checks if a single path is an orphaned sidecar (`SidecarCleanup.orphan?/2`).
pub async fn is_orphan(lib: &Library, path: &str, lp: &LibraryPathData) -> bool {
    if lp.path.is_empty() || is_s3_path(&lp.path) {
        return false;
    }
    let root = dirs::normalize(&lp.path);
    let trash = dirs::normalize(&trash_root_for(lib, lp));
    let norm = dirs::normalize(path);
    let dir = Path::new(&norm)
        .parent()
        .map_or_else(String::new, |d| d.to_string_lossy().into_owned());
    dir_orphans(lib, &dir, std::slice::from_ref(&norm), &root, &trash)
        .await
        .contains(&norm)
}

async fn walk_dirs(root: &str, trash: &str) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        let mut entries = Vec::new();
        while let Ok(Some(entry)) = rd.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            entries.push(name.clone());
            if name == TRASH_DIR_NAME {
                continue;
            }
            let path = dirs::join_storage(&dir, &name);
            if path == trash {
                continue;
            }
            if let Ok(meta) = tokio::fs::symlink_metadata(&path).await
                && meta.file_type().is_dir()
            {
                stack.push(path);
            }
        }
        out.push((dir, entries));
    }
    out
}

async fn plain_chain(dir: &str, root: &str) -> bool {
    let mut cur = dir.to_owned();
    loop {
        if cur == root {
            return true;
        }
        if !dirs::inside(&cur, root) {
            return false;
        }
        let Ok(meta) = tokio::fs::symlink_metadata(&cur).await else {
            return false;
        };
        if !meta.file_type().is_dir() {
            return false;
        }
        let Some(parent) = Path::new(&cur).parent() else {
            return false;
        };
        cur = parent.to_string_lossy().into_owned();
    }
}

async fn dir_orphans(
    lib: &Library,
    dir: &str,
    paths: &[String],
    root: &str,
    trash: &str,
) -> Vec<String> {
    if !plain_chain(dir, root).await {
        return Vec::new();
    }
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    while let Ok(Some(entry)) = rd.next_entry().await {
        entries.push(entry.file_name().to_string_lossy().into_owned());
    }
    let candidates: Vec<String> = paths
        .iter()
        .filter_map(|p| {
            Path::new(p)
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
        })
        .collect();
    orphans_in(lib, dir, &entries, &candidates, root, trash).await
}

async fn orphans_in(
    lib: &Library,
    dir: &str,
    entries: &[String],
    candidates: &[String],
    root: &str,
    trash: &str,
) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Dir,
        Regular,
        Other,
    }
    let mut types: HashMap<&str, (Kind, Kind)> = HashMap::new();
    for name in entries {
        let path = dirs::join_storage(dir, name);
        let lkind = match tokio::fs::symlink_metadata(&path).await {
            Ok(m) if m.file_type().is_dir() => Kind::Dir,
            Ok(m) if m.file_type().is_file() => Kind::Regular,
            _ => Kind::Other,
        };
        let skind = match tokio::fs::metadata(&path).await {
            Ok(m) if m.is_dir() => Kind::Dir,
            Ok(m) if m.is_file() => Kind::Regular,
            _ => Kind::Other,
        };
        types.insert(name.as_str(), (lkind, skind));
    }

    let has_video = entries.iter().any(|name| {
        video_file(Path::new(name))
            && types
                .get(name.as_str())
                .is_some_and(|(_, s)| *s == Kind::Regular)
    });
    if !has_video {
        return Vec::new();
    }

    let claimants: Vec<String> = entries
        .iter()
        .filter(|name| {
            types
                .get(name.as_str())
                .is_some_and(|(_, s)| *s != Kind::Dir)
                && !sidecar_form(name)
        })
        .map(|name| stem_str(name).to_ascii_lowercase())
        .collect();

    let mut candidate_paths = Vec::new();
    for name in candidates {
        if !types
            .get(name.as_str())
            .is_some_and(|(l, _)| *l == Kind::Regular)
        {
            continue;
        }
        if is_denied(name) || !sidecar_form(name) {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let claimed = claimants.iter().any(|c_root| {
            lower.starts_with(&format!("{c_root}."))
                || stem_str(&lower) == format!("{c_root}-thumb")
        });
        if claimed {
            continue;
        }
        let full = dirs::join_storage(dir, name);
        if inside_library_outside_trash(&full, root, trash) {
            candidate_paths.push(full);
        }
    }

    if candidate_paths.is_empty() {
        return Vec::new();
    }

    // SIMPLIFIED(job:Mydia.Jobs.SidecarCleanup): tracked subtitles check uses
    // `SubtitleTracks::tracked_paths` hook; `subtitles` does not implement it
    // yet (defaults to empty set).
    let tracked = match &lib.subtitles {
        Some(subs) => subs
            .tracked_paths(&candidate_paths)
            .await
            .unwrap_or_default(),
        None => HashSet::new(),
    };

    candidate_paths
        .into_iter()
        .filter(|p| !tracked.contains(p))
        .collect()
}

fn is_denied(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    EXACT_DENY.contains(&lower.as_str())
        || DENY_PREFIXES.iter().any(|p| lower.starts_with(p))
        || SEASON_ART.is_match(&lower)
}

fn inside_library_outside_trash(path: &str, root: &str, trash: &str) -> bool {
    if !dirs::inside(path, root) {
        return false;
    }
    let rel = dirs::relative_to(path, root);
    if Path::new(&rel)
        .components()
        .any(|c| c.as_os_str() == TRASH_DIR_NAME)
    {
        return false;
    }
    !dirs::inside(path, trash)
}

async fn move_to_container(path: &str, root: &str, container: &str) -> Result<(), String> {
    let rel = dirs::relative_to(path, root);
    let dest = dirs::join_storage(container, &rel);
    if tokio::fs::try_exists(&dest).await.unwrap_or(false) {
        return Err("exists".to_owned());
    }
    if let Some(parent) = Path::new(&dest).parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    if tokio::fs::rename(path, &dest).await.is_ok() {
        return Ok(());
    }
    tokio::fs::copy(path, &dest)
        .await
        .map_err(|e| e.to_string())?;
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            let _ = tokio::fs::remove_file(&dest).await;
            Err(e.to_string())
        }
    }
}
