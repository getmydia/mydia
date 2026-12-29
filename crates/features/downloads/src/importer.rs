//! `DownloadImporter`: the `downloads` slice's implementation of the library's
//! import hooks (`Mydia.Jobs.MediaImport`/`MediaRematch` download row updates
//! and client file discovery).

use std::path::Path;

use async_trait::async_trait;
use chrono::TimeDelta;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::Library;
use mydia_library::hooks::{
    DownloadImportComplete, DownloadImportFailure, DownloadImporter, DownloadRecord,
    DownloadSourceFile,
};
use sea_orm::{DatabaseTransaction, EntityTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::grab::MISSING_EPISODES;
use crate::model::{ClientConfig, ClientType};
use crate::path_mapping::suggestion_attrs;
use crate::service::Downloads;

/// Exponential backoff schedule in seconds (`MediaImport.Failure.@backoff_schedule`).
const BACKOFF_SCHEDULE: [i64; 7] = [60, 300, 900, 3600, 14_400, 43_200, 86_400];

fn calculate_backoff(attempt: i32) -> i64 {
    let index = usize::try_from(attempt.saturating_sub(1)).unwrap_or(usize::MAX);
    BACKOFF_SCHEDULE
        .get(index)
        .copied()
        .unwrap_or(BACKOFF_SCHEDULE[BACKOFF_SCHEDULE.len() - 1])
}

#[derive(Debug, Clone)]
pub(crate) struct SourceEntry {
    pub(crate) path: String,
    pub(crate) size: Option<i64>,
}

#[derive(Debug)]
enum PathError {
    NotFound(String),
    NotAccessible(String),
    MappingMismatch(String),
}

impl PathError {
    fn encode(&self) -> String {
        match self {
            PathError::NotFound(path) => format!("path_not_found:{path}"),
            PathError::NotAccessible(path) => format!("path_not_accessible:{path}"),
            PathError::MappingMismatch(path) => format!("path_mapping_mismatch:{path}"),
        }
    }
}

fn eacces(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied
}

fn entry_if_exists(path: &str) -> Vec<SourceEntry> {
    let p = Path::new(path);
    let Ok(meta) = std::fs::metadata(p) else {
        return Vec::new();
    };
    if meta.is_dir() {
        list_files_recursive(p)
    } else if meta.is_file() {
        vec![SourceEntry {
            path: path.to_owned(),
            size: i64::try_from(meta.len()).ok(),
        }]
    } else {
        Vec::new()
    }
}

pub(crate) fn list_files_recursive(dir: &Path) -> Vec<SourceEntry> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    let mut paths: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            out.extend(list_files_recursive(&path));
        } else if meta.is_file() {
            out.push(SourceEntry {
                path: mydia_core::paths::to_stored(&path),
                size: i64::try_from(meta.len()).ok(),
            });
        }
    }
    out
}

fn list_files_in_path(path: &str) -> Result<Vec<SourceEntry>, PathError> {
    let p = Path::new(path);
    let parent = p.parent().unwrap_or(Path::new(""));
    match std::fs::metadata(p) {
        Ok(meta) => {
            if meta.is_dir() {
                return Ok(list_files_recursive(p));
            }
            if meta.is_file() {
                return Ok(vec![SourceEntry {
                    path: path.to_owned(),
                    size: i64::try_from(meta.len()).ok(),
                }]);
            }
            return Ok(Vec::new());
        }
        Err(err) if eacces(&err) => return Err(PathError::NotAccessible(path.to_owned())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(PathError::NotAccessible(path.to_owned())),
    }
    match std::fs::metadata(parent) {
        Err(err) if eacces(&err) => Err(PathError::NotAccessible(path.to_owned())),
        Ok(_) => Err(PathError::NotFound(path.to_owned())),
        Err(_) => Err(PathError::MappingMismatch(path.to_owned())),
    }
}

fn expanded(path: &str) -> String {
    let stored = mydia_core::paths::to_stored(Path::new(path));
    mydia_core::paths::expand(&stored).unwrap_or(stored)
}

fn shared_download_root(save_path: &str, download_root: Option<&str>) -> bool {
    let Some(root) = download_root.filter(|r| !r.is_empty()) else {
        return false;
    };
    if save_path.is_empty() || root.is_empty() {
        return false;
    }
    expanded(save_path) == expanded(root)
}

/// How a failed query reaches the import job, which retries it. Taking it for
/// an absent setting would end the import as "client removed", or look for the
/// files at an unmapped path.
fn database_error(error: &DownloadsError) -> String {
    tracing::error!(%error, "Could not read download settings for an import");
    "database_error".to_owned()
}

fn source_files(entries: Vec<SourceEntry>) -> Vec<DownloadSourceFile> {
    entries
        .into_iter()
        .map(|entry| DownloadSourceFile {
            path: entry.path,
            size: entry.size,
        })
        .collect()
}

/// The files under `path`, which this process sees as is.
async fn list_local(path: String) -> Result<Vec<DownloadSourceFile>, String> {
    let entries = tokio::task::spawn_blocking(move || list_files_in_path(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.encode())?;
    if entries.is_empty() {
        return Err("no_files".into());
    }
    Ok(source_files(entries))
}

impl Downloads {
    /// Whether `path`, as the client reports it, is `root`, the folder every
    /// download of that client shares: as reported or once mapped.
    pub(crate) async fn is_download_root(
        &self,
        path: &str,
        root: Option<&str>,
    ) -> Result<bool, DownloadsError> {
        let Some(root) = root.filter(|root| !root.is_empty()) else {
            return Ok(false);
        };
        Ok(shared_download_root(path, Some(root))
            || shared_download_root(
                &self.rewrite_path(path).await?,
                Some(&self.rewrite_path(root).await?),
            ))
    }
}

#[derive(Clone)]
pub struct DownloadsImporter {
    downloads: Downloads,
}

impl DownloadsImporter {
    pub fn new(downloads: Downloads) -> Self {
        Self { downloads }
    }

    async fn client_config(&self, name: Option<&str>) -> Result<Option<ClientConfig>, String> {
        let Some(name) = name else {
            return Ok(None);
        };
        let configs = self
            .downloads
            .list_client_configs()
            .await
            .map_err(|error| database_error(&error))?;
        Ok(configs.into_iter().find(|c| c.name == name))
    }

    async fn rewrite(&self, path: &str) -> Result<String, String> {
        let mapped = self
            .downloads
            .rewrite_path(path)
            .await
            .map_err(|error| database_error(&error))?;
        if mapped != path {
            tracing::info!(reported_path = path, mapped_path = %mapped, "Applied path mapping");
        }
        Ok(mapped)
    }

    /// Refuses the client's shared folder before anything under it is listed:
    /// it holds every other download too.
    async fn refuse_download_root(&self, path: &str, client: &ClientConfig) -> Result<(), String> {
        let root = client.download_directory.as_deref();
        if self
            .downloads
            .is_download_root(path, root)
            .await
            .map_err(|error| database_error(&error))?
        {
            return Err(format!("save_path_is_download_root:{path}"));
        }
        Ok(())
    }

    /// The files the client names as this download's content.
    async fn list_named_files(
        &self,
        download: &DownloadRecord,
        client: &ClientConfig,
        named: &[String],
    ) -> Result<Vec<DownloadSourceFile>, String> {
        let mut mapped = Vec::with_capacity(named.len());
        for path in named {
            self.refuse_download_root(path, client).await?;
            mapped.push(self.rewrite(path).await?);
        }
        let entries = tokio::task::spawn_blocking(move || {
            mapped
                .iter()
                .flat_map(|path| entry_if_exists(path))
                .collect::<Vec<SourceEntry>>()
        })
        .await
        .map_err(|e| e.to_string())?;
        if entries.is_empty() {
            tracing::warn!(
                download_id = %download.id,
                listed_count = named.len(),
                "Torrent file list resolved to no existing paths"
            );
            return Err(format!("scoped_files_missing:{}", named.len()));
        }
        Ok(source_files(entries))
    }

    async fn fallback_save_path(
        &self,
        download: &DownloadRecord,
        save_path: Option<&str>,
        client: &ClientConfig,
    ) -> Result<Vec<DownloadSourceFile>, String> {
        let Some(save_path) = save_path.filter(|p| !p.is_empty()) else {
            return Err("client_error".into());
        };
        self.refuse_download_root(save_path, client).await?;
        let files = list_local(self.rewrite(save_path).await?).await?;
        tracing::info!(
            download_id = %download.id,
            save_path,
            file_count = files.len(),
            "Found files via save_path fallback"
        );
        Ok(files)
    }
}

impl DownloadsImporter {
    /// Why there is no local copy of a download fetched from a seedbox: the
    /// fetch is still to finish, or it gave up (as `apply_remote_fetch` reads
    /// the row).
    async fn missing_copy(&self, download_id: Uuid) -> Result<&'static str, String> {
        let row = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|_| "database_error")?;
        let gave_up = row.is_some_and(|row| {
            row.import_failed_at.is_some() && row.import_next_retry_at.is_none()
        });
        Ok(if gave_up {
            "remote_fetch_failed"
        } else {
            "remote_fetch_pending"
        })
    }

    /// The metadata to store with an import, noting the episodes the download
    /// was grabbed for that still have no file: the release did not have them,
    /// so a search need not grab it for them again (`refuse_settled_release`).
    /// `None` leaves the row's metadata as it is. When the files cannot be
    /// looked up, `metadata` comes back unchanged with any earlier note.
    async fn with_missing_episodes(
        &self,
        row: &downloads::Model,
        metadata: Option<Value>,
    ) -> Option<Value> {
        let current = crate::blacklist::download_metadata(row);
        let targets = crate::grab::grabbed_episodes(row, &current);
        let library = Library::new(
            self.downloads.db.clone(),
            self.downloads.clock.clone(),
            self.downloads.events.clone(),
        );
        let missing = match library.episodes_without_file(&targets).await {
            Ok(missing) => missing,
            Err(error) => {
                tracing::warn!(download_id = %row.id.0, %error, "Could not note the episodes a download did not have");
                return metadata;
            }
        };
        if missing.is_empty() && current.get(MISSING_EPISODES).is_none() {
            return metadata;
        }
        let mut metadata = metadata.unwrap_or(current);
        let object = metadata.as_object_mut()?;
        if missing.is_empty() {
            object.remove(MISSING_EPISODES);
        } else {
            object.insert(MISSING_EPISODES.to_owned(), json!(missing));
        }
        Some(metadata)
    }
}

#[async_trait]
impl DownloadImporter for DownloadsImporter {
    async fn get_download(&self, download_id: Uuid) -> Result<Option<DownloadRecord>, String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let config = self.client_config(row.download_client.as_deref()).await?;
        let metadata = row
            .metadata
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        Ok(Some(DownloadRecord {
            id: row.id.0,
            media_item_id: row.media_item_id.map(|u| u.0),
            episode_id: row.episode_id.map(|u| u.0),
            library_path_id: row.library_path_id.map(|u| u.0),
            title: row.title,
            download_client: row.download_client,
            download_client_id: row.download_client_id,
            completed_at: row.completed_at.map(UtcSeconds::get),
            imported_at: row.imported_at.map(UtcSeconds::get),
            removal_requested_at: row.removal_requested_at.map(UtcSeconds::get),
            match_status: row.match_status,
            metadata,
            path_mapping_remote_prefix: row.path_mapping_remote_prefix,
            path_mapping_local_prefix: row.path_mapping_local_prefix,
            download_directory: config.as_ref().and_then(|c| c.download_directory.clone()),
            job_folder_client: config.as_ref().is_some_and(|c| c.client_type.job_folder()),
        }))
    }

    async fn list_download_files(
        &self,
        download: &DownloadRecord,
        save_path: Option<&str>,
    ) -> Result<Vec<DownloadSourceFile>, String> {
        let (Some(client_name), Some(client_id)) = (
            download.download_client.as_deref(),
            download.download_client_id.as_deref(),
        ) else {
            return Err("no_client".into());
        };
        let Some(config) = self.client_config(Some(client_name)).await? else {
            return Err("no_client".into());
        };
        if crate::seedbox::fetches_remotely(&config) {
            // The client names paths on the seedbox; the files to import are
            // the copy on this host, once there is one.
            return match crate::seedbox::fetched_path(download.metadata.as_ref(), download.id) {
                Some(path) => list_local(path).await,
                None => Err(self.missing_copy(download.id).await?.into()),
            };
        }
        let record_save_path = download
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("save_path"))
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty());
        let fallback_path = save_path.or(record_save_path);
        let status = match self.downloads.client_status(&config, client_id).await {
            Ok(status) => status,
            Err(error) => {
                tracing::warn!(
                    download_id = %download.id,
                    %error,
                    "Client query failed, trying save_path fallback"
                );
                return self
                    .fallback_save_path(download, fallback_path, &config)
                    .await;
            }
        };
        if let Some(named) = status.files.as_deref().filter(|files| !files.is_empty()) {
            return self.list_named_files(download, &config, named).await;
        }
        if config.client_type == ClientType::Qbittorrent {
            // No content path of its own: `save_path` is the folder it shares
            // with other torrents, and the file names could not be read.
            tracing::warn!(download_id = %download.id, "qBittorrent named no files for a torrent");
            return Err("client_error".into());
        }
        if status.save_path.is_empty() {
            tracing::warn!(download_id = %download.id, "No save_path in client status");
            return self
                .fallback_save_path(download, fallback_path, &config)
                .await;
        }
        self.refuse_download_root(&status.save_path, &config)
            .await?;
        let mapped = self.rewrite(&status.save_path).await?;
        match list_local(mapped).await {
            Err(error) if error != "no_files" => {
                tracing::warn!(
                    download_id = %download.id,
                    %error,
                    "Client status path listing failed, trying save_path fallback"
                );
                self.fallback_save_path(download, fallback_path, &config)
                    .await
            }
            listed => listed,
        }
    }

    async fn consumes_source(&self, download: &DownloadRecord) -> Result<bool, String> {
        let config = self
            .client_config(download.download_client.as_deref())
            .await?;
        Ok(config.is_some_and(|config| config.client_type.non_seeding()))
    }

    async fn record_import_success(
        &self,
        download_id: Uuid,
        update: DownloadImportComplete,
    ) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let had_failure = row.import_failed_at.is_some();
        let imported_at = UtcSeconds::new(update.imported_at);
        let match_status = update.match_status;
        let metadata = self
            .with_missing_episodes(&row, update.metadata)
            .await
            .map(|m| m.to_string());
        let clear_retry = update.clear_retry && had_failure;
        let updated = self
            .downloads
            .update_download(row, |active| {
                active.imported_at = Set(Some(imported_at));
                active.match_status = Set(match_status);
                if let Some(metadata) = metadata {
                    active.metadata = Set(Some(metadata));
                }
                if clear_retry {
                    active.import_retry_count = Set(Some(0));
                    active.import_last_error = Set(None);
                    active.import_next_retry_at = Set(None);
                    active.import_failed_at = Set(None);
                }
            })
            .await
            .map_err(|e| e.to_string())?;
        self.downloads
            .events
            .publish(crate::events::DownloadImported::from_row(
                &updated, "imported",
            ));
        Ok(())
    }

    async fn record_import_failure(
        &self,
        download_id: Uuid,
        failure: DownloadImportFailure,
    ) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            tracing::info!(
                download_id = %download_id,
                "Skipping retry-metadata update: download row no longer exists"
            );
            return Ok(());
        };
        let now = self.downloads.now();
        let next_retry_at = if failure.terminal {
            None
        } else {
            let seconds = calculate_backoff(failure.attempt);
            Some(UtcSeconds::new(now + TimeDelta::seconds(seconds)))
        };
        let failed_at = row.import_failed_at.unwrap_or_else(|| UtcSeconds::new(now));
        let suggestion = match (
            failure.failure_reason.as_deref(),
            failure.reported_path.as_deref(),
        ) {
            (Some("path_mapping_mismatch"), Some(path)) => {
                let path = path.to_owned();
                let roots = self.downloads.suggestion_roots().await;
                let searched = now;
                Some(
                    tokio::task::spawn_blocking(move || suggestion_attrs(&path, &roots, searched))
                        .await
                        .map_err(|e| e.to_string())?,
                )
            }
            _ => None,
        };
        let (remote_prefix, local_prefix, searched_at) = match suggestion {
            Some(attrs) => (
                attrs.remote_prefix,
                attrs.local_prefix,
                Some(UtcSeconds::new(attrs.searched_at)),
            ),
            None => (None, None, None),
        };
        let message = failure.message;
        let failure_reason = failure.failure_reason;
        let reported_path = failure.reported_path;
        self.downloads
            .update_download(row, |active| {
                active.import_retry_count = Set(Some(failure.attempt));
                active.import_last_error = Set(Some(message));
                active.import_failure_reason = Set(failure_reason);
                active.import_reported_path = Set(reported_path);
                active.import_next_retry_at = Set(next_retry_at);
                active.import_failed_at = Set(Some(failed_at));
                active.path_mapping_remote_prefix = Set(remote_prefix);
                active.path_mapping_local_prefix = Set(local_prefix);
                active.path_mapping_searched_at = Set(searched_at);
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn update_download_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let metadata = metadata.to_string();
        self.downloads
            .update_download(row, |active| {
                active.metadata = Set(Some(metadata));
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn set_unresolved_files(&self, download_id: Uuid, metadata: Value) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let metadata = metadata.to_string();
        self.downloads
            .update_download(row, |active| {
                active.match_status = Set(Some("unresolved_files".to_owned()));
                active.metadata = Set(Some(metadata));
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn map_path(&self, path: &str) -> Result<String, String> {
        self.rewrite(path).await
    }

    async fn remove_from_client(&self, download: &DownloadRecord) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download.id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let result = self
            .downloads
            .maybe_remove_after_import(&row)
            .await
            .map_err(|e| e.to_string())?;
        match result {
            crate::client_removal::RemovalResult::Removed => {
                tracing::info!(download_id = %download.id, "Removed download from client after import");
            }
            crate::client_removal::RemovalResult::Deferred
            | crate::client_removal::RemovalResult::StillSeeding => {
                tracing::info!(
                    download_id = %download.id,
                    "Keeping download in client until seeding finishes"
                );
            }
            crate::client_removal::RemovalResult::Skipped => {
                tracing::info!(
                    download_id = %download.id,
                    "Keeping download in client (remove_completed disabled)"
                );
            }
        }
        Ok(())
    }

    async fn update_rematch_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        self.update_download_metadata(download_id, metadata).await
    }

    async fn update_rematch_metadata_in(
        &self,
        txn: &DatabaseTransaction,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        let Some(row) = downloads::Entity::find_by_id(DbUuid(download_id))
            .one(txn)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let metadata = metadata.to_string();
        self.downloads
            .update_download_in(txn, row, |active| {
                // The file is at its new title, so an earlier attempt's
                // failure no longer describes the download.
                crate::import_jobs::clear_import_failure(active);
                active.metadata = Set(Some(metadata));
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn record_rematch_failure(&self, download_id: Uuid, error: &str) -> Result<(), String> {
        let Some(row) = self
            .downloads
            .get_download(download_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let now = UtcSeconds::new(self.downloads.now());
        let error = error.to_owned();
        self.downloads
            .update_download(row, |active| {
                active.import_failed_at = Set(Some(now));
                active.import_last_error = Set(Some(error));
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    async fn broadcast_download_update(&self, download_id: Uuid) -> Result<(), String> {
        self.downloads
            .broadcast_download_update(download_id)
            .await
            .map_err(|e| e.to_string())
    }
}
