//! Filesystem blackhole adapter (`Mydia.Downloads.Client.Blackhole`).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use super::{AdapterConfig, ClientError, DownloadClient, http, torrent_hash};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Blackhole;

fn folder_paths(config: &AdapterConfig) -> Result<(String, String), ClientError> {
    let watch = config
        .setting_str("watch_folder")
        .ok_or_else(|| ClientError::invalid_config("Watch folder is required"))?
        .to_owned();
    let completed = config
        .setting_str("completed_folder")
        .ok_or_else(|| ClientError::invalid_config("Completed folder is required"))?
        .to_owned();
    Ok((watch, completed))
}

fn validate_folder(path: &str, write: bool) -> Result<(), ClientError> {
    let metadata = std::fs::metadata(path)
        .map_err(|_| ClientError::invalid_config(format!("Folder does not exist: {path}")))?;
    if !metadata.is_dir() {
        return Err(ClientError::invalid_config(format!(
            "Path is not a directory: {path}"
        )));
    }
    if write && metadata.permissions().readonly() {
        return Err(ClientError::invalid_config(format!(
            "Folder is not writable: {path}"
        )));
    }
    Ok(())
}

fn use_category_subfolders(config: &AdapterConfig) -> bool {
    match config.connection_settings.get("use_category_subfolders") {
        Some(serde_json::Value::Bool(v)) => *v,
        Some(serde_json::Value::String(v)) => v == "true",
        _ => false,
    }
}

fn watch_dirs(config: &AdapterConfig, watch_folder: &str) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from(watch_folder)];
    if use_category_subfolders(config)
        && let Ok(entries) = std::fs::read_dir(watch_folder)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    dirs
}

fn find_torrent_file(dirs: &[PathBuf], hash: &str) -> Option<PathBuf> {
    let upper = hash.to_uppercase();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_uppercase();
            let path = entry.path();
            if name.starts_with(&upper) && (name.ends_with(".TORRENT") || name.ends_with(".MAGNET"))
            {
                return Some(path);
            }
        }
    }
    None
}

fn find_completed_download(completed_folder: &str, hash: &str) -> Option<PathBuf> {
    let upper = hash.to_uppercase();
    let entries = std::fs::read_dir(completed_folder).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && entry
                .file_name()
                .to_string_lossy()
                .to_ascii_uppercase()
                .contains(&upper)
        {
            return Some(path);
        }
    }
    None
}

fn system_time_to_utc(time: SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(time)
}

fn folder_size(path: &Path) -> i64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0i64;
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(metadata) = entry.metadata() {
            if metadata.is_dir() {
                total += folder_size(&path);
            } else if metadata.is_file() {
                total += i64::try_from(metadata.len()).unwrap_or(0);
            }
        }
    }
    total
}

fn build_pending_status(hash: &str, file_path: &Path) -> DownloadStatus {
    let added_at = std::fs::metadata(file_path)
        .and_then(|metadata| metadata.created().or_else(|_| metadata.modified()))
        .ok()
        .map(system_time_to_utc);
    let name = file_path.file_stem().map_or_else(
        || hash.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let mut status = DownloadStatus::new(hash.to_owned(), name, DownloadState::Downloading);
    status.save_path = file_path.to_string_lossy().into_owned();
    status.added_at = added_at;
    status
}

fn build_completed_status(id: &str, folder_path: &Path) -> DownloadStatus {
    let size = folder_size(folder_path);
    let (added_at, completed_at) =
        std::fs::metadata(folder_path).map_or((None, None), |metadata| {
            (
                metadata.created().ok().map(system_time_to_utc),
                metadata.modified().ok().map(system_time_to_utc),
            )
        });
    let name = folder_path
        .file_name()
        .map_or_else(|| id.to_owned(), |name| name.to_string_lossy().into_owned());
    let mut status = DownloadStatus::new(id.to_owned(), name, DownloadState::Completed);
    status.progress = 100.0;
    status.downloaded = size;
    status.size = size;
    status.save_path = folder_path.to_string_lossy().into_owned();
    status.added_at = added_at;
    status.completed_at = completed_at;
    status
}

fn apply_filters(statuses: Vec<DownloadStatus>, opts: &ListOptions) -> Vec<DownloadStatus> {
    let filtered = super::helpers::filter_statuses(statuses, opts.filter.as_deref());
    match opts.category.as_deref() {
        Some(category) if !category.is_empty() => filtered
            .into_iter()
            .filter(|status| status.save_path.contains(&format!("/{category}/")))
            .collect(),
        _ => filtered,
    }
}

#[async_trait]
impl DownloadClient for Blackhole {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let (watch, completed) = folder_paths(config)?;
        validate_folder(&watch, true)?;
        validate_folder(&completed, false)?;
        Ok(ClientInfo::new("1.0.0").with_api_version("filesystem"))
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        let (watch_folder, _) = folder_paths(config)?;
        let (bytes, hash) = match input {
            TorrentInput::File(bytes) => {
                let hash = torrent_hash::extract_file(&bytes, false)?;
                (bytes, hash)
            }
            TorrentInput::Magnet(magnet) => {
                let hash = torrent_hash::extract_magnet(&magnet, false)?;
                (magnet.into_bytes(), hash)
            }
            TorrentInput::Url(url) => {
                let reply = http::send_with(
                    &config.indexer_net()?,
                    http::request(mydia_net::Method::Get, url),
                )
                .await?;
                if reply.status != 200 {
                    return Err(ClientError::api_error(format!(
                        "Failed to download torrent: HTTP {}",
                        reply.status
                    )));
                }
                let hash = torrent_hash::extract_file(&reply.body, false)?;
                (reply.body, hash)
            }
        };
        let target_folder = if use_category_subfolders(config)
            && let Some(category) = opts.category.as_deref().filter(|v| !v.is_empty())
        {
            PathBuf::from(&watch_folder).join(category)
        } else {
            PathBuf::from(&watch_folder)
        };
        std::fs::create_dir_all(&target_folder)
            .map_err(|err| ClientError::api_error(format!("Failed to create folder: {err}")))?;
        let is_magnet = bytes.windows(8).any(|window| window == b"magnet:?");
        let extension = if is_magnet { ".magnet" } else { ".torrent" };
        let path = target_folder.join(format!("{hash}{extension}"));
        std::fs::write(&path, &bytes).map_err(|err| {
            ClientError::api_error(format!("Failed to write torrent file: {err}"))
        })?;
        Ok(hash)
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let (watch_folder, completed_folder) = folder_paths(config)?;
        if let Some(path) = find_completed_download(&completed_folder, client_id) {
            return Ok(build_completed_status(client_id, &path));
        }
        if let Some(path) = find_torrent_file(&watch_dirs(config, &watch_folder), client_id) {
            return Ok(build_pending_status(client_id, &path));
        }
        Err(ClientError::not_found("Torrent not found"))
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let (watch_folder, completed_folder) = folder_paths(config)?;
        let mut statuses = Vec::new();
        for dir in watch_dirs(config, &watch_folder) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".torrent") || name.ends_with(".magnet") {
                    let path = entry.path();
                    let hash = Path::new(&name)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    statuses.push(build_pending_status(&hash, &path));
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(&completed_folder) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let id = entry.file_name().to_string_lossy().into_owned();
                    statuses.push(build_completed_status(&id, &path));
                }
            }
        }
        Ok(apply_filters(statuses, opts))
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        let (watch_folder, completed_folder) = folder_paths(config)?;
        if let Some(path) = find_torrent_file(&watch_dirs(config, &watch_folder), client_id) {
            let _ = std::fs::remove_file(path);
        }
        if opts.delete_files
            && let Some(path) = find_completed_download(&completed_folder, client_id)
        {
            if path.is_dir() {
                let _ = std::fs::remove_dir_all(path);
            } else {
                let _ = std::fs::remove_file(path);
            }
        }
        Ok(())
    }

    async fn pause_torrent(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<(), ClientError> {
        Err(ClientError::api_error(
            "Pause not supported for blackhole clients",
        ))
    }

    async fn resume_torrent(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<(), ClientError> {
        Err(ClientError::api_error(
            "Resume not supported for blackhole clients",
        ))
    }
}
