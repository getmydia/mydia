//! Sidecar subtitle reconciliation (`Mydia.Subtitles.Sidecars.reconcile_all/1`):
//! the library owns the media rows, storage and directory listings; `subtitles`
//! owns the `subtitles` table through the
//! [`SubtitleTracks::reconcile_sidecars`](crate::hooks::SubtitleTracks::reconcile_sidecars)
//! hook. Each media file's on-disk sidecars are chosen with the same ownership
//! rule as `LibraryMove.Sidecars` / `Subtitles.Sidecars.owned_by/2`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::Library;
use crate::entities::media_files;
use crate::hooks::{SidecarEntry, SidecarReconcileFile, SidecarTally};
use crate::listing::resolution_pixels;
use crate::maintenance::dirs;

/// `Subtitles.Sidecars.extensions/0`.
const SUBTITLE_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt"];

fn ext_lower(name: &str) -> String {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn is_subtitle_sidecar(name: &str) -> bool {
    SUBTITLE_EXTENSIONS.contains(&ext_lower(name).as_str())
}

/// `Subtitles.Sidecars.basename_for/1`: the file's basename with its last
/// extension removed.
pub(crate) fn basename_for(path: &str) -> String {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .map(|name| {
            Path::new(name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(name)
                .to_owned()
        })
        .unwrap_or_default()
}

pub(crate) fn dir_of(path: &str) -> String {
    Path::new(path)
        .parent()
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned())
}

struct Sibling {
    id: Uuid,
    basename: String,
    resolution_pixels: u32,
    bitrate: i64,
}

/// `Subtitles.Sidecars.owning_media_file/2`: the sibling whose basename is
/// the longest prefix of `entry`, ties broken by `FileRanking.best/1`.
fn owning_media_file<'a>(entry: &str, siblings: &'a [Sibling]) -> Option<&'a Sibling> {
    let mut best_len = 0usize;
    let mut tied: Vec<&Sibling> = Vec::new();
    for sibling in siblings {
        if sibling.basename.is_empty() || !entry.starts_with(&sibling.basename) {
            continue;
        }
        let len = sibling.basename.chars().count();
        if len > best_len {
            best_len = len;
            tied.clear();
            tied.push(sibling);
        } else if len == best_len {
            tied.push(sibling);
        }
    }
    tied.into_iter()
        .max_by_key(|s| (s.resolution_pixels, s.bitrate, s.id))
}

struct FilePath {
    dir: String,
    media_basename: String,
}

impl Library {
    /// Reconciles sidecar subtitles for every active media file of one library
    /// (`LibraryScanner.reconcile_sidecars/1`).
    pub async fn reconcile_library_sidecars(&self, library_path_id: Uuid) -> SidecarTally {
        if self.subtitles.is_none() {
            return SidecarTally::default();
        }
        let rows = match media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .all(self.db.conn())
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "Sidecar reconciliation could not read media files");
                return SidecarTally {
                    errors: vec![error.to_string()],
                    ..SidecarTally::default()
                };
            }
        };
        let active: Vec<media_files::Model> = rows
            .iter()
            .filter(|row| row.trashed_at.is_none())
            .cloned()
            .collect();
        self.reconcile_sidecars_in(rows, active).await
    }

    /// Reconciles sidecar subtitles for specific media files
    /// (`CandidatePromotion.promote_group/3` after a promotion commits).
    pub async fn reconcile_sidecars_for_files(&self, file_ids: &[Uuid]) -> SidecarTally {
        if self.subtitles.is_none() || file_ids.is_empty() {
            return SidecarTally::default();
        }
        let targets = match media_files::Entity::find()
            .filter(media_files::Column::Id.is_in(file_ids.iter().copied().map(DbUuid)))
            .all(self.db.conn())
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "Sidecar reconciliation could not read media files");
                return SidecarTally {
                    errors: vec![error.to_string()],
                    ..SidecarTally::default()
                };
            }
        };
        let lp_ids: Vec<DbUuid> = targets
            .iter()
            .filter_map(|row| row.library_path_id)
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let all = if lp_ids.is_empty() {
            Vec::new()
        } else {
            match media_files::Entity::find()
                .filter(media_files::Column::LibraryPathId.is_in(lp_ids))
                .all(self.db.conn())
                .await
            {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::warn!(%error, "Sidecar reconciliation could not read siblings");
                    return SidecarTally {
                        errors: vec![error.to_string()],
                        ..SidecarTally::default()
                    };
                }
            }
        };
        self.reconcile_sidecars_in(all, targets).await
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one directory-grouping pass mirroring Sidecars.reconcile_all/1"
    )]
    async fn reconcile_sidecars_in(
        &self,
        all_rows: Vec<media_files::Model>,
        targets: Vec<media_files::Model>,
    ) -> SidecarTally {
        let Some(subtitles) = &self.subtitles else {
            return SidecarTally::default();
        };
        let mut tally = SidecarTally::default();
        let lp_ids: Vec<Uuid> = all_rows
            .iter()
            .filter_map(|row| row.library_path_id.map(|id| id.0))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let roots = match self.library_roots(&lp_ids).await {
            Ok(roots) => roots,
            Err(error) => {
                tracing::warn!(%error, "Sidecar reconciliation could not resolve library roots");
                tally.errors.push(error.to_string());
                return tally;
            }
        };

        let paths: HashMap<Uuid, FilePath> = all_rows
            .iter()
            .filter_map(|row| {
                let lp_id = row.library_path_id?.0;
                let root = roots.get(&lp_id)?;
                let rel = row.relative_path.as_deref()?;
                let storage_path = dirs::join_storage(root, rel);
                let dir = dir_of(&storage_path);
                let media_basename = basename_for(&storage_path);
                Some((
                    row.id.0,
                    FilePath {
                        dir,
                        media_basename,
                    },
                ))
            })
            .collect();

        // `siblings_in_dir/2`, cached per `{library_path_id, directory}`.
        let mut siblings: HashMap<(Uuid, String), Vec<Sibling>> = HashMap::new();
        for row in &all_rows {
            let (Some(lp_id), Some(path)) =
                (row.library_path_id.map(|i| i.0), paths.get(&row.id.0))
            else {
                continue;
            };
            siblings
                .entry((lp_id, path.dir.clone()))
                .or_default()
                .push(Sibling {
                    id: row.id.0,
                    basename: path.media_basename.clone(),
                    resolution_pixels: row.resolution.as_deref().map_or(0, resolution_pixels),
                    bitrate: row.bitrate.map_or(0, i64::from),
                });
        }

        let mut groups: BTreeMap<String, Vec<(Uuid, Uuid, String)>> = BTreeMap::new();
        for target in &targets {
            let Some(path) = paths.get(&target.id.0) else {
                continue;
            };
            let Some(lp_id) = target.library_path_id.map(|i| i.0) else {
                continue;
            };
            groups.entry(path.dir.clone()).or_default().push((
                target.id.0,
                lp_id,
                path.media_basename.clone(),
            ));
        }

        let storage = self.storage();
        for (dir, files) in groups {
            let names = match storage.ls(&dir).await {
                Ok(names) => names,
                Err(error) => {
                    tracing::warn!(
                        directory = %dir,
                        reason = %error,
                        "Sidecar reconciliation skipped, directory unreadable"
                    );
                    tally.errors.push(format!("{dir}: {error}"));
                    continue;
                }
            };
            let mut requests = Vec::with_capacity(files.len());
            for (media_file_id, lp_id, media_basename) in files {
                let dir_siblings = siblings.get(&(lp_id, dir.clone()));
                let entries = match dir_siblings {
                    Some(dir_siblings) => {
                        let mut entries = Vec::new();
                        for name in &names {
                            if !is_subtitle_sidecar(name) {
                                continue;
                            }
                            let owner = owning_media_file(name, dir_siblings);
                            if owner.is_none_or(|owner| owner.id != media_file_id) {
                                continue;
                            }
                            let path = dirs::join_storage(&dir, name);
                            let content = match storage.at(&path).await {
                                Ok(source) => match source.read().await {
                                    Ok(bytes) => Some(bytes),
                                    Err(error) => {
                                        tracing::debug!(
                                            path = %path,
                                            %error,
                                            "Sidecar unreadable"
                                        );
                                        None
                                    }
                                },
                                Err(error) => {
                                    tracing::debug!(path = %path, %error, "Sidecar unreadable");
                                    None
                                }
                            };
                            entries.push(SidecarEntry {
                                path,
                                name: name.clone(),
                                content,
                            });
                        }
                        entries
                    }
                    None => Vec::new(),
                };
                requests.push(SidecarReconcileFile {
                    media_file_id,
                    media_basename,
                    entries,
                });
            }
            match subtitles.reconcile_sidecars(&requests).await {
                Ok(result) => {
                    tally.adopted += result.adopted;
                    tally.reaped += result.reaped;
                    tally.skipped += result.skipped;
                    tally.errors.extend(result.errors);
                }
                Err(error) => {
                    tracing::warn!(directory = %dir, %error, "Sidecar reconciliation failed");
                    tally.errors.push(format!("{dir}: {error}"));
                }
            }
        }

        if tally.adopted > 0 || tally.reaped > 0 {
            tracing::info!(
                adopted = tally.adopted,
                reaped = tally.reaped,
                skipped = tally.skipped,
                "Sidecar subtitles reconciled"
            );
        }
        tally
    }
}
