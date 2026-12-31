//! What is left in the built-in client's download folder that the library
//! does not need: torrents whose library files are gone, and files no torrent
//! owns. Listed for the clients page, deleted only when an admin picks them.
//!
//! Library files are copies or hardlinks, so deleting a leftover never
//! touches one. Anything this module cannot tell apart from a file in use is
//! left out, and it lists nothing while the client does not answer.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::paths::{to_native, to_stored};
use mydia_library::Library;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::model::{ClientConfig, DownloadStatus, ListOptions, RemovalKind};
use crate::removal::RemovalOutcome;
use crate::service::Downloads;
use crate::settings::BUILT_IN_NAME;

/// The client writes a new torrent's files before it lists the torrent.
const SETTLED_AFTER: TimeDelta = TimeDelta::minutes(10);

/// An imported torrent that no library file outside the trash comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LeftoverTorrent {
    /// The download's id.
    pub id: Uuid,
    pub title: String,
    /// Bytes on disk.
    pub size: u64,
    /// The part of `size` that deleting frees: a file hardlinked elsewhere
    /// frees nothing.
    pub reclaimable: u64,
    /// Its tracker still asks for seeding.
    pub must_seed: bool,
}

/// A file or folder in the download folder that no torrent owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LeftoverFile {
    pub name: String,
    pub folder: bool,
    /// Bytes on disk.
    pub size: u64,
    /// The part of `size` that deleting frees.
    pub reclaimable: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Leftovers {
    /// The download folder.
    pub path: String,
    pub torrents: Vec<LeftoverTorrent>,
    pub files: Vec<LeftoverFile>,
    /// The other download client or the folder of Mydia's that keeps files in
    /// the same place, so `files` is empty: they may be its files.
    pub shared_with: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct DeleteLeftovers {
    /// Download ids of `torrents`.
    #[serde(default)]
    pub torrents: Vec<Uuid>,
    /// Names of `files`.
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct DeletedLeftovers {
    /// Torrents whose removal was queued.
    pub torrents: usize,
    /// Files and folders deleted.
    pub files: usize,
    /// Titles and names that could not be deleted.
    pub failed: Vec<String>,
}

/// One entry of the download folder.
#[derive(Debug, Clone, Copy)]
struct Entry {
    folder: bool,
    size: u64,
    reclaimable: u64,
    modified: Option<SystemTime>,
}

/// Resolves links where the path exists, so two spellings of one folder
/// compare equal.
fn resolved(path: &str) -> PathBuf {
    let path = to_native(path);
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// The first component of `path` below `root`; `None` when it is outside or
/// `root` itself.
fn entry_of(root: &Path, path: &Path) -> Option<String> {
    match path.strip_prefix(root).ok()?.components().next()? {
        Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
        _ => None,
    }
}

#[cfg(unix)]
fn hardlinked(metadata: &std::fs::Metadata) -> bool {
    std::os::unix::fs::MetadataExt::nlink(metadata) > 1
}

#[cfg(not(unix))]
fn hardlinked(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Adds up `path` without following links.
fn measure(path: &Path) -> std::io::Result<Entry> {
    let metadata = std::fs::symlink_metadata(path)?;
    let mut entry = Entry {
        folder: metadata.is_dir(),
        size: 0,
        reclaimable: 0,
        modified: metadata.modified().ok(),
    };
    if entry.folder {
        for child in std::fs::read_dir(path)? {
            let child = measure(&child?.path())?;
            entry.size += child.size;
            entry.reclaimable += child.reclaimable;
            entry.modified = entry.modified.max(child.modified);
        }
    } else if metadata.is_file() {
        entry.size = metadata.len();
        if !hardlinked(&metadata) {
            entry.reclaimable = metadata.len();
        }
    }
    Ok(entry)
}

/// The folder's entries by name. Left out: hidden ones, one that cannot be
/// read, and one whose name is not Unicode, which could not be named back.
fn read_entries(root: &Path) -> std::io::Result<HashMap<String, Entry>> {
    let mut entries = HashMap::new();
    for child in std::fs::read_dir(root)? {
        let child = child?;
        let Ok(name) = child.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        match measure(&child.path()) {
            Ok(entry) => {
                entries.insert(name, entry);
            }
            Err(error) => tracing::warn!(name, %error, "Could not measure a download"),
        }
    }
    Ok(entries)
}

fn delete_entry(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, DownloadsError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| DownloadsError::internal(error.to_string()))?
        .map_err(|error| DownloadsError::unavailable(error.to_string()))
}

impl Downloads {
    /// # Errors
    ///
    /// [`DownloadsError::Unavailable`] when the client or its folder cannot be
    /// read: without the client's torrents nothing here is known to be left
    /// over.
    pub async fn leftovers(&self) -> Result<Leftovers, DownloadsError> {
        let configs = self.list_client_configs().await?;
        let Some(config) = configs.iter().find(|config| config.name == BUILT_IN_NAME) else {
            return Err(DownloadsError::unavailable(
                "The built-in torrent client is not running",
            ));
        };
        let path = config.download_directory.clone().unwrap_or_default();
        let root = resolved(&path);
        // Before the torrents: one added in between is then in their list.
        let mut entries = {
            let root = root.clone();
            blocking(move || read_entries(&root)).await?
        };
        let statuses = adapter_for(config.client_type)
            .list_torrents(&self.adapter_config(config), &ListOptions::default())
            .await?;
        let owned = self.owned_entries(config, &root, &statuses).await?;
        let torrents = self.leftover_torrents(&statuses, &owned, &entries).await?;

        let shared_with = self.shared_with(&configs, &root).await?;
        let files = if shared_with.is_some() {
            Vec::new()
        } else {
            let owned: HashSet<&String> = owned.values().flatten().collect();
            let used = self.used_entries(&configs, &root).await?;
            entries.retain(|name, _| !owned.contains(name) && !used.contains(name));
            settled(entries, self.now())
        };
        Ok(Leftovers {
            path,
            torrents,
            files,
            shared_with,
        })
    }

    /// The entries of the folder each torrent keeps its files in, by torrent.
    async fn owned_entries(
        &self,
        config: &ClientConfig,
        root: &Path,
        statuses: &[DownloadStatus],
    ) -> Result<HashMap<String, HashSet<String>>, DownloadsError> {
        let adapter = adapter_for(config.client_type);
        let mut owned = HashMap::new();
        for status in statuses {
            let folder = resolved(&status.save_path);
            let mut names = HashSet::new();
            if let Some(name) = entry_of(root, &folder) {
                names.insert(name);
            } else if root.starts_with(&folder) {
                // Its files are in the folder itself. The status names only
                // the chosen ones; the client may have created others too.
                names.insert(status.name.clone());
                let files = adapter
                    .torrent_files(&self.adapter_config(config), &status.id)
                    .await?;
                names.extend(
                    files
                        .iter()
                        .filter_map(|file| entry_of(root, &folder.join(to_native(&file.path)))),
                );
            }
            owned.insert(status.id.clone(), names);
        }
        Ok(owned)
    }

    async fn leftover_torrents(
        &self,
        statuses: &[DownloadStatus],
        owned: &HashMap<String, HashSet<String>>,
        entries: &HashMap<String, Entry>,
    ) -> Result<Vec<LeftoverTorrent>, DownloadsError> {
        let rows = downloads::Entity::find()
            .filter(downloads::Column::DownloadClient.eq(BUILT_IN_NAME))
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::ClientRemovedAt.is_null())
            .filter(downloads::Column::RemovalRequestedAt.is_null())
            .all(self.db.conn())
            .await?;
        let by_id: HashMap<&str, &DownloadStatus> = statuses
            .iter()
            .map(|status| (status.id.as_str(), status))
            .collect();
        let candidates: Vec<(&downloads::Model, &DownloadStatus)> = rows
            .iter()
            // Some of its files still wait for the operator to match them.
            .filter(|row| row.match_status.as_deref() != Some("unresolved_files"))
            .filter_map(|row| {
                let status = by_id.get(row.download_client_id.as_deref()?)?;
                Some((row, *status))
            })
            .collect();
        let pair = |status: &DownloadStatus| (BUILT_IN_NAME.to_owned(), status.id.clone());
        let pairs: Vec<_> = candidates.iter().map(|(_, status)| pair(status)).collect();
        let in_library = self
            .library()
            .torrent_pairs_with_live_files(&pairs)
            .await
            .map_err(|error| DownloadsError::internal(error.to_string()))?;
        let mut torrents: Vec<LeftoverTorrent> = candidates
            .into_iter()
            .filter(|(_, status)| !in_library.contains(&pair(status)))
            .map(|(row, status)| {
                let on_disk = owned
                    .get(&status.id)
                    .into_iter()
                    .flatten()
                    .filter_map(|name| entries.get(name));
                let (size, reclaimable) = on_disk.fold((0, 0), |(size, reclaimable), entry| {
                    (size + entry.size, reclaimable + entry.reclaimable)
                });
                LeftoverTorrent {
                    id: row.id.0,
                    title: row.title.clone(),
                    size,
                    reclaimable,
                    must_seed: !crate::client_removal::terms_met(
                        row,
                        Some(status),
                        None,
                        self.now(),
                    ),
                }
            })
            .collect();
        torrents.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.title.cmp(&b.title)));
        Ok(torrents)
    }

    /// The library folders, declared and disabled ones included.
    async fn library_folders(&self) -> Result<Vec<String>, DownloadsError> {
        let Some(libraries) = self.library_paths.get() else {
            return Ok(Vec::new());
        };
        let stored = libraries.all_roots().await;
        let listed = libraries.list().await;
        Ok(stored
            .map_err(DownloadsError::internal)?
            .into_iter()
            .map(|(_, path)| path)
            .chain(
                listed
                    .map_err(DownloadsError::internal)?
                    .into_iter()
                    .map(|library| library.path),
            )
            .collect())
    }

    /// Folders Mydia writes its own data to.
    fn own_folders(&self) -> Vec<String> {
        let config = self.config.current();
        let state_dir = self
            .built_in
            .runtime()
            .map(|runtime| runtime.config.state_dir.clone());
        config
            .env_value("MYDIA_TRASH_DIR")
            .map(str::to_owned)
            .into_iter()
            .chain(state_dir)
            .chain([
                to_stored(&config.data_root()),
                to_stored(&mydia_config::generated_media_base()),
            ])
            .collect()
    }

    /// What else keeps files directly in the folder, or in one above it: a
    /// client's name or a folder. Nothing tells its files from leftovers.
    async fn shared_with(
        &self,
        configs: &[ClientConfig],
        root: &Path,
    ) -> Result<Option<String>, DownloadsError> {
        let covers = |path: &str| !path.is_empty() && root.starts_with(resolved(path));
        let client = configs
            .iter()
            .filter(|config| config.name != BUILT_IN_NAME)
            .find(|config| config.download_directory.as_deref().is_some_and(covers))
            .map(|config| config.name.clone());
        if client.is_some() {
            return Ok(client);
        }
        let library = self.library_folders().await?.into_iter();
        let own = self.own_folders().into_iter();
        Ok(library
            .filter(|path| covers(path))
            .chain(own.filter(|path| !path.is_empty() && root == resolved(path)))
            .next())
    }

    /// Entries that something other than the client uses: a library, Mydia's
    /// own data, another client's folder, and downloads not imported yet.
    async fn used_entries(
        &self,
        configs: &[ClientConfig],
        root: &Path,
    ) -> Result<HashSet<String>, DownloadsError> {
        let mut paths = self.library_folders().await?;
        paths.extend(self.own_folders());
        paths.extend(
            configs
                .iter()
                .filter(|config| config.name != BUILT_IN_NAME)
                .filter_map(|config| config.download_directory.clone()),
        );
        let mut used = HashSet::new();
        for row in downloads::Entity::find()
            .filter(downloads::Column::ImportedAt.is_null())
            .all(self.db.conn())
            .await?
        {
            let metadata = crate::blacklist::download_metadata(&row);
            paths.extend(
                metadata
                    .get("save_path")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
            );
            paths.extend(row.import_reported_path);
            used.insert(row.title);
        }
        used.extend(
            paths
                .iter()
                .filter(|path| !path.is_empty())
                .filter_map(|path| entry_of(root, &resolved(path))),
        );
        Ok(used)
    }

    fn library(&self) -> Library {
        Library::new(self.db.clone(), self.clock.clone(), self.events.clone())
    }

    /// Deletes the chosen leftovers among those there are now.
    ///
    /// # Errors
    ///
    /// As [`Self::leftovers`]; nothing was deleted then.
    pub async fn delete_leftovers(
        &self,
        chosen: &DeleteLeftovers,
    ) -> Result<DeletedLeftovers, DownloadsError> {
        let leftovers = self.leftovers().await?;
        let mut deleted = DeletedLeftovers::default();
        let root = to_native(&leftovers.path);
        for file in leftovers.files {
            if !chosen.files.contains(&file.name) {
                continue;
            }
            let path = root.join(&file.name);
            match blocking(move || delete_entry(&path)).await {
                Ok(()) => {
                    tracing::info!(name = %file.name, "Deleted a leftover download");
                    deleted.files += 1;
                }
                Err(error) => {
                    tracing::warn!(name = %file.name, %error, "Could not delete a leftover download");
                    deleted.failed.push(file.name);
                }
            }
        }
        for torrent in leftovers.torrents {
            if !chosen.torrents.contains(&torrent.id) {
                continue;
            }
            match self
                .request_removal(torrent.id, RemovalKind::Clear, true)
                .await
            {
                Ok(RemovalOutcome::Requested(_) | RemovalOutcome::AlreadyPending) => {
                    deleted.torrents += 1;
                }
                Err(error) => {
                    tracing::warn!(id = %torrent.id, %error, "Could not remove a leftover torrent");
                    deleted.failed.push(torrent.title);
                }
            }
        }
        Ok(deleted)
    }
}

/// The entries that hold anything and that nothing wrote to lately, largest
/// first.
fn settled(entries: HashMap<String, Entry>, now: DateTime<Utc>) -> Vec<LeftoverFile> {
    let before = now - SETTLED_AFTER;
    let mut files: Vec<LeftoverFile> = entries
        .into_iter()
        .filter(|(_, entry)| {
            entry.size > 0
                && entry
                    .modified
                    .is_some_and(|modified| DateTime::<Utc>::from(modified) <= before)
        })
        .map(|(name, entry)| LeftoverFile {
            name,
            folder: entry.folder,
            size: entry.size,
            reclaimable: entry.reclaimable,
        })
        .collect();
    files.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
    files
}
