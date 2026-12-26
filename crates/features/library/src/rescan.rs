//! Re-scans one movie, show or season on request (`Mydia.Library.Rescan`):
//! finds the item's folder from the files it has, trashes the rows whose file
//! is gone, follows renames and adds what is new. The caller runs the steps,
//! since a show's episodes are re-read between them by a slice above this one:
//! [`Library::rescan_folder`], then the episodes, then
//! [`Library::rescan_add`], then [`Library::rescan_analyze`].

use std::collections::{BTreeMap, HashSet};

use mydia_core::paths::to_native;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_media::Tools;
use sea_orm::ActiveModelTrait as _;
use serde_json::json;
use uuid::Uuid;

use crate::analysis::ApplyOutcome;
use crate::entities::{episodes, media_files, media_items};
use crate::episode_links::replace_episode_links;
use crate::fix_match::{StageCandidate, provider_identity, upsert_candidate_txn};
use crate::hooks::LibraryPathData;
use crate::imports::ingest::new_file;
use crate::maintenance::show_file_repair::resolve_file_episodes;
use crate::maintenance::{dirs, move_item};
use crate::scan::anchor::anchor_for;
use crate::scan::walk::{self, FoundFile};
use crate::scan::{Scanner, calculate_relative_path};
use crate::trash::TrashReason;
use crate::{ItemUpdated, Library, LibraryError};

/// Why an item could not be re-scanned; nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum RescanError {
    /// The item has no file to find its folder by.
    #[error("no_media_files")]
    NoMediaFiles,
    /// None of its folders exist.
    #[error("no_files_on_disk")]
    NoFilesOnDisk,
    /// Its files sit in no folder of their own.
    #[error("no_valid_paths")]
    NoValidPaths,
    /// The folder is a whole library, which would import everything in it.
    #[error("directory_is_library_root")]
    LibraryRoot,
    #[error("scan_failed")]
    ScanFailed,
    #[error(transparent)]
    Library(#[from] LibraryError),
}

/// What the folder scan did, and the files still to add.
#[derive(Debug)]
pub struct FolderScan {
    pub trashed: usize,
    new_files: Vec<FoundFile>,
    paths: Vec<LibraryPathData>,
}

/// What became of the new files.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Added {
    pub created: usize,
    /// Sent to the review inbox: the name gives no episode of the show.
    pub staged: usize,
    pub errors: usize,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parsed_season(path: &str) -> Option<i32> {
    mydia_release_parser::parse(file_name(path)).season
}

/// The folder that holds the item under its library: a show's first folder,
/// a movie file's own folder.
fn folder_of(is_show: bool, root: &str, relative_path: &str) -> Option<String> {
    let relative_path = relative_path.trim_start_matches('/');
    if is_show {
        let (first, _) = relative_path.split_once('/')?;
        return Some(dirs::join_storage(root, first));
    }
    match relative_path.rsplit_once('/') {
        Some((parent, _)) => Some(dirs::join_storage(root, parent)),
        None => Some(root.trim_end_matches('/').to_owned()),
    }
}

/// `Rescan.vote_base_directory/4`: the most common folder among those that
/// exist, never a library root.
async fn vote(folders: Vec<String>, paths: &[LibraryPathData]) -> Result<String, RescanError> {
    if folders.is_empty() {
        return Err(RescanError::NoValidPaths);
    }
    let mut votes: BTreeMap<String, usize> = BTreeMap::new();
    for folder in folders {
        *votes.entry(folder).or_default() += 1;
    }
    let mut best: Option<(String, usize)> = None;
    for (folder, count) in votes {
        let exists = tokio::fs::metadata(to_native(&folder))
            .await
            .is_ok_and(|m| m.is_dir());
        if exists && best.as_ref().is_none_or(|(_, most)| count > *most) {
            best = Some((folder, count));
        }
    }
    let (folder, _) = best.ok_or(RescanError::NoFilesOnDisk)?;
    // Normalized, because a library may be written with a doubled slash or,
    // on Windows, with backslashes.
    let normalized = dirs::normalize(&folder);
    if paths
        .iter()
        .any(|lp| dirs::normalize(&lp.path) == normalized)
    {
        return Err(RescanError::LibraryRoot);
    }
    Ok(folder)
}

impl Library {
    fn rescanner(&self) -> Scanner {
        let scanner = Scanner::new(self.db.clone(), self.clock.clone(), self.events.clone())
            .with_library(self.clone());
        match &self.paths {
            Some(paths) => scanner.with_library_paths(paths.clone()),
            None => scanner,
        }
    }

    /// The item's untrashed files, extras too, with their roots and, for a
    /// show, their episode's season; only `season`'s when given (by name for
    /// a file without an episode).
    async fn rescan_files(
        &self,
        item: Uuid,
        season: Option<i32>,
    ) -> Result<Vec<(media_files::Model, Option<String>)>, LibraryError> {
        let (files, episodes) = move_item::item_files(self, item)
            .await
            .map_err(LibraryError::Internal)?;
        let ids: HashSet<Uuid> = files
            .iter()
            .filter_map(|f| f.library_path_id.map(|id| id.0))
            .collect();
        let roots = self
            .library_roots(&ids.into_iter().collect::<Vec<_>>())
            .await?;
        Ok(files
            .into_iter()
            .filter(|file| {
                let Some(wanted) = season else {
                    return true;
                };
                match file.episode_id.and_then(|id| episodes.get(&id.0)) {
                    Some(episode) => episode.season_number == wanted,
                    None => {
                        parsed_season(file.relative_path.as_deref().unwrap_or_default())
                            == Some(wanted)
                    }
                }
            })
            .map(|file| {
                let path = file
                    .library_path_id
                    .and_then(|id| roots.get(&id.0))
                    .zip(file.relative_path.as_deref())
                    .map(|(root, rel)| walk::absolute(root, rel));
                (file, path)
            })
            .collect())
    }

    /// Compares the item's folder with its rows: follows files renamed in
    /// place, then trashes the rows whose file is really gone (never moving a
    /// byte). A folder that cannot be read trashes nothing.
    pub async fn rescan_folder(
        &self,
        item: &media_items::Model,
        season: Option<i32>,
    ) -> Result<FolderScan, RescanError> {
        let is_show = item.r#type == "tv_show";
        let paths = self.path_list().await?;
        let all = self.rescan_files(item.id.0, None).await?;
        if all.is_empty() {
            return Err(RescanError::NoMediaFiles);
        }
        let folders = all
            .iter()
            .filter_map(|(file, path)| {
                let rel = file.relative_path.as_deref()?;
                let root = path
                    .as_deref()?
                    .strip_suffix(rel.trim_start_matches('/'))?
                    .to_owned();
                folder_of(is_show, &root, rel)
            })
            .collect();
        let folder = vote(folders, &paths).await?;

        let root = to_native(&folder);
        // SIMPLIFIED(page:/media/:id): Elixir also reports how many files the walk
        // could not read ("%{count} files could not be read"); a full port needs
        // `Walked::unreadable` carried to the page.
        let found = tokio::task::spawn_blocking(move || {
            if is_show {
                walk::scan(&root)
            } else {
                walk::scan_flat(&root)
            }
        })
        .await
        .map_err(|_| RescanError::ScanFailed)?
        .map_err(|error| {
            tracing::error!(media_item_id = %item.id.0, directory = %folder, ?error,
                "Re-scan folder could not be read");
            RescanError::ScanFailed
        })?;
        let found: Vec<FoundFile> = found
            .files
            .into_iter()
            .filter(|f| season.is_none() || parsed_season(&f.path) == season)
            .collect();

        let known: HashSet<&str> = all.iter().filter_map(|(_, p)| p.as_deref()).collect();
        let new_files: Vec<FoundFile> = found
            .iter()
            .filter(|f| !known.contains(f.path.as_str()))
            .cloned()
            .collect();
        let on_disk: HashSet<&str> = found.iter().map(|f| f.path.as_str()).collect();
        let scoped = match season {
            Some(_) => self.rescan_files(item.id.0, season).await?,
            None => all.clone(),
        };
        let missing: Vec<media_files::Model> = scoped
            .into_iter()
            .filter(|(_, path)| path.as_deref().is_some_and(|p| !on_disk.contains(p)))
            .map(|(file, _)| file)
            .collect();

        let scanner = self.rescanner();
        let roots = scanner.roots_of(&missing).await;
        let mut gone = Vec::new();
        for file in missing {
            if scanner.absent(&file, &roots).await {
                gone.push(file);
            } else {
                tracing::warn!(media_file_id = %file.id.0,
                    "Re-scan did not find a file that may still be on disk; not trashing it");
            }
        }
        let (gone, new_files) = scanner.relink_within(gone, new_files, &paths).await;
        let mut trashed = 0;
        for file in gone {
            match self
                .trash_media_file(file.id.0, Some(TrashReason::Missing), false)
                .await
            {
                Ok(_) => trashed += 1,
                Err(error) => {
                    tracing::warn!(media_file_id = %file.id.0, %error, "Could not trash a missing file");
                }
            }
        }
        self.events.publish(ItemUpdated { id: item.id.0 });
        Ok(FolderScan {
            trashed,
            new_files,
            paths,
        })
    }

    /// Adds the new files of a folder scan. A show's file needs an episode
    /// the show has; any other goes to the review inbox under the show.
    pub async fn rescan_add(&self, item: &media_items::Model, scan: &FolderScan) -> Added {
        let roots: Vec<(Uuid, String)> = scan
            .paths
            .iter()
            .filter_map(|lp| Some((Uuid::parse_str(&lp.id).ok()?, lp.path.clone())))
            .collect();
        let mut added = Added::default();
        for file in &scan.new_files {
            let Some((library, rel)) = calculate_relative_path(&file.path, &roots) else {
                added.errors += 1;
                continue;
            };
            let root = roots
                .iter()
                .find(|(id, _)| *id == library)
                .map_or("", |(_, root)| root.as_str());
            match self.rescan_add_file(item, file, library, root, &rel).await {
                Ok(true) => added.created += 1,
                Ok(false) => added.staged += 1,
                Err(error) => {
                    added.errors += 1;
                    tracing::warn!(media_item_id = %item.id.0, path = %file.path, %error,
                        "Could not add a re-scanned file");
                }
            }
        }
        self.events.publish(ItemUpdated { id: item.id.0 });
        added
    }

    /// Whether the file got a row (`true`) or was sent to review.
    async fn rescan_add_file(
        &self,
        item: &media_items::Model,
        file: &FoundFile,
        library: Uuid,
        root: &str,
        rel: &str,
    ) -> Result<bool, LibraryError> {
        let now = UtcSeconds::new(self.clock.now());
        let library = DbUuid(library);
        if item.r#type != "tv_show" {
            new_file(Some(item.id), None, library, rel, Some(file.size), now)
                .insert(self.db.conn())
                .await?;
            return Ok(true);
        }
        let episodes: Vec<episodes::Model> =
            resolve_file_episodes(self, rel, item.id.0, &item.title)
                .await
                .map_err(LibraryError::Internal)?;
        if let Some(primary) = episodes.first() {
            let row = new_file(None, Some(primary.id), library, rel, Some(file.size), now);
            let ids: Vec<Uuid> = episodes.iter().map(|e| e.id.0).collect();
            self.db
                .write_txn(move |txn| {
                    Box::pin(async move {
                        let file = row.insert(txn).await?;
                        replace_episode_links(txn, file.id, &ids, now).await?;
                        Ok(())
                    })
                })
                .await?;
            return Ok(true);
        }
        let parsed = mydia_release_parser::parse(file_name(rel));
        let (provider_type, provider_id) = provider_identity(item);
        let stage = StageCandidate {
            lp_id: library,
            rel: rel.to_owned(),
            anchor_key: anchor_for(&walk::absolute(root, rel), root).cluster_key,
            size: Some(file.size),
            discovered_at: now,
            provider_type,
            provider_id,
            title: item.title.clone(),
            year: item.year,
            media_type: item.r#type.clone(),
            parsed_info: json!({
                "season": parsed.season,
                "episodes": parsed.episodes.unwrap_or_default(),
                "type": item.r#type,
            })
            .to_string(),
            now,
        };
        self.db
            .write_txn(move |txn| Box::pin(async move { upsert_candidate_txn(txn, &stage).await }))
            .await?;
        Ok(false)
    }

    /// Reads the technical details of every file of the item, or of one
    /// season, again (`Helpers.refresh_files/1`): how many worked.
    pub async fn rescan_analyze(
        &self,
        item: Uuid,
        season: Option<i32>,
    ) -> Result<usize, LibraryError> {
        let tools = Tools::from_env().ok();
        let mut refreshed = 0;
        for (file, _) in self.rescan_files(item, season).await? {
            match self.analyze_file(tools.as_ref(), file.id.0).await {
                Ok(Some(ApplyOutcome::Applied | ApplyOutcome::AlreadyAnalyzed)) => refreshed += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(media_file_id = %file.id.0, %error, "Could not refresh a file");
                }
            }
        }
        self.events.publish(ItemUpdated { id: item });
        Ok(refreshed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_show_is_found_by_its_first_folder_and_a_movie_by_its_own() {
        let of = |show, rel| folder_of(show, "/media", rel);
        assert_eq!(
            of(true, "Show/Season 01/a.mkv").as_deref(),
            Some("/media/Show")
        );
        assert_eq!(of(true, "a.mkv"), None);
        assert_eq!(
            of(false, "Set/Film/a.mkv").as_deref(),
            Some("/media/Set/Film")
        );
        assert_eq!(of(false, "a.mkv").as_deref(), Some("/media"));
        assert_eq!(file_name("x/y.mkv"), "y.mkv");
    }
}
