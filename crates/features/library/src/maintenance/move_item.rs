//! Moving a media item and all of its files into another library
//! (`Mydia.Library.LibraryMove`, `FileMove`, `FileStep`, `Sources`, `Leftovers`,
//! `ItemFolders`, `ItemFolders.Home`, `MediaImport.Paths`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, Condition, EntityTrait as _, IntoActiveModel as _,
    PaginatorTrait as _, QueryFilter as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::dirs;
use super::namer::{self, QualityInfo};
use super::organizer::{self, FallbackMode, PlaceOpts, PlacedKind};
use super::sidecars;
use crate::Library;
use crate::duplicates::anchor::{Segment, classify_segment};
use crate::duplicates::text::title_similarity;
use crate::entities::{episodes, import_candidates, media_files, media_items};
use crate::hooks::LibraryPathData;
use crate::scan::anchor::anchor_for;
use crate::scan::walk::video_file;
use crate::storage::{Storage, StorageErrorKind, TRASH_DIR_NAME, is_s3_path};

const MIN_TITLE_SIMILARITY: f64 = 0.9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMove {
    pub file: media_files::Model,
    pub episode: Option<episodes::Model>,
    pub source_root: Option<String>,
    pub source_path: String,
    pub dest_path: String,
    pub dest_rel: String,
    pub is_hardlink: bool,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovePreview {
    pub files: usize,
    pub skipped: usize,
    pub bytes: u64,
    pub hardlink: usize,
    pub copy: usize,
    pub examples: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRecord {
    pub id: String,
    pub path: String,
    pub rel: Option<String>,
    pub lp: Option<String>,
    pub extra: bool,
}

#[derive(Debug, Clone)]
pub struct Folder {
    pub library_path_id: Uuid,
    pub library_root: String,
    pub relative: String,
    pub absolute: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    Moved,
    SkippedConflict,
    SkippedMissing,
    PermanentError,
    TransientError,
}

/// Lists untrashed files owned by `media_item_id` (`LibraryMove.item_files/1`).
pub async fn item_files(
    lib: &Library,
    media_item_id: Uuid,
) -> Result<(Vec<media_files::Model>, HashMap<Uuid, episodes::Model>), String> {
    let eps = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(DbUuid(media_item_id)))
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;
    let ep_ids: Vec<DbUuid> = eps.iter().map(|e| e.id).collect();
    let ep_map: HashMap<Uuid, episodes::Model> = eps.into_iter().map(|e| (e.id.0, e)).collect();

    let cond = if ep_ids.is_empty() {
        Condition::all().add(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
    } else {
        Condition::any()
            .add(media_files::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .add(media_files::Column::EpisodeId.is_in(ep_ids))
    };

    let files = media_files::Entity::find()
        .filter(cond)
        .filter(media_files::Column::TrashedAt.is_null())
        .all(lib.db.conn())
        .await
        .map_err(|e| e.to_string())?;

    Ok((files, ep_map))
}

/// Encodes planned moves' source locations for `LibraryMove` job args
/// (`LibraryMove.Sources.encode/1`).
pub fn encode_sources(moves: &[PlannedMove]) -> Vec<SourceRecord> {
    moves
        .iter()
        .map(|m| SourceRecord {
            id: m.file.id.0.to_string(),
            path: m.source_path.clone(),
            rel: m.file.relative_path.clone(),
            lp: m.file.library_path_id.map(|u| u.0.to_string()),
            extra: m.file.extra_kind.is_some(),
        })
        .collect()
}

/// Plans moves for `item`'s files into `target` (`LibraryMove.plan/2`).
pub async fn plan(
    lib: &Library,
    item: &media_items::Model,
    target: &LibraryPathData,
) -> Result<Vec<PlannedMove>, String> {
    let target_uuid = Uuid::parse_str(&target.id).map_err(|_| "invalid target library id")?;
    let (files, ep_map) = item_files(lib, item.id.0).await?;
    let lp_ids: Vec<Uuid> = files
        .iter()
        .filter_map(|f| f.library_path_id.map(|id| id.0))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let roots = lib
        .library_roots(&lp_ids)
        .await
        .map_err(|e| e.to_string())?;
    let target_cats = match &lib.paths {
        Some(paths) => paths.category_paths(&target.id).await?,
        None => BTreeMap::new(),
    };
    let all_roots = lib.all_library_roots().await.map_err(|e| e.to_string())?;
    let folders = folders_for(&files, &roots, &all_roots);

    let target_files = item_files_in_library(lib, item.id.0, target_uuid).await?;
    let mut planned = Vec::new();
    for file in files {
        if file.library_path_id.map(|id| id.0) == Some(target_uuid) {
            continue;
        }
        let Some(lp_id) = file.library_path_id.map(|id| id.0) else {
            continue;
        };
        let Some(source_root) = roots.get(&lp_id) else {
            continue;
        };
        let Some(rel) = file.relative_path.as_deref() else {
            continue;
        };
        let source_path = dirs::join_storage(source_root, rel);
        let episode = file.episode_id.and_then(|eid| ep_map.get(&eid.0)).cloned();
        let dest_rel = compute_dest_rel(
            &file,
            &source_path,
            item,
            episode.as_ref(),
            target,
            &target_cats,
            &target_files,
            &folders,
        );
        let dest_path = dirs::join_storage(&target.path, &dest_rel);
        let is_hardlink = same_device_for_move(&source_path, &target.path).await;
        planned.push(PlannedMove {
            file,
            episode,
            source_root: Some(source_root.clone()),
            source_path,
            dest_path,
            dest_rel,
            is_hardlink,
            conflict: false,
        });
    }

    let mut taken: HashSet<String> = HashSet::new();
    for m in &mut planned {
        let already_taken = taken.contains(&m.dest_rel);
        let claimed = claimed(lib, target_uuid, &m.dest_rel, Some(m.file.id.0)).await?;
        m.conflict = already_taken || claimed;
        taken.insert(m.dest_rel.clone());
    }

    Ok(planned)
}

/// Preview summary of moving `item` to `target` (`LibraryMove.preview/2`).
pub async fn preview(
    lib: &Library,
    item: &media_items::Model,
    target: &LibraryPathData,
) -> Result<MovePreview, String> {
    let planned = plan(lib, item, target).await?;
    let mut skipped = 0usize;
    let mut moves = Vec::new();
    for m in planned {
        if m.conflict {
            skipped += 1;
        } else {
            moves.push(m);
        }
    }
    let bytes: u64 = moves
        .iter()
        .map(|m| u64::try_from(m.file.size.unwrap_or(0)).unwrap_or(0))
        .sum();
    let hardlink = moves.iter().filter(|m| m.is_hardlink).count();
    let copy = moves.len() - hardlink;
    let examples = moves
        .iter()
        .take(5)
        .filter_map(|m| {
            m.file
                .relative_path
                .as_ref()
                .map(|r| (r.clone(), m.dest_rel.clone()))
        })
        .collect();
    Ok(MovePreview {
        files: moves.len(),
        skipped,
        bytes,
        hardlink,
        copy,
        examples,
    })
}

async fn item_files_in_library(
    lib: &Library,
    item_id: Uuid,
    lp_id: Uuid,
) -> Result<Vec<media_files::Model>, String> {
    let (all, _) = item_files(lib, item_id).await?;
    Ok(all
        .into_iter()
        .filter(|f| f.library_path_id.map(|id| id.0) == Some(lp_id) && f.extra_kind.is_none())
        .collect())
}

#[expect(
    clippy::too_many_arguments,
    reason = "destination path calculation from item, target and folder cache"
)]
fn compute_dest_rel(
    file: &media_files::Model,
    source_path: &str,
    item: &media_items::Model,
    episode: Option<&episodes::Model>,
    target: &LibraryPathData,
    target_cats: &BTreeMap<String, String>,
    target_files: &[media_files::Model],
    source_folders: &[Folder],
) -> String {
    if file.extra_kind.is_some() {
        let base = item_destination_dir(item, None, target, target_cats, target_files);
        let tail = extra_tail(file, source_path, source_folders);
        return dirs::relative_to(&dirs::join_storage(&base, &tail), &target.path);
    }
    let dir = item_destination_dir(item, episode, target, target_cats, target_files);
    let basename = Path::new(source_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let name = if target.auto_rename {
        let q = QualityInfo::from_release_title(basename);
        match (item.r#type.as_str(), episode) {
            ("tv_show", Some(ep)) => namer::generate_episode_filename(
                &item.title,
                item.year,
                ep.season_number,
                ep.episode_number,
                ep.title.as_deref(),
                &q,
                basename,
            ),
            ("movie", _) => namer::generate_movie_filename(&item.title, item.year, &q, basename),
            _ => basename.to_owned(),
        }
    } else {
        basename.to_owned()
    };
    dirs::relative_to(&dirs::join_storage(&dir, &name), &target.path)
}

fn item_destination_dir(
    item: &media_items::Model,
    episode: Option<&episodes::Model>,
    target: &LibraryPathData,
    target_cats: &BTreeMap<String, String>,
    target_files: &[media_files::Model],
) -> String {
    let existing = find_home_folder(item, target, target_files);
    if item.r#type == "movie" {
        return existing.unwrap_or_else(|| {
            if target.auto_organize {
                organizer::destination_path(item, target, target_cats)
            } else {
                let title = organizer::sanitize_folder_name(&item.title);
                let name = match item.year {
                    Some(y) => format!("{title} ({y})"),
                    None => title,
                };
                dirs::join_storage(&target.path, &name)
            }
        });
    }
    let base = existing.unwrap_or_else(|| {
        if target.auto_organize {
            organizer::destination_path(item, target, target_cats)
        } else {
            let title = organizer::sanitize_folder_name(&item.title);
            dirs::join_storage(&target.path, &title)
        }
    });
    match episode {
        None => base,
        Some(ep) => {
            let season_name =
                find_season_folder(target_files, &target.path, &base, ep.season_number)
                    .unwrap_or_else(|| format!("Season {:02}", ep.season_number));
            dirs::join_storage(&base, &season_name)
        }
    }
}

fn find_home_folder(
    item: &media_items::Model,
    target: &LibraryPathData,
    target_files: &[media_files::Model],
) -> Option<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in target_files {
        let rel = f.relative_path.as_deref()?;
        let abs = dirs::join_storage(&target.path, rel);
        let anchor = anchor_for(&abs, &target.path);
        if anchor.anchor_path.is_empty() || anchor.anchor_path == "." {
            continue;
        }
        let cmp_name = Path::new(&anchor.anchor_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&anchor.anchor_path);
        if title_similarity(&anchor.cluster_key, &item.title) >= MIN_TITLE_SIMILARITY
            || title_similarity(cmp_name, &item.title) >= MIN_TITLE_SIMILARITY
        {
            *counts.entry(anchor.anchor_path).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|(a_rel, a_cnt), (b_rel, b_cnt)| a_cnt.cmp(b_cnt).then_with(|| b_rel.cmp(a_rel)))
        .map(|(rel, _)| dirs::join_storage(&target.path, &rel))
}

fn find_season_folder(
    target_files: &[media_files::Model],
    target_root: &str,
    show_dir: &str,
    season: i32,
) -> Option<String> {
    let prefix = format!("{}/", show_dir.trim_end_matches('/'));
    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in target_files {
        let Some(rel) = f.relative_path.as_deref() else {
            continue;
        };
        let path = dirs::join_storage(target_root, rel);
        let Some(rest) = path.strip_prefix(&prefix) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() >= 2 && classify_segment(parts[0]) == Segment::Season(season) {
            *counts.entry(parts[0].to_owned()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|(a, ac), (b, bc)| ac.cmp(bc).then_with(|| b.cmp(a)))
        .map(|(name, _)| name)
}

fn extra_tail(file: &media_files::Model, source_path: &str, folders: &[Folder]) -> String {
    if let Some(folder) = folders
        .iter()
        .find(|f| dirs::inside(source_path, &f.absolute))
    {
        return dirs::relative_to(source_path, &folder.absolute);
    }
    if let Some(rel) = file.relative_path.as_deref() {
        let anchor = anchor_for(
            source_path,
            source_path.trim_end_matches(rel).trim_end_matches('/'),
        );
        if !anchor.anchor_path.is_empty() && anchor.anchor_path != "." {
            return dirs::relative_to(rel, &anchor.anchor_path);
        }
    }
    Path::new(source_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extra")
        .to_owned()
}

async fn same_device_for_move(source: &str, target_root: &str) -> bool {
    if is_s3_path(source) || is_s3_path(target_root) {
        return false;
    }
    let mut cur = Path::new(target_root);
    while !tokio::fs::try_exists(cur).await.unwrap_or(false) {
        let Some(p) = cur.parent() else {
            break;
        };
        cur = p;
    }
    let (source, cur) = (Path::new(source).to_owned(), cur.to_owned());
    tokio::task::spawn_blocking(move || crate::fs_identity::same_volume(&source, &cur))
        .await
        .unwrap_or(false)
}

/// Computes deduplicated non-nested folders owning `files` (`ItemFolders.folders_for/1`).
pub fn folders_for<S: ::std::hash::BuildHasher>(
    files: &[media_files::Model],
    roots: &HashMap<Uuid, String, S>,
    all_library_roots: &[String],
) -> Vec<Folder> {
    let mut all: Vec<Folder> = Vec::new();
    for f in files {
        if f.trashed_at.is_some() || f.extra_kind.is_some() {
            continue;
        }
        let (Some(lp_id), Some(rel)) = (f.library_path_id.map(|u| u.0), f.relative_path.as_deref())
        else {
            continue;
        };
        let Some(root) = roots.get(&lp_id) else {
            continue;
        };
        let abs = dirs::join_storage(root, rel);
        let anchor = anchor_for(&abs, root);
        if anchor.anchor_path.is_empty() || anchor.anchor_path == "." {
            continue;
        }
        let folder_abs = dirs::join_storage(root, &anchor.anchor_path);
        if all.iter().all(|folder| folder.absolute != folder_abs) {
            all.push(Folder {
                library_path_id: lp_id,
                library_root: root.clone(),
                relative: anchor.anchor_path,
                absolute: folder_abs,
            });
        }
    }
    let mut kept = Vec::new();
    for f in &all {
        let nested = all.iter().any(|other| {
            other.absolute != f.absolute && dirs::inside(&f.absolute, &other.absolute)
        });
        let holds_root = all_library_roots.iter().any(|r| {
            let nr = dirs::normalize(r);
            nr == dirs::normalize(&f.absolute) || dirs::inside(&nr, &f.absolute)
        });
        if !nested && !holds_root {
            kept.push(f.clone());
        }
    }
    kept
}

async fn claimed(
    lib: &Library,
    library_path_id: Uuid,
    relative_path: &str,
    except_id: Option<Uuid>,
) -> Result<bool, String> {
    let mut q = media_files::Entity::find()
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
        .filter(media_files::Column::RelativePath.eq(relative_path));
    if let Some(id) = except_id {
        q = q.filter(media_files::Column::Id.ne(DbUuid(id)));
    }
    let count = q.count(lib.db.conn()).await.map_err(|e| e.to_string())?;
    Ok(count > 0)
}

/// Something in a folder that is not the item's, and so keeps the folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Blocker {
    /// Its path within the library.
    pub relative: String,
    /// A directory that could not be listed, so what it holds is unknown.
    pub unreadable: bool,
}

const BLOCKER_LIMIT: usize = 5;

/// `ItemFolders.blockers/2`: at most [`BLOCKER_LIMIT`] things in `folder` that
/// are not the item's, database rows first: files of anything else, import
/// candidates, videos on disk without a row, and directories that could not be
/// listed. `ignore` are the item's own files. A failed read counts as an
/// unreadable folder, so it never lets one go.
pub(crate) async fn blockers(
    lib: &Library,
    folder: &Folder,
    ignore: &[media_files::Model],
) -> Vec<Blocker> {
    let unreadable = |relative: &str| Blocker {
        relative: relative.to_owned(),
        unreadable: true,
    };
    let rows = match row_blockers(lib, folder, ignore).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(path = %folder.absolute, %error, "Could not check an item folder");
            return vec![unreadable(&folder.relative)];
        }
    };
    let in_library = |relative: &str| dirs::join_storage(&folder.library_root, relative);
    let skip: HashSet<String> = ignore
        .iter()
        .filter(|f| f.library_path_id.map(|id| id.0) == Some(folder.library_path_id))
        .filter_map(|f| f.relative_path.as_deref().map(in_library))
        .chain(rows.iter().map(|relative| in_library(relative)))
        .collect();
    let mut found: Vec<Blocker> = rows
        .into_iter()
        .map(|relative| Blocker {
            relative,
            unreadable: false,
        })
        .collect();
    if found.len() >= BLOCKER_LIMIT {
        return found;
    }
    let relative_to_library = |path: &str| dirs::relative_to(path, &folder.library_root);
    if !is_s3_path(&folder.library_root) {
        let limit = BLOCKER_LIMIT - found.len();
        found.extend(
            disk_blockers(&folder.absolute, &skip, limit)
                .await
                .into_iter()
                .map(|(path, unreadable)| Blocker {
                    relative: relative_to_library(&path),
                    unreadable,
                }),
        );
        return found;
    }
    let listed = match lib.storage().location(&folder.library_root).await {
        Ok(location) => location.child(&folder.relative).list().await,
        Err(error) => Err(error),
    };
    let Ok(entries) = listed else {
        found.push(unreadable(&folder.relative));
        return found;
    };
    let mut videos: Vec<String> = entries
        .iter()
        .map(|entry| dirs::join_storage(&folder.absolute, &entry.relative_path))
        .filter(|path| foreign_video(path, &folder.absolute) && !skip.contains(path))
        .collect();
    videos.sort();
    videos.truncate(BLOCKER_LIMIT - found.len());
    found.extend(videos.iter().map(|path| Blocker {
        relative: relative_to_library(path),
        unreadable: false,
    }));
    found
}

/// The files and import candidates recorded under `folder`, other than
/// `ignore`: their paths within the library, at most [`BLOCKER_LIMIT`].
async fn row_blockers(
    lib: &Library,
    folder: &Folder,
    ignore: &[media_files::Model],
) -> Result<Vec<String>, sea_orm::DbErr> {
    let prefix = format!("{}/", folder.relative.trim_end_matches('/'));
    let ignored: HashSet<Uuid> = ignore.iter().map(|f| f.id.0).collect();
    let files: Vec<(DbUuid, Option<String>)> = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::Id)
        .column(media_files::Column::RelativePath)
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(folder.library_path_id)))
        .filter(media_files::Column::TrashedAt.is_null())
        .into_tuple()
        .all(lib.db.conn())
        .await?;
    let candidates: Vec<String> = import_candidates::Entity::find()
        .select_only()
        .column(import_candidates::Column::RelativePath)
        .filter(import_candidates::Column::LibraryPathId.eq(DbUuid(folder.library_path_id)))
        .into_tuple()
        .all(lib.db.conn())
        .await?;
    let under = |paths: Vec<String>| {
        let mut paths: Vec<String> = paths
            .into_iter()
            .filter(|path| path.starts_with(&prefix))
            .collect();
        paths.sort();
        paths
    };
    let mut found = under(
        files
            .into_iter()
            .filter(|(id, _)| !ignored.contains(&id.0))
            .filter_map(|(_, path)| path)
            .collect(),
    );
    found.extend(under(candidates));
    found.truncate(BLOCKER_LIMIT);
    Ok(found)
}

async fn has_blockers(lib: &Library, folder: &Folder) -> bool {
    !blockers(lib, folder, &[]).await.is_empty()
}

/// `SampleDetector` exclusion applied to disk blockers: a video that is a
/// sample, trailer or extra is not something that keeps the folder `root`.
/// Only names below `root` mark one: a library kept under a folder called
/// `other` holds films.
fn foreign_video(path: &str, root: &str) -> bool {
    video_file(Path::new(path))
        && !crate::imports::media_import::listing::sample_or_extra(path, root)
}

/// Result of [`finish_folder`] (`ItemFolders.finish/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FolderFinish {
    Removed,
    KeptBlocked,
    /// Kept because removing it failed; the reason is the POSIX name Elixir's
    /// `{:error, reason}` carries (`eacces`, ...), or the storage message.
    KeptError(String),
    Absent,
}

/// `ItemFolders.finish/1`: removes `folder` when nothing media-like beyond
/// the deleted item's files remains. Local folders are removed only when both
/// the library root and the folder exist and the recursive disk walk finds no
/// foreign video; S3 folders are removed with `Storage.delete_prefix` after a
/// storage listing succeeds and finds no blockers. A missing or unreadable
/// folder is `Absent`, never a delete.
pub(crate) async fn finish_folder(lib: &Library, folder: &Folder) -> FolderFinish {
    if is_s3_path(&folder.library_root) {
        return finish_s3_folder(lib, folder).await;
    }
    let root_is_dir = tokio::fs::metadata(&folder.library_root)
        .await
        .is_ok_and(|m| m.is_dir());
    let folder_is_dir = tokio::fs::metadata(&folder.absolute)
        .await
        .is_ok_and(|m| m.is_dir());
    if !root_is_dir || !folder_is_dir {
        return FolderFinish::Absent;
    }
    if has_blockers(lib, folder).await {
        tracing::info!(
            path = %folder.absolute,
            "Kept item folder: it holds other media"
        );
        return FolderFinish::KeptBlocked;
    }
    match tokio::fs::remove_dir_all(&folder.absolute).await {
        Ok(()) => {
            tracing::info!(path = %folder.absolute, "Removed item folder");
            if let Some(parent) = Path::new(&folder.absolute).parent() {
                dirs::prune_empty(&parent.to_string_lossy(), &folder.library_root).await;
            }
            FolderFinish::Removed
        }
        Err(error) => {
            tracing::error!(
                path = %folder.absolute,
                %error,
                "Failed to remove item folder"
            );
            FolderFinish::KeptError(crate::posix::name(&error))
        }
    }
}

async fn finish_s3_folder(lib: &Library, folder: &Folder) -> FolderFinish {
    let storage = lib.storage();
    let location = match storage.location(&folder.library_root).await {
        Ok(location) => location,
        Err(error) => {
            tracing::warn!(
                path = %folder.absolute,
                reason = %error.message,
                "Could not list item folder; leaving it alone"
            );
            return FolderFinish::Absent;
        }
    };
    match location.child(&folder.relative).list().await {
        Ok(entries) if entries.is_empty() => return FolderFinish::Absent,
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(
                path = %folder.absolute,
                reason = %error.message,
                "Could not list item folder; leaving it alone"
            );
            return FolderFinish::Absent;
        }
    }
    if has_blockers(lib, folder).await {
        tracing::info!(
            path = %folder.absolute,
            "Kept item folder: it holds other media"
        );
        return FolderFinish::KeptBlocked;
    }
    match location.delete_prefix(&folder.relative).await {
        Ok(()) => {
            tracing::info!(path = %folder.absolute, "Removed item folder");
            FolderFinish::Removed
        }
        Err(error) => {
            tracing::warn!(
                path = %folder.absolute,
                reason = %error.message,
                "Could not remove item folder"
            );
            FolderFinish::KeptError(error.message)
        }
    }
}

/// The first `limit` videos under `root`, in name order, that are not in `skip`,
/// and the directories that could not be listed (`true`). Never follows a
/// symlink and leaves the trash out; what vanishes meanwhile is not there.
async fn disk_blockers(root: &str, skip: &HashSet<String>, limit: usize) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    let mut stack = vec![(root.to_owned(), true)];
    while let Some((path, is_dir)) = stack.pop() {
        if found.len() >= limit {
            break;
        }
        if !is_dir {
            if foreign_video(&path, root) && !skip.contains(&path) {
                found.push((path, false));
            }
            continue;
        }
        match list_dir(&path).await {
            Ok(entries) => stack.extend(entries.into_iter().rev()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => found.push((path, true)),
        }
    }
    found
}

/// The files and directories (`true`) of `dir`, in name order.
async fn list_dir(dir: &str) -> std::io::Result<Vec<(String, bool)>> {
    let mut reader = tokio::fs::read_dir(mydia_core::paths::to_native(dir)).await?;
    let mut entries = Vec::new();
    while let Some(entry) = reader.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == TRASH_DIR_NAME {
            continue;
        }
        let Ok(meta) = tokio::fs::symlink_metadata(entry.path()).await else {
            continue;
        };
        let kind = meta.file_type();
        if kind.is_dir() || kind.is_file() {
            entries.push((dirs::join_storage(dir, &name), kind.is_dir()));
        }
    }
    entries.sort();
    Ok(entries)
}

/// Sweeps recorded source files whose DB rows have already moved into `target`
/// (`LibraryMove.Sources.sweep/2`).
pub async fn sweep_sources(
    lib: &Library,
    sources: &[SourceRecord],
    target: &LibraryPathData,
) -> (usize, Vec<String>) {
    let Ok(target_uuid) = Uuid::parse_str(&target.id) else {
        return (0, Vec::new());
    };
    let storage = lib.storage();
    let mut failures = 0usize;
    let mut left_behind = Vec::new();
    let mut roots_cache: HashMap<Uuid, String> = HashMap::new();

    for src in sources {
        let Ok(file_id) = Uuid::parse_str(&src.id) else {
            continue;
        };
        let Ok(Some(row)) = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(lib.db.conn())
            .await
        else {
            continue;
        };
        if row.library_path_id.map(|u| u.0) != Some(target_uuid) {
            continue;
        }
        let Some(new_rel) = row.relative_path.as_deref() else {
            continue;
        };
        let new_path = dirs::join_storage(&target.path, new_rel);
        if new_path == src.path {
            continue;
        }
        let (Some(old_lp_str), Some(old_rel)) = (src.lp.as_deref(), src.rel.as_deref()) else {
            continue;
        };
        let Ok(old_lp_uuid) = Uuid::parse_str(old_lp_str) else {
            continue;
        };
        if claimed(lib, old_lp_uuid, old_rel, Some(file_id))
            .await
            .unwrap_or(true)
        {
            continue;
        }
        if !roots_cache.contains_key(&old_lp_uuid)
            && let Ok(map) = lib.library_roots(&[old_lp_uuid]).await
            && let Some(r) = map.get(&old_lp_uuid)
        {
            roots_cache.insert(old_lp_uuid, r.clone());
        }
        let Some(old_root) = roots_cache.get(&old_lp_uuid) else {
            continue;
        };
        if !old_is_ours(&storage, &src.path, &new_path).await {
            failures += 1;
            continue;
        }
        let mut pseudo_old = row.clone();
        pseudo_old.library_path_id = Some(DbUuid(old_lp_uuid));
        pseudo_old.relative_path = Some(old_rel.to_owned());
        let Ok(sidecars) = sidecars::sidecars_for(lib, &pseudo_old, old_root).await else {
            failures += 1;
            continue;
        };
        if cleanup_source(&storage, &src.path, &new_path)
            .await
            .is_err()
        {
            failures += 1;
            continue;
        }
        let left =
            sidecars::move_all(lib, &sidecars, &src.path, &new_path, file_id, &target.path).await;
        left_behind.extend(left);
    }

    (failures, left_behind)
}

async fn old_is_ours(storage: &Storage, old: &str, new: &str) -> bool {
    let Ok(new_src) = storage.at(new).await else {
        return false;
    };
    if new_src.stat().await.is_err() {
        return false;
    }
    let Ok(old_src) = storage.at(old).await else {
        return false;
    };
    match old_src.stat().await {
        Err(e) if e.kind == StorageErrorKind::NotFound => true,
        Err(_) => false,
        Ok(_) => {
            if !is_s3_path(old) && !is_s3_path(new) && organizer::same_file(old, new).await {
                return true;
            }
            identical_copy(storage, old, new).await
        }
    }
}

async fn identical_copy(storage: &Storage, a: &str, b: &str) -> bool {
    let (Ok(sa), Ok(sb)) = (storage.at(a).await, storage.at(b).await) else {
        return false;
    };
    let (Ok(ea), Ok(eb)) = (sa.stat().await, sb.stat().await) else {
        return false;
    };
    if ea.size != eb.size {
        return false;
    }
    let chunk = 1024 * 1024u64;
    let mut offset = 0u64;
    while offset < ea.size {
        let len = (ea.size - offset).min(chunk);
        let (Ok(ba), Ok(bb)) = (
            sa.read_range(offset, len).await,
            sb.read_range(offset, len).await,
        ) else {
            return false;
        };
        if ba != bb {
            return false;
        }
        offset += len;
    }
    true
}

async fn cleanup_source(storage: &Storage, source: &str, dest: &str) -> Result<(), String> {
    if source == dest {
        return Ok(());
    }
    if is_s3_path(source) {
        let s = storage.at(source).await.map_err(|e| e.to_string())?;
        s.delete().await.map_err(|e| e.to_string())
    } else if tokio::fs::try_exists(source).await.unwrap_or(false) {
        tokio::fs::remove_file(source)
            .await
            .map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

/// Runs one file step (`LibraryMove.FileStep.run/3`).
pub async fn run_file_step(
    lib: &Library,
    m: &PlannedMove,
    target: &LibraryPathData,
    is_final: bool,
) -> (StepOutcome, Vec<String>) {
    if m.conflict {
        return (StepOutcome::SkippedConflict, Vec::new());
    }
    let Some(source_root) = m.source_root.as_deref() else {
        return (StepOutcome::PermanentError, Vec::new());
    };
    let Ok(sidecars) = sidecars::sidecars_for(lib, &m.file, source_root).await else {
        return (StepOutcome::TransientError, Vec::new());
    };

    let storage = lib.storage();
    let placed = match place_move_file(&storage, m, target).await {
        Ok(p) => p,
        Err(StepOutcome::SkippedMissing) => return (StepOutcome::SkippedMissing, Vec::new()),
        Err(StepOutcome::SkippedConflict) => return (StepOutcome::SkippedConflict, Vec::new()),
        Err(other) => {
            if is_final {
                discard_partial(&storage, lib, m, target).await;
            }
            return (other, Vec::new());
        }
    };

    if let Err(outcome) = relink_file(lib, &m.file, target, &m.dest_rel, placed).await {
        if is_final || outcome == StepOutcome::PermanentError {
            discard_partial(&storage, lib, m, target).await;
        }
        return (outcome, Vec::new());
    }

    let old_claimed = match (m.file.library_path_id, m.file.relative_path.as_deref()) {
        (Some(lp), Some(rel)) => claimed(lib, lp.0, rel, Some(m.file.id.0))
            .await
            .unwrap_or(true),
        _ => false,
    };
    if old_claimed {
        return (StepOutcome::Moved, sidecars);
    }
    if cleanup_source(&storage, &m.source_path, &m.dest_path)
        .await
        .is_err()
    {
        return (StepOutcome::TransientError, Vec::new());
    }
    let left = sidecars::move_all(
        lib,
        &sidecars,
        &m.source_path,
        &m.dest_path,
        m.file.id.0,
        &target.path,
    )
    .await;
    (StepOutcome::Moved, left)
}

async fn storage_exists(storage: &Storage, path: &str) -> bool {
    if is_s3_path(path) {
        match storage.at(path).await {
            Ok(src) => src.stat().await.is_ok(),
            Err(_) => false,
        }
    } else {
        tokio::fs::try_exists(path).await.unwrap_or(false)
    }
}

async fn place_move_file(
    storage: &Storage,
    m: &PlannedMove,
    target: &LibraryPathData,
) -> Result<PlacedKind, StepOutcome> {
    let src_exists = storage_exists(storage, &m.source_path).await;
    let dst_exists = storage_exists(storage, &m.dest_path).await;
    if !src_exists && !dst_exists {
        return Err(StepOutcome::SkippedMissing);
    }
    if m.dest_path == m.source_path {
        return Ok(PlacedKind::Skip);
    }
    if !is_s3_path(&m.dest_path) && !is_s3_path(&m.source_path) && dst_exists {
        if organizer::same_file(&m.source_path, &m.dest_path).await
            || identical_copy(storage, &m.source_path, &m.dest_path).await
        {
            return Ok(PlacedKind::Exists);
        }
        return Err(StepOutcome::SkippedConflict);
    }
    let opts = PlaceOpts {
        use_hardlinks: true,
        fallback: FallbackMode::Copy,
        remove_source_after_hardlink: false,
        confine_to: Some(&target.path),
        expected_size: m
            .file
            .size
            .and_then(|s| u64::try_from(s).ok())
            .filter(|_| is_s3_path(&m.dest_path) || is_s3_path(&m.source_path)),
    };
    match organizer::place_file(storage, &m.source_path, &m.dest_path, opts).await {
        Ok(PlacedKind::Exists) if is_s3_path(&m.dest_path) || is_s3_path(&m.source_path) => {
            if identical_copy(storage, &m.source_path, &m.dest_path).await {
                Ok(PlacedKind::Exists)
            } else {
                Err(StepOutcome::SkippedConflict)
            }
        }
        Ok(p) => Ok(p),
        Err(e) if e.starts_with("path_escape:") => Err(StepOutcome::PermanentError),
        Err(e) if e.starts_with("destination_exists:") => Err(StepOutcome::SkippedConflict),
        Err(_) => Err(StepOutcome::TransientError),
    }
}

async fn relink_file(
    lib: &Library,
    snapshot: &media_files::Model,
    target: &LibraryPathData,
    new_rel: &str,
    placed: PlacedKind,
) -> Result<(), StepOutcome> {
    let target_uuid = Uuid::parse_str(&target.id).map_err(|_| StepOutcome::PermanentError)?;
    let snap_id = snapshot.id;
    let snap_rel = snapshot.relative_path.clone();
    let snap_lp = snapshot.library_path_id;
    let snapshot_episode_id = snapshot.episode_id;
    let snap_item = snapshot.media_item_id;
    let new_rel = new_rel.to_owned();
    let now = UtcSeconds::new(lib.clock.now());

    lib.db
        .write_txn(move |txn| {
            Box::pin(async move {
                let Some(current) = media_files::Entity::find_by_id(snap_id).one(txn).await? else {
                    return Ok(Err(StepOutcome::PermanentError));
                };
                if current.trashed_at.is_some()
                    || current.relative_path != snap_rel
                    || current.library_path_id != snap_lp
                {
                    return Ok(Err(StepOutcome::PermanentError));
                }
                if let Some(dup) = media_files::Entity::find()
                    .filter(media_files::Column::LibraryPathId.eq(DbUuid(target_uuid)))
                    .filter(media_files::Column::RelativePath.eq(&new_rel))
                    .one(txn)
                    .await?
                    && dup.id != current.id
                {
                    let fresh = matches!(
                        placed,
                        PlacedKind::Hardlink | PlacedKind::Copy | PlacedKind::Move
                    );
                    let same_parent = if snapshot_episode_id.is_some() {
                        dup.episode_id == snapshot_episode_id
                    } else {
                        dup.episode_id.is_none() && dup.media_item_id == snap_item
                    };
                    if fresh || same_parent {
                        media_files::Entity::delete_by_id(dup.id).exec(txn).await?;
                    } else {
                        return Ok(Err(StepOutcome::SkippedConflict));
                    }
                }

                let mut active = current.into_active_model();
                active.relative_path = Set(Some(new_rel));
                active.library_path_id = Set(Some(DbUuid(target_uuid)));
                active.updated_at = Set(now);
                let updated = active.update(txn).await?;
                // `Library.update_media_file/2` funnels through
                // `EpisodeLinks.ensure_episode_link/1`: a row with an episode
                // gets its join row even if it predates the link table.
                if let Some(episode) = updated.episode_id {
                    crate::episode_links::ensure_episode_link(txn, updated.id, episode, now)
                        .await?;
                }
                Ok::<_, mydia_db::DbError>(Ok(()))
            })
        })
        .await
        .map_err(|_| StepOutcome::TransientError)?
}

async fn discard_partial(
    storage: &Storage,
    lib: &Library,
    m: &PlannedMove,
    target: &LibraryPathData,
) {
    if is_s3_path(&m.dest_path) || is_s3_path(&m.source_path) || m.source_path == m.dest_path {
        return;
    }
    let Ok(target_uuid) = Uuid::parse_str(&target.id) else {
        return;
    };
    if tokio::fs::try_exists(&m.dest_path).await.unwrap_or(false)
        && tokio::fs::try_exists(&m.source_path).await.unwrap_or(false)
        && !organizer::same_file(&m.source_path, &m.dest_path).await
        && !claimed(lib, target_uuid, &m.dest_rel, None)
            .await
            .unwrap_or(true)
        && identical_copy(storage, &m.source_path, &m.dest_path).await
    {
        let _ = tokio::fs::remove_file(&m.dest_path).await;
    }
}

/// Carries non-video leftovers in `folders` to `item`'s folder in `target`
/// (`LibraryMove.Leftovers.carry/4`).
pub async fn carry_leftovers(
    lib: &Library,
    folders: &[Folder],
    item: &media_items::Model,
    target: &LibraryPathData,
    keep: &[String],
) {
    let Ok(target_uuid) = Uuid::parse_str(&target.id) else {
        return;
    };
    let target_cats = match &lib.paths {
        Some(paths) => paths.category_paths(&target.id).await.unwrap_or_default(),
        None => BTreeMap::new(),
    };
    let target_files = item_files_in_library(lib, item.id.0, target_uuid)
        .await
        .unwrap_or_default();
    let base = item_destination_dir(item, None, target, &target_cats, &target_files);
    let keep_set: HashSet<&str> = keep.iter().map(String::as_str).collect();
    let storage = lib.storage();

    for folder in folders {
        if is_s3_path(&folder.absolute)
            || !tokio::fs::metadata(&folder.absolute)
                .await
                .is_ok_and(|m| m.is_dir())
        {
            continue;
        }
        if has_blockers(lib, folder).await {
            continue;
        }
        let visited = carry_walk(lib, &storage, &folder.absolute, &base, target, &keep_set).await;
        let mut sorted = visited;
        sorted.sort_by_key(|d| std::cmp::Reverse(d.len()));
        for d in sorted {
            dirs::prune_empty(&d, &folder.library_root).await;
        }
    }
}

async fn carry_walk(
    lib: &Library,
    storage: &Storage,
    root: &str,
    base: &str,
    target: &LibraryPathData,
    keep: &HashSet<&str>,
) -> Vec<String> {
    let mut visited = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        visited.push(dir.clone());
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == TRASH_DIR_NAME {
                continue;
            }
            let path = dirs::join_storage(&dir, &name);
            let Ok(meta) = tokio::fs::symlink_metadata(&path).await else {
                continue;
            };
            if meta.file_type().is_dir() {
                stack.push(path);
            } else if meta.file_type().is_file() {
                carry_file(lib, storage, &path, root, base, target, keep).await;
            }
        }
    }
    visited
}

async fn carry_file(
    lib: &Library,
    storage: &Storage,
    path: &str,
    root: &str,
    base: &str,
    target: &LibraryPathData,
    keep: &HashSet<&str>,
) {
    if keep.contains(path) {
        return;
    }
    let rel = dirs::relative_to(path, root);
    let dest = dirs::join_storage(base, &rel);
    if organizer::same_file(path, &dest).await {
        if let Some(subs) = &lib.subtitles {
            let _ = subs.repoint_paths(None, path, &dest).await;
        }
        let _ = tokio::fs::remove_file(path).await;
        return;
    }
    if tokio::fs::symlink_metadata(&dest).await.is_ok() {
        return;
    }
    if let Some(subs) = &lib.subtitles {
        let _ = subs.repoint_paths(None, path, &dest).await;
    }
    let opts = PlaceOpts {
        use_hardlinks: true,
        fallback: FallbackMode::Move,
        remove_source_after_hardlink: true,
        confine_to: Some(&target.path),
        expected_size: None,
    };
    if organizer::place_file(storage, path, &dest, opts)
        .await
        .is_err()
        && let Some(subs) = &lib.subtitles
    {
        let _ = subs.repoint_paths(None, &dest, path).await;
    }
}

/// Records the `ActivityRecord` (`media_item.library_moved` / `library_move_failed`)
/// for a completed or cancelled `LibraryMove` (`LibraryMove.record_event/4`).
pub async fn record_move_event(
    lib: &Library,
    item: &media_items::Model,
    target: Option<&LibraryPathData>,
    requested_by: Option<&str>,
    cancelled: bool,
) {
    let target_uuid = target.and_then(|t| Uuid::parse_str(&t.id).ok());
    let files = item_files(lib, item.id.0)
        .await
        .map(|(f, _)| f)
        .unwrap_or_default();
    let moved = files
        .iter()
        .filter(|f| target_uuid.is_some() && f.library_path_id.map(|u| u.0) == target_uuid)
        .count();
    let skipped = files.len() - moved;
    let failed = cancelled || (moved == 0 && skipped > 0);
    let library_name = match (target, &lib.paths) {
        (Some(t), Some(paths)) => paths
            .display_name(&t.id)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| t.path.clone()),
        (Some(t), None) => t.path.clone(),
        (None, _) => String::new(),
    };
    let mut meta = Map::from_iter([
        ("title".into(), Value::String(item.title.clone())),
        ("media_type".into(), Value::String(item.r#type.clone())),
        (
            "library".into(),
            if target.is_some() {
                Value::String(library_name)
            } else {
                Value::Null
            },
        ),
        ("moved".into(), json!(moved)),
        ("skipped".into(), json!(skipped)),
    ]);
    if let Some(req) = requested_by {
        meta.insert("requested_by".into(), Value::String(req.to_owned()));
    }
    lib.events.publish(ActivityRecord {
        category: "media".into(),
        kind: if failed {
            "media_item.library_move_failed".into()
        } else {
            "media_item.library_moved".into()
        },
        actor_type: Some("job".into()),
        actor_id: Some("library_move".into()),
        resource_type: Some("media_item".into()),
        resource_id: Some(item.id.0),
        severity: if failed || skipped > 0 {
            Severity::Warning
        } else {
            Severity::Info
        },
        metadata: Value::Object(meta),
    });
}
