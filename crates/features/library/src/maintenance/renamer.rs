//! Single-file and library-wide file renaming
//! (`Mydia.Library.FileRenamer`, `Mydia.Library.BulkRename`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use mydia_db::types::{DbUuid, UtcSeconds};
use regex::Regex;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QueryOrder as _, Set,
};
use uuid::Uuid;

use super::dirs;
use super::namer::{self, QualityInfo};
use super::sidecars;
use crate::Library;
use crate::entities::{episodes, media_files, media_items};
use crate::files::versions;
use crate::hooks::LibraryPathData;
use crate::storage::{self, is_s3_path};

#[allow(clippy::expect_used, reason = "static regex patterns")]
static S_E_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[Ss](\d+)[Ee](\d+)").expect("se regex"));
#[allow(clippy::expect_used, reason = "static regex patterns")]
static EP_TITLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[Ee]\d+[.\s]+([^.\d]+?)(?:\d{3,4}p|\.mkv|\.mp4)").expect("ep title regex")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePreview {
    pub file_id: Uuid,
    pub current_path: String,
    pub proposed_path: String,
    pub current_filename: String,
    pub proposed_filename: String,
    pub directory: String,
    pub changed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictReason {
    DuplicateTarget,
    TargetExists,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BulkRenameCounts {
    pub renamed: u64,
    pub unchanged: u64,
    pub conflicts: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkRenamePreview {
    pub total: usize,
    pub changed: usize,
    pub unchanged: usize,
    pub conflicts: Vec<(RenamePreview, ConflictReason)>,
    pub sample: Vec<RenamePreview>,
}

#[derive(Debug, thiserror::Error)]
pub enum RenameError {
    #[error("library_unavailable")]
    LibraryUnavailable,
    #[error("file_not_found")]
    FileNotFound,
    #[error("target_exists")]
    TargetExists,
    #[error("cross_storage_rename")]
    CrossStorage,
    #[error("sidecars_unlisted: {0}")]
    SidecarsUnlisted(String),
    #[error("database_update_failed: {0}")]
    Db(String),
    #[error("{0}")]
    Io(String),
}

/// Generates a rename preview for `mf` at `root` (`FileRenamer.generate_rename_preview/1`).
pub async fn generate_rename_preview(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
) -> Result<RenamePreview, RenameError> {
    let rel = mf
        .relative_path
        .as_deref()
        .ok_or(RenameError::FileNotFound)?;
    let current_path = dirs::join_storage(root, rel);
    let directory = Path::new(&current_path)
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned());
    let current_filename = Path::new(&current_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(rel)
        .to_owned();

    let ep = match mf.episode_id {
        Some(eid) => episodes::Entity::find_by_id(eid)
            .one(lib.db.conn())
            .await
            .map_err(|e| RenameError::Db(e.to_string()))?,
        None => None,
    };
    let item_id = mf
        .media_item_id
        .or_else(|| ep.as_ref().map(|e| e.media_item_id));
    let item = match item_id {
        Some(iid) => media_items::Entity::find_by_id(iid)
            .one(lib.db.conn())
            .await
            .map_err(|e| RenameError::Db(e.to_string()))?,
        None => None,
    };

    let proposed_filename = match (ep.as_ref(), item.as_ref()) {
        (Some(ep), Some(show)) => namer::generate_episode_filename(
            &show.title,
            show.year,
            ep.season_number,
            ep.episode_number,
            ep.title.as_deref(),
            &QualityInfo::from_media_file(mf),
            &current_filename,
        ),
        (None, Some(movie)) if movie.r#type == "movie" => namer::generate_movie_filename(
            &movie.title,
            movie.year,
            &QualityInfo::from_media_file(mf),
            &current_filename,
        ),
        (None, Some(show)) if show.r#type == "tv_show" => {
            filename_from_path(mf, show, &current_filename)
        }
        _ => current_filename.clone(),
    };

    let proposed_path = dirs::join_storage(&directory, &proposed_filename);
    let changed = proposed_filename != current_filename;
    Ok(RenamePreview {
        file_id: mf.id.0,
        current_path,
        proposed_path,
        current_filename,
        proposed_filename,
        directory,
        changed,
    })
}

fn filename_from_path(
    mf: &media_files::Model,
    show: &media_items::Model,
    current_filename: &str,
) -> String {
    let stem = Path::new(current_filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(current_filename);
    let Some(caps) = S_E_RE.captures(stem) else {
        return current_filename.to_owned();
    };
    let (Some(s_m), Some(e_m)) = (caps.get(1), caps.get(2)) else {
        return current_filename.to_owned();
    };
    let (Ok(season), Ok(ep_num)) = (s_m.as_str().parse::<i32>(), e_m.as_str().parse::<i32>())
    else {
        return current_filename.to_owned();
    };
    let ep_title = EP_TITLE_RE
        .captures(stem)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().replace(['.', '_'], " ").trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Episode {ep_num:02}"));

    namer::generate_episode_filename(
        &show.title,
        show.year,
        season,
        ep_num,
        Some(&ep_title),
        &QualityInfo::from_media_file(mf),
        current_filename,
    )
}

/// Renames `mf` at `root` to `new_path` (`FileRenamer.rename_file/2`).
pub async fn rename_file(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
    new_path: &str,
) -> Result<media_files::Model, RenameError> {
    let rel = mf
        .relative_path
        .as_deref()
        .ok_or(RenameError::FileNotFound)?;
    let current_path = dirs::join_storage(root, rel);
    if is_s3_path(root) != is_s3_path(new_path) {
        return Err(RenameError::CrossStorage);
    }
    if current_path == new_path {
        return Ok(mf.clone());
    }

    let sidecars = sidecars::sidecars_for(lib, mf, root)
        .await
        .map_err(RenameError::SidecarsUnlisted)?;

    if is_s3_path(root) {
        rename_storage(lib, mf, root, &current_path, new_path, &sidecars).await
    } else {
        rename_local(lib, mf, root, &current_path, new_path, &sidecars).await
    }
}

async fn rename_storage(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
    current_path: &str,
    new_path: &str,
    sidecars: &[String],
) -> Result<media_files::Model, RenameError> {
    let storage = lib.storage();
    let from = storage
        .at(current_path)
        .await
        .map_err(|e| RenameError::Io(e.to_string()))?;
    let to = storage
        .at(new_path)
        .await
        .map_err(|e| RenameError::Io(e.to_string()))?;
    if from.stat().await.is_err() {
        return Err(RenameError::FileNotFound);
    }
    if to.stat().await.is_ok() {
        return Err(RenameError::TargetExists);
    }
    storage::rename(&from, &to)
        .await
        .map_err(|e| RenameError::Io(e.to_string()))?;

    match commit_rename(lib, mf, root, current_path, new_path, sidecars).await {
        Ok(updated) => Ok(updated),
        Err(err) => {
            let _ = storage::rename(&to, &from).await;
            Err(err)
        }
    }
}

async fn rename_local(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
    current_path: &str,
    new_path: &str,
    sidecars: &[String],
) -> Result<media_files::Model, RenameError> {
    if !tokio::fs::try_exists(current_path).await.unwrap_or(false) {
        return Err(RenameError::FileNotFound);
    }
    if new_path != current_path && tokio::fs::try_exists(new_path).await.unwrap_or(false) {
        return Err(RenameError::TargetExists);
    }
    if let Some(parent) = Path::new(new_path).parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| RenameError::Io(e.to_string()))?;
    }
    tokio::fs::rename(current_path, new_path)
        .await
        .map_err(|e| RenameError::Io(e.to_string()))?;

    match commit_rename(lib, mf, root, current_path, new_path, sidecars).await {
        Ok(updated) => Ok(updated),
        Err(err) => {
            let _ = tokio::fs::rename(new_path, current_path).await;
            Err(err)
        }
    }
}

async fn commit_rename(
    lib: &Library,
    mf: &media_files::Model,
    root: &str,
    current_path: &str,
    new_path: &str,
    sidecars: &[String],
) -> Result<media_files::Model, RenameError> {
    let new_rel = dirs::relative_to(new_path, root);
    let mut active = mf.clone().into_active_model();
    active.relative_path = Set(Some(new_rel));
    active.updated_at = Set(UtcSeconds::new(lib.clock.now()));
    let updated = active
        .update(lib.db.conn())
        .await
        .map_err(|e| RenameError::Db(e.to_string()))?;

    if !sidecars.is_empty() {
        let left = sidecars::move_all(lib, sidecars, current_path, new_path, mf.id.0, root).await;
        if !left.is_empty() {
            tracing::warn!(file_id = %mf.id.0, ?left, "Rename left sidecars behind");
        }
    }
    Ok(updated)
}

async fn check_library_available(lib: &Library, lp: &LibraryPathData) -> Result<(), RenameError> {
    if lp.path.is_empty() {
        return Err(RenameError::LibraryUnavailable);
    }
    let loc = lib
        .storage()
        .location(&lp.path)
        .await
        .map_err(|_| RenameError::LibraryUnavailable)?;
    loc.validate()
        .await
        .map_err(|_| RenameError::LibraryUnavailable)
}

type PlannedGroups = Vec<Vec<(media_files::Model, RenamePreview)>>;

async fn plan_bulk(
    lib: &Library,
    lp: &LibraryPathData,
) -> Result<
    (
        PlannedGroups,
        Vec<RenamePreview>,
        Vec<(RenamePreview, ConflictReason)>,
    ),
    RenameError,
> {
    let lp_uuid = Uuid::parse_str(&lp.id).map_err(|_| RenameError::LibraryUnavailable)?;
    let files = versions()
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_uuid)))
        .order_by_asc(media_files::Column::RelativePath)
        .all(lib.db.conn())
        .await
        .map_err(|e| RenameError::Db(e.to_string()))?;

    let ep_ids: Vec<DbUuid> = files.iter().filter_map(|f| f.episode_id).collect();
    let mut ep_owners: HashMap<Uuid, Uuid> = HashMap::new();
    if !ep_ids.is_empty() {
        for ep in episodes::Entity::find()
            .filter(episodes::Column::Id.is_in(ep_ids))
            .all(lib.db.conn())
            .await
            .map_err(|e| RenameError::Db(e.to_string()))?
        {
            ep_owners.insert(ep.id.0, ep.media_item_id.0);
        }
    }

    let mut by_group: BTreeMap<String, Vec<(media_files::Model, RenamePreview)>> = BTreeMap::new();
    let mut all_previews = Vec::with_capacity(files.len());
    for file in files {
        let key = file
            .media_item_id
            .map(|id| id.0.to_string())
            .or_else(|| {
                file.episode_id
                    .and_then(|eid| ep_owners.get(&eid.0))
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "unowned".to_owned());
        let preview = generate_rename_preview(lib, &file, &lp.path).await?;
        all_previews.push(preview.clone());
        by_group.entry(key).or_default().push((file, preview));
    }

    let groups: PlannedGroups = by_group.into_values().collect();
    let conflicts = find_conflicts(lib, &all_previews).await;
    Ok((groups, all_previews, conflicts))
}

async fn find_conflicts(
    lib: &Library,
    previews: &[RenamePreview],
) -> Vec<(RenamePreview, ConflictReason)> {
    let changed: Vec<&RenamePreview> = previews.iter().filter(|p| p.changed).collect();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for p in &changed {
        *counts.entry(p.proposed_path.as_str()).or_default() += 1;
    }
    let storage = lib.storage();
    let mut conflicts = Vec::new();
    for p in changed {
        if counts.get(p.proposed_path.as_str()).copied().unwrap_or(0) > 1 {
            conflicts.push((p.clone(), ConflictReason::DuplicateTarget));
        } else if p.proposed_path != p.current_path {
            let exists = if is_s3_path(&p.proposed_path) {
                storage
                    .at(&p.proposed_path)
                    .await
                    .ok()
                    .is_some_and(|_| false)
                    || match storage.at(&p.proposed_path).await {
                        Ok(s) => s.stat().await.is_ok(),
                        Err(_) => false,
                    }
            } else {
                tokio::fs::try_exists(&p.proposed_path)
                    .await
                    .unwrap_or(false)
            };
            if exists {
                conflicts.push((p.clone(), ConflictReason::TargetExists));
            }
        }
    }
    conflicts
}

/// Previews bulk rename of `lp` (`BulkRename.preview/1`).
pub async fn preview_bulk_rename(
    lib: &Library,
    lp: &LibraryPathData,
) -> Result<BulkRenamePreview, RenameError> {
    check_library_available(lib, lp).await?;
    let (_groups, previews, conflicts) = plan_bulk(lib, lp).await?;
    let changed: Vec<RenamePreview> = previews.iter().filter(|p| p.changed).cloned().collect();
    let conflicted: HashSet<Uuid> = conflicts.iter().map(|(p, _)| p.file_id).collect();
    let sample = changed
        .iter()
        .filter(|p| !conflicted.contains(&p.file_id))
        .take(20)
        .cloned()
        .collect();
    Ok(BulkRenamePreview {
        total: previews.len(),
        changed: changed.len(),
        unchanged: previews.len() - changed.len(),
        conflicts,
        sample,
    })
}

/// Runs bulk rename over `lp` (`BulkRename.run/2`), invoking `on_progress` after each group.
pub async fn run_bulk_rename(
    lib: &Library,
    lp: &LibraryPathData,
    mut on_progress: impl FnMut(u64, u64),
) -> Result<BulkRenameCounts, RenameError> {
    check_library_available(lib, lp).await?;
    let lp_uuid = Uuid::parse_str(&lp.id).map_err(|_| RenameError::LibraryUnavailable)?;
    let (groups, _previews, conflicts) = plan_bulk(lib, lp).await?;
    let conflicted: HashSet<Uuid> = conflicts.iter().map(|(p, _)| p.file_id).collect();
    let total = u64::try_from(groups.len()).unwrap_or(u64::MAX);
    let mut counts = BulkRenameCounts::default();

    for (idx, group) in groups.into_iter().enumerate() {
        let changed_ids: Vec<DbUuid> = group
            .iter()
            .filter(|(_, p)| p.changed)
            .map(|(f, _)| f.id)
            .collect();
        let mut fresh: HashMap<Uuid, media_files::Model> = HashMap::new();
        if !changed_ids.is_empty() {
            for row in versions()
                .filter(media_files::Column::Id.is_in(changed_ids))
                .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_uuid)))
                .all(lib.db.conn())
                .await
                .map_err(|e| RenameError::Db(e.to_string()))?
            {
                fresh.insert(row.id.0, row);
            }
        }

        for (_orig, preview) in group {
            if !preview.changed {
                counts.unchanged += 1;
                continue;
            }
            if conflicted.contains(&preview.file_id) {
                counts.conflicts += 1;
                continue;
            }
            let Some(file) = fresh.get(&preview.file_id) else {
                counts.unchanged += 1;
                continue;
            };
            let is_stale = match generate_rename_preview(lib, file, &lp.path).await {
                Ok(now_p) => {
                    now_p.current_path != preview.current_path
                        || now_p.proposed_path != preview.proposed_path
                }
                Err(_) => true,
            };
            if is_stale {
                counts.unchanged += 1;
                continue;
            }
            match rename_file(lib, file, &lp.path, &preview.proposed_path).await {
                Ok(_) => counts.renamed += 1,
                Err(err) => {
                    tracing::warn!(file_id = %preview.file_id, %err, "Library rename failed for file");
                    counts.errors += 1;
                }
            }
        }
        on_progress(u64::try_from(idx + 1).unwrap_or(total), total);
    }

    Ok(counts)
}
