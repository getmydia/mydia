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
    /// Its tracker still asks for seeding, or may: its rules are unknown and
    /// the torrent is not known to be public.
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

/// A file's identity and how many links it has; one where that is not known.
#[cfg(unix)]
fn links(metadata: &std::fs::Metadata) -> ((u64, u64), u64) {
    use std::os::unix::fs::MetadataExt as _;
    ((metadata.dev(), metadata.ino()), metadata.nlink())
}

#[cfg(not(unix))]
fn links(_metadata: &std::fs::Metadata) -> ((u64, u64), u64) {
    ((0, 0), 1)
}

/// The hardlinked files among those measured: length, links, and links seen.
#[derive(Default)]
struct Hardlinks(HashMap<(u64, u64), (u64, u64, u64)>);

impl Hardlinks {
    /// The bytes that deleting everything measured frees: those of the files
    /// with no link anywhere else.
    fn reclaimable(&self) -> u64 {
        self.0
            .values()
            .filter(|(_, links, seen)| seen >= links)
            .map(|(length, ..)| length)
            .sum()
    }
}

/// Adds up `paths` without following links, each file once.
fn measure<'a>(paths: impl IntoIterator<Item = &'a Path>) -> std::io::Result<Entry> {
    let mut total = Entry {
        folder: false,
        size: 0,
        reclaimable: 0,
        modified: None,
    };
    let mut hardlinks = Hardlinks::default();
    for path in paths {
        total.folder = add(path, &mut total, &mut hardlinks)?;
    }
    total.reclaimable += hardlinks.reclaimable();
    Ok(total)
}

/// Whether `path` is a folder.
fn add(path: &Path, total: &mut Entry, hardlinks: &mut Hardlinks) -> std::io::Result<bool> {
    let metadata = std::fs::symlink_metadata(path)?;
    total.modified = total.modified.max(metadata.modified().ok());
    if metadata.is_dir() {
        for child in std::fs::read_dir(path)? {
            add(&child?.path(), total, hardlinks)?;
        }
        return Ok(true);
    }
    if metadata.is_file() {
        let length = metadata.len();
        let (id, count) = links(&metadata);
        if count > 1 {
            let link = hardlinks.0.entry(id).or_insert((length, count, 0));
            if link.2 == 0 {
                total.size += length;
            }
            link.2 += 1;
        } else {
            total.size += length;
            total.reclaimable += length;
        }
    }
    Ok(false)
}

/// Adds up a torrent's own files; ones that are gone count nothing.
fn measure_torrent(status: &DownloadStatus) -> std::io::Result<Entry> {
    let files: Vec<PathBuf> = status
        .files
        .iter()
        .flatten()
        .map(|file| to_native(file))
        .filter(|file| file.exists())
        .collect();
    measure(files.iter().map(PathBuf::as_path))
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
        match measure([child.path().as_path()]) {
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
        let entries = {
            let root = root.clone();
            blocking(move || read_entries(&root)).await?
        };
        let statuses = adapter_for(config.client_type)
            .list_torrents(&self.adapter_config(config), &ListOptions::default())
            .await?;
        let torrents = self.leftover_torrents(config, &statuses).await?;

        let shared_with = self.shared_with(&configs, &root).await?;
        let files = if shared_with.is_some() {
            Vec::new()
        } else {
            self.leftover_files(&configs, config, &root, &statuses, entries)
                .await?
        };
        Ok(Leftovers {
            path,
            torrents,
            files,
            shared_with,
        })
    }

    /// The `entries` that neither a torrent nor anything else uses.
    async fn leftover_files(
        &self,
        configs: &[ClientConfig],
        config: &ClientConfig,
        root: &Path,
        statuses: &[DownloadStatus],
        mut entries: HashMap<String, Entry>,
    ) -> Result<Vec<LeftoverFile>, DownloadsError> {
        let owned = self.owned_entries(config, root, statuses).await?;
        let used = self.used_entries(configs, root).await?;
        entries.retain(|name, _| !owned.contains(name) && !used.contains(name));
        Ok(settled(entries, self.now()))
    }

    /// Whether `name` is still a leftover file: a torrent added since the
    /// listing may have started to use it.
    async fn still_left(&self, root: &Path, name: &str) -> Result<bool, DownloadsError> {
        let configs = self.list_client_configs().await?;
        let Some(config) = configs.iter().find(|config| config.name == BUILT_IN_NAME) else {
            return Ok(false);
        };
        let path = root.join(name);
        let entry = blocking(move || measure([path.as_path()])).await?;
        let statuses = adapter_for(config.client_type)
            .list_torrents(&self.adapter_config(config), &ListOptions::default())
            .await?;
        let entries = HashMap::from([(name.to_owned(), entry)]);
        let left = self
            .leftover_files(&configs, config, root, &statuses, entries)
            .await?;
        Ok(!left.is_empty())
    }

    /// The entries of the folder that torrents keep files in.
    async fn owned_entries(
        &self,
        config: &ClientConfig,
        root: &Path,
        statuses: &[DownloadStatus],
    ) -> Result<HashSet<String>, DownloadsError> {
        let adapter = adapter_for(config.client_type);
        let mut names = HashSet::new();
        for status in statuses {
            let folder = resolved(&status.save_path);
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
        }
        Ok(names)
    }

    async fn leftover_torrents(
        &self,
        config: &ClientConfig,
        statuses: &[DownloadStatus],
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
        let mut torrents = Vec::new();
        for (row, status) in candidates {
            if in_library.contains(&pair(status)) {
                continue;
            }
            let files = status.clone();
            let on_disk = blocking(move || measure_torrent(&files)).await?;
            let may_go = crate::client_removal::terms_met(row, Some(status), None, self.now())
                && self.tracker_rules_known(row, config).await;
            torrents.push(LeftoverTorrent {
                id: row.id.0,
                title: row.title.clone(),
                size: on_disk.size,
                reclaimable: on_disk.reclaimable,
                must_seed: !may_go,
            });
        }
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
        let root = resolved(&leftovers.path);
        for file in leftovers.files {
            if !chosen.files.contains(&file.name) {
                continue;
            }
            let path = root.join(&file.name);
            // Deleting the ones before it can take long.
            let left = match self.still_left(&root, &file.name).await {
                Ok(true) => blocking(move || delete_entry(&path)).await,
                Ok(false) => Err(DownloadsError::conflict("in_use")),
                Err(error) => Err(error),
            };
            match left {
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
