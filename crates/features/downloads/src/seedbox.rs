//! `Mydia.Downloads.Seedbox` + `Seedbox.Fetcher` + `Seedbox.Connection`:
//! intercepts a remote torrent client's completed/seeding torrents for configs
//! with `connection_settings["remote_fetch"]["enabled"]`, pulls the payload
//! from the seedbox over SFTP into the local download directory, and holds the
//! download at `queued` / `downloading` / `error` until the local copy is
//! ready. `Download.metadata["save_path"]` is set to the local path on
//! completion; `completed_at` is deliberately left nil for `DownloadMonitor`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mydia_db::types::{DbUuid, UtcMicros, UtcSeconds};
use russh::keys::PrivateKeyWithHashAlg;
use russh::keys::PublicKeyOrCertificate;
use russh_sftp::client::SftpSession;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};
use uuid::Uuid;

use crate::clients::adapter_for;
use crate::entities::downloads;
use crate::model::{ClientConfig, ClientType, DownloadState, DownloadStatus};
use crate::service::Downloads;

const MAX_RETRIES: u32 = 3;
const RETRY_DELAY_BASE_MS: u64 = 5_000;
const CHUNK_SIZE: usize = 1_048_576;
const DEFAULT_MAX_CONCURRENT_TRANSFERS: usize = 2;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// One remote path's kind, as `File.Stat` reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteEntry {
    File { size: u64 },
    Dir,
    Other,
}

/// A reader over one remote file.
#[async_trait]
pub trait RemoteReader: Send {
    async fn seek(&mut self, offset: u64) -> Result<(), String>;
    async fn read_chunk(&mut self, len: usize) -> Result<Option<Vec<u8>>, String>;
    async fn close(self: Box<Self>) -> Result<(), String>;
}

/// The SFTP operations the fetcher needs; the production implementation talks
/// to `SftpSession`, tests use an in-memory fake.
#[async_trait]
pub trait RemoteFs: Send + Sync {
    async fn metadata(&self, path: &str) -> Result<RemoteEntry, String>;
    async fn list_dir(&self, path: &str) -> Result<Vec<String>, String>;
    async fn open_read(&self, path: &str) -> Result<Box<dyn RemoteReader>, String>;
    async fn delete_file(&self, path: &str) -> Result<(), String>;
    async fn delete_dir(&self, path: &str) -> Result<(), String>;
}

/// Registry of running seedbox fetchers keyed by download id (Elixir's
/// `Registry` `{:seedbox_fetcher, download_id}` with `client_name` as value).
#[derive(Default)]
pub struct SeedboxState {
    running: Mutex<HashMap<Uuid, String>>,
}

struct RunningGuard {
    state: Arc<SeedboxState>,
    download_id: Uuid,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.state.release(self.download_id);
    }
}

impl SeedboxState {
    pub(crate) fn is_running(&self, download_id: Uuid) -> bool {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&download_id)
    }

    pub(crate) fn count_running(&self, client_name: &str) -> usize {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|name| name.as_str() == client_name)
            .count()
    }

    fn claim(self: &Arc<Self>, download_id: Uuid, client_name: &str) -> bool {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&download_id) {
            return false;
        }
        running.insert(download_id, client_name.to_owned());
        true
    }

    fn guard(self: &Arc<Self>, download_id: Uuid) -> RunningGuard {
        RunningGuard {
            state: Arc::clone(self),
            download_id,
        }
    }

    fn release(&self, download_id: Uuid) {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&download_id);
    }
}

fn remote_fetch_config(config: &ClientConfig) -> Option<Value> {
    let remote_fetch = config.connection_settings.get("remote_fetch")?;
    let enabled = remote_fetch.get("enabled")?;
    if enabled == &Value::Bool(true) || enabled.as_str() == Some("true") {
        Some(remote_fetch.clone())
    } else {
        None
    }
}

fn max_concurrent_transfers(remote_fetch: &Value) -> usize {
    match remote_fetch.get("max_concurrent_transfers") {
        None | Some(Value::Null) => DEFAULT_MAX_CONCURRENT_TRANSFERS,
        Some(value) => normalize_max_concurrent(value),
    }
}

fn normalize_max_concurrent(value: &Value) -> usize {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_i64().and_then(|v| u64::try_from(v).ok()))
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(DEFAULT_MAX_CONCURRENT_TRANSFERS),
        Value::String(text) => text
            .parse::<usize>()
            .unwrap_or(DEFAULT_MAX_CONCURRENT_TRANSFERS),
        _ => DEFAULT_MAX_CONCURRENT_TRANSFERS,
    }
}

fn delete_after_transfer(remote_fetch: &Value) -> bool {
    remote_fetch
        .get("delete_after_transfer")
        .is_some_and(|value| value == &Value::Bool(true) || value.as_str() == Some("true"))
}

/// `path`, as the client reports it, on the SFTP side.
fn strip_prefix(path: &str, remote_fetch: &Value) -> String {
    match remote_fetch
        .get("remote_path_prefix")
        .and_then(Value::as_str)
    {
        Some(prefix) if !prefix.is_empty() => path.strip_prefix(prefix).unwrap_or(path).to_owned(),
        _ => path.to_owned(),
    }
}

/// The torrent's own paths, as the client's status names them. `save_path` is
/// the torrent's folder or file for most clients, but the folder it shares
/// with other torrents for rTorrent and rqbit, which name its content in
/// `files`. Empty when the status does not say: always for qBittorrent, whose
/// `content_path` is a folder that torrents of the same name share.
fn own_paths(client_type: ClientType, status: &DownloadStatus) -> Vec<String> {
    match client_type {
        ClientType::Qbittorrent => Vec::new(),
        ClientType::Rtorrent | ClientType::Rqbit => status.files.clone().unwrap_or_default(),
        _ => vec![status.save_path.clone()],
    }
}

fn row_metadata(row: &downloads::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}))
}

/// Whether finished downloads of this client are fetched from its host.
pub(crate) fn fetches_remotely(config: &ClientConfig) -> bool {
    remote_fetch_config(config).is_some()
}

/// The local copy of a fetched download: a `save_path` that [`finalize`] wrote,
/// which ends in the download's id. Any other one is the client's own, stored
/// when a torrent was adopted, and says nothing about a copy on this host.
pub(crate) fn fetched_path(metadata: Option<&Value>, download_id: Uuid) -> Option<String> {
    metadata?
        .get("save_path")
        .and_then(Value::as_str)
        .filter(|path| {
            Path::new(path)
                .file_name()
                .is_some_and(|name| name.to_str() == Some(download_id.to_string().as_str()))
        })
        .map(str::to_owned)
}

impl Downloads {
    /// `Seedbox.maybe_apply_remote_fetch/3`: intercept completed/seeding
    /// torrents of a `remote_fetch` client. `None`/disabled configs and rows
    /// with no matching download are left untouched.
    pub(crate) fn apply_remote_fetch(
        &self,
        config: &ClientConfig,
        torrents: &mut HashMap<String, DownloadStatus>,
        rows: &[downloads::Model],
    ) {
        let Some(remote_fetch) = remote_fetch_config(config) else {
            return;
        };
        let client_name = config.name.clone();
        let download_directory = config.download_directory.clone();
        let rows_by_id: HashMap<&str, &downloads::Model> = rows
            .iter()
            .filter(|row| row.download_client.as_deref() == Some(config.name.as_str()))
            .filter_map(|row| {
                row.download_client_id
                    .as_deref()
                    .map(|client_id| (client_id, row))
            })
            .collect();
        let max_concurrent = max_concurrent_transfers(&remote_fetch);
        let torrents_snapshot: Vec<String> = torrents.keys().cloned().collect();
        for id in torrents_snapshot {
            let Some(row) = rows_by_id.get(id.as_str()).copied() else {
                continue;
            };
            let Some(status) = torrents.get_mut(&id) else {
                continue;
            };
            // A finished torrent stopped in the client is as complete as a
            // seeding one: the monitor would start its import.
            let finished = matches!(
                status.state,
                DownloadState::Completed | DownloadState::Seeding
            ) || (status.state == DownloadState::Paused && status.progress >= 100.0);
            if let Some(local_path) = fetched_path(Some(&row_metadata(row)), row.id.0) {
                status.save_path = local_path;
            } else if !finished {
                // Remote torrent still downloading/paused: keep its status.
            } else if row.import_failed_at.is_some() && row.import_next_retry_at.is_none() {
                // The fetch gave up. A failure with a retry ahead is an import
                // that waits for the copy.
                status.state = DownloadState::Error;
            } else if self.seedbox.is_running(row.id.0) {
                let bytes = row.bytes_pulled.unwrap_or(0);
                let progress = if status.size > 0 {
                    bytes as f64 / status.size as f64 * 100.0
                } else {
                    0.0
                };
                status.state = DownloadState::Downloading;
                status.downloaded = bytes;
                status.progress = progress;
            } else {
                if self.seedbox.count_running(&client_name) < max_concurrent
                    && self.seedbox.claim(row.id.0, &client_name)
                {
                    let state = FetchState {
                        download_id: row.id.0,
                        client: config.clone(),
                        client_id: id.clone(),
                        remote_fetch: remote_fetch.clone(),
                        shared_folder: status.save_path.clone(),
                        own_paths: own_paths(config.client_type, status),
                        download_directory: download_directory.clone(),
                        max_retries: MAX_RETRIES,
                        retry_delay_base_ms: RETRY_DELAY_BASE_MS,
                    };
                    let guard = self.seedbox.guard(row.id.0);
                    let downloads = self.clone();
                    tokio::spawn(async move {
                        let _guard = guard;
                        run_fetcher(&downloads, state).await;
                    });
                }
                status.state = DownloadState::Queued;
                status.progress = 0.0;
                status.downloaded = 0;
            }
        }
    }

    /// `Seedbox.Connection.open/1` probe for the admin page's Test button.
    pub async fn test_seedbox_connection(remote_fetch: &Value) -> Result<(), String> {
        let _remote = open_remote(remote_fetch).await?;
        Ok(())
    }
}

#[derive(Clone)]
struct FetchState {
    download_id: Uuid,
    client: ClientConfig,
    client_id: String,
    remote_fetch: Value,
    /// The client's `save_path`; what `own_paths` has below it keeps its
    /// layout in the local copy.
    shared_folder: String,
    /// See [`own_paths`].
    own_paths: Vec<String>,
    download_directory: Option<String>,
    max_retries: u32,
    retry_delay_base_ms: u64,
}

enum Attempt {
    Done,
    Deleted,
    Failed(String),
}

async fn run_fetcher(downloads: &Downloads, state: FetchState) {
    let mut retries_left = state.max_retries;
    loop {
        match run_attempt(downloads, &state).await {
            Attempt::Done | Attempt::Deleted => return,
            Attempt::Failed(reason) => {
                if retries_left > 0 {
                    tracing::warn!(
                        download_id = %state.download_id,
                        retries_left,
                        reason = %reason,
                        "Seedbox fetch attempt failed"
                    );
                    let retry_ms =
                        u64::from(state.max_retries - retries_left + 1) * state.retry_delay_base_ms;
                    tokio::time::sleep(Duration::from_millis(retry_ms)).await;
                    retries_left -= 1;
                    continue;
                }
                fail_download(downloads, state.download_id, &reason).await;
                return;
            }
        }
    }
}

async fn run_attempt(downloads: &Downloads, state: &FetchState) -> Attempt {
    let Some(download_directory) = state.download_directory.as_deref() else {
        return Attempt::Failed("missing download_directory".to_owned());
    };
    // The poll that started this may have read the row before an earlier fetch
    // recorded its copy, which is the import's now.
    match downloads.get_download(state.download_id).await {
        Ok(Some(row)) if fetched_path(Some(&row_metadata(&row)), row.id.0).is_some() => {
            return Attempt::Done;
        }
        Ok(Some(_)) => {}
        Ok(None) => return Attempt::Deleted,
        Err(error) => return Attempt::Failed(error.to_string()),
    }
    let remote = match open_remote(&state.remote_fetch).await {
        Ok(remote) => remote,
        Err(error) => return Attempt::Failed(error),
    };
    let paths = match source_paths(downloads, state).await {
        Ok(paths) => paths,
        Err(error) => return Attempt::Failed(error),
    };
    fetch(
        remote.as_ref(),
        state,
        &paths,
        downloads,
        download_directory,
    )
    .await
}

/// Copies `paths` and records where the copy is. The remote source goes last:
/// nothing would lead back to the copy if recording it failed after that.
async fn fetch(
    remote: &dyn RemoteFs,
    state: &FetchState,
    paths: &[String],
    downloads: &Downloads,
    download_directory: &str,
) -> Attempt {
    if let Err(error) = transfer_all(remote, state, paths, downloads).await {
        return Attempt::Failed(error);
    }
    let attempt = finalize(downloads, state, download_directory).await;
    if matches!(attempt, Attempt::Done) {
        maybe_delete_remote(remote, state, paths).await;
    }
    attempt
}

/// The remote paths to fetch, and to delete afterwards. When the status did not
/// name them the client is asked for the torrent's files; the folder it shares
/// with other torrents never stands in for them.
async fn source_paths(downloads: &Downloads, state: &FetchState) -> Result<Vec<String>, String> {
    let mut paths = state.own_paths.clone();
    if paths.is_empty() {
        paths = adapter_for(state.client.client_type)
            .selected_files(&downloads.adapter_config(&state.client), &state.client_id)
            .await
            .map_err(|error| format!("list_files_failed: {error}"))?;
    }
    if paths.is_empty() || paths.iter().any(String::is_empty) {
        return Err("client named no files".to_owned());
    }
    Ok(paths
        .iter()
        .map(|path| strip_prefix(path, &state.remote_fetch))
        .collect())
}

async fn finalize(downloads: &Downloads, state: &FetchState, download_directory: &str) -> Attempt {
    let Ok(Some(row)) = downloads.get_download(state.download_id).await else {
        return Attempt::Deleted;
    };
    let save_path = local_download_dir(download_directory, state.download_id)
        .to_string_lossy()
        .into_owned();
    let mut metadata = row_metadata(&row);
    if let Some(object) = metadata.as_object_mut() {
        object.insert("save_path".to_owned(), json!(save_path));
    } else {
        metadata = json!({"save_path": save_path});
    }
    let metadata_text = metadata.to_string();
    match downloads
        .update_download(row, |active| {
            active.metadata = sea_orm::Set(Some(metadata_text));
        })
        .await
    {
        Ok(_) => Attempt::Done,
        Err(error) => match downloads.get_download(state.download_id).await {
            Ok(None) => Attempt::Deleted,
            _ => Attempt::Failed(format!("finalize_failed: {error}")),
        },
    }
}

async fn fail_download(downloads: &Downloads, download_id: Uuid, reason: &str) {
    tracing::warn!(download_id = %download_id, reason, "Seedbox fetch failed");
    let Ok(Some(row)) = downloads.get_download(download_id).await else {
        return;
    };
    let now = UtcSeconds::new(downloads.now());
    let error = format!("seedbox_fetch_failed: {reason:?}");
    let _ = downloads
        .update_download(row, |active| {
            active.import_failed_at = sea_orm::Set(Some(now));
            active.import_last_error = sea_orm::Set(Some(error));
            active.import_next_retry_at = sea_orm::Set(None);
        })
        .await;
}

/// What `path` has below `folder`; the empty folder holds every path.
fn below<'a>(path: &'a str, folder: &str) -> Option<&'a str> {
    if folder.is_empty() {
        return Some(path.trim_start_matches('/'));
    }
    path.strip_prefix(folder)?.strip_prefix('/')
}

/// The folder whose layout the local copy keeps: the client's shared one, or
/// the deepest that holds every path when the torrent has moved since the
/// status named that one.
fn layout_root(state: &FetchState, paths: &[String]) -> String {
    let shared_folder = strip_prefix(&state.shared_folder, &state.remote_fetch);
    let mut root = shared_folder.trim_end_matches('/');
    if paths.iter().any(|path| below(path, root).is_none()) {
        root = paths.first().map_or("", String::as_str);
        while paths.iter().any(|path| below(path, root).is_none()) {
            root = root.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
    root.to_owned()
}

async fn transfer_all(
    remote: &dyn RemoteFs,
    state: &FetchState,
    paths: &[String],
    downloads: &Downloads,
) -> Result<(), String> {
    let root = layout_root(state, paths);
    let mut fetched = HashSet::new();
    for path in paths {
        // Several paths keep their places under the folder they share, so files
        // of the same name in different folders stay apart. A single one is the
        // whole download: a file by its name, a folder by its content.
        let place = if paths.len() > 1 {
            below(path, &root)
        } else {
            None
        };
        match remote.metadata(path).await? {
            RemoteEntry::File { size } => {
                let name = place
                    .or_else(|| Path::new(path).file_name().and_then(|name| name.to_str()))
                    .ok_or_else(|| "remote path has no filename".to_owned())?;
                let local_path = local_final_path(state, name)?;
                transfer_file(remote, path, &local_path, size, state, downloads).await?;
                fetched.insert(local_path);
            }
            RemoteEntry::Dir => {
                for (remote_file, relative_path, size) in
                    list_files_recursive(remote, path, path).await?
                {
                    let relative_path = place.map_or(relative_path.clone(), |dir| {
                        join_remote(dir, &relative_path)
                    });
                    let local_path = local_final_path(state, &relative_path)?;
                    transfer_file(remote, &remote_file, &local_path, size, state, downloads)
                        .await?;
                    fetched.insert(local_path);
                }
            }
            RemoteEntry::Other => return Err("unsupported remote path type".to_owned()),
        }
    }
    let local_dir = local_final_path(state, "")?;
    tokio::task::spawn_blocking(move || remove_leftovers(&local_dir, &fetched))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| format!("cleanup_failed: {error}"))
}

/// Deletes what else is in the download's own local folder, all of which would
/// be imported: files of an interrupted fetch that no longer belong to it.
fn remove_leftovers(dir: &Path, fetched: &HashSet<PathBuf>) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            remove_leftovers(&path, fetched)?;
        } else if !fetched.contains(&path) {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

async fn list_files_recursive(
    remote: &dyn RemoteFs,
    dir: &str,
    root: &str,
) -> Result<Vec<(String, String, u64)>, String> {
    let mut out = Vec::new();
    for name in remote.list_dir(dir).await? {
        if name == "." || name == ".." {
            continue;
        }
        let entry_path = join_remote(dir, &name);
        match remote.metadata(&entry_path).await? {
            RemoteEntry::Dir => {
                out.extend(Box::pin(list_files_recursive(remote, &entry_path, root)).await?);
            }
            RemoteEntry::File { size } => {
                let relative = entry_path
                    .strip_prefix(root)
                    .unwrap_or(&entry_path)
                    .trim_start_matches('/')
                    .to_owned();
                out.push((entry_path, relative, size));
            }
            RemoteEntry::Other => {}
        }
    }
    Ok(out)
}

fn join_remote(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

async fn transfer_file(
    remote: &dyn RemoteFs,
    remote_path: &str,
    local_path: &Path,
    expected_size: u64,
    state: &FetchState,
    downloads: &Downloads,
) -> Result<(), String> {
    if already_complete(local_path, expected_size) {
        update_bytes_pulled(
            downloads,
            state.download_id,
            i64::try_from(expected_size).unwrap_or(i64::MAX),
        )
        .await;
        return Ok(());
    }
    if let Some(parent) = local_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| format!("create_dir_failed: {error}"))?;
    }
    let part_path = PathBuf::from(format!("{}.part", local_path.display()));
    let offset = prepare_part(&part_path, downloads, state.download_id).await?;
    let mut reader = remote.open_read(remote_path).await?;
    if offset > 0 {
        reader.seek(offset).await?;
    }
    let mut file = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&part_path)
        .await
        .map_err(|error| format!("part_open_failed: {error}"))?;
    let mut total = offset;
    while let Some(data) = reader.read_chunk(CHUNK_SIZE).await? {
        file.write_all(&data)
            .await
            .map_err(|error| format!("part_write_failed: {error}"))?;
        total += data.len() as u64;
        update_bytes_pulled(
            downloads,
            state.download_id,
            i64::try_from(total).unwrap_or(i64::MAX),
        )
        .await;
    }
    file.flush()
        .await
        .map_err(|error| format!("part_flush_failed: {error}"))?;
    drop(file);
    reader.close().await?;
    let actual = tokio::fs::metadata(&part_path)
        .await
        .map_err(|error| format!("part_stat_failed: {error}"))?
        .len();
    if actual != expected_size {
        return Err(format!(
            "size_mismatch: expected: {expected_size}, actual: {actual}"
        ));
    }
    tokio::fs::rename(&part_path, local_path)
        .await
        .map_err(|error| format!("rename_failed: {error}"))
}

fn already_complete(local_path: &Path, expected_size: u64) -> bool {
    std::fs::metadata(local_path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == expected_size)
}

async fn prepare_part(
    part_path: &Path,
    downloads: &Downloads,
    download_id: Uuid,
) -> Result<u64, String> {
    match tokio::fs::metadata(part_path).await {
        Ok(metadata) if metadata.is_file() => {
            let size = metadata.len();
            update_bytes_pulled(
                downloads,
                download_id,
                i64::try_from(size).unwrap_or(i64::MAX),
            )
            .await;
            Ok(size)
        }
        _ => {
            tokio::fs::write(part_path, b"")
                .await
                .map_err(|error| format!("part_create_failed: {error}"))?;
            update_bytes_pulled(downloads, download_id, 0).await;
            Ok(0)
        }
    }
}

async fn update_bytes_pulled(downloads: &Downloads, download_id: Uuid, bytes: i64) {
    let now = UtcMicros::new(downloads.now());
    let _ = downloads::Entity::update_many()
        .col_expr(downloads::Column::BytesPulled, Expr::value(Some(bytes)))
        .col_expr(downloads::Column::LastProgressAt, Expr::value(Some(now)))
        .col_expr(downloads::Column::LastKnownBytes, Expr::value(Some(bytes)))
        .filter(downloads::Column::Id.eq(DbUuid(download_id)))
        .exec(downloads.db.conn())
        .await;
}

async fn maybe_delete_remote(remote: &dyn RemoteFs, state: &FetchState, paths: &[String]) {
    if !delete_after_transfer(&state.remote_fetch) {
        return;
    }
    for path in paths {
        if let Err(error) = delete_remote_recursive(remote, path).await {
            tracing::warn!(
                download_id = %state.download_id,
                %error,
                "Seedbox remote cleanup failed (local transfer already verified)"
            );
        }
    }
    let shared_folder = strip_prefix(&state.shared_folder, &state.remote_fetch);
    for path in paths {
        delete_empty_parents(remote, path, shared_folder.trim_end_matches('/')).await;
    }
}

/// Deletes the folders of a deleted `path` that nothing is left in, up to the
/// shared folder.
async fn delete_empty_parents(remote: &dyn RemoteFs, path: &str, shared_folder: &str) {
    let mut path = path;
    while let Some((parent, _)) = path.rsplit_once('/') {
        let below = parent
            .strip_prefix(shared_folder)
            .is_some_and(|rest| rest.starts_with('/'));
        if !below
            || !matches!(remote.list_dir(parent).await, Ok(names) if names.iter().all(|name| name == "." || name == ".."))
            || remote.delete_dir(parent).await.is_err()
        {
            return;
        }
        path = parent;
    }
}

async fn delete_remote_recursive(remote: &dyn RemoteFs, path: &str) -> Result<(), String> {
    match remote.metadata(path).await? {
        RemoteEntry::Dir => {
            for name in remote.list_dir(path).await? {
                if name == "." || name == ".." {
                    continue;
                }
                Box::pin(delete_remote_recursive(remote, &join_remote(path, &name))).await?;
            }
            remote.delete_dir(path).await
        }
        RemoteEntry::File { .. } => remote.delete_file(path).await,
        RemoteEntry::Other => Ok(()),
    }
}

fn local_download_dir(download_directory: &str, download_id: Uuid) -> PathBuf {
    Path::new(download_directory).join(download_id.to_string())
}

fn local_final_path(state: &FetchState, filename: &str) -> Result<PathBuf, String> {
    let directory = state
        .download_directory
        .as_deref()
        .ok_or_else(|| "missing download_directory".to_owned())?;
    // The remote side names these; none may lead out of the download's folder.
    if !Path::new(filename)
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(format!("unsafe remote path: {filename}"));
    }
    Ok(local_download_dir(directory, state.download_id).join(filename))
}

// ── SFTP connection (`Seedbox.Connection`) ────────────────────────────────

struct SeedboxClient;

impl russh::client::Handler for SeedboxClient {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        // Operator-configured host; `silently_accept_hosts: true` in Elixir.
        Ok(true)
    }
}

struct RealRemote {
    sftp: tokio::sync::Mutex<SftpSession>,
    _session: tokio::sync::Mutex<russh::client::Handle<SeedboxClient>>,
}

#[async_trait]
impl RemoteFs for RealRemote {
    async fn metadata(&self, path: &str) -> Result<RemoteEntry, String> {
        let sftp = self.sftp.lock().await;
        let meta = sftp
            .metadata(path)
            .await
            .map_err(|error| error.to_string())?;
        if meta.is_dir() {
            Ok(RemoteEntry::Dir)
        } else if meta.is_regular() {
            Ok(RemoteEntry::File { size: meta.len() })
        } else {
            Ok(RemoteEntry::Other)
        }
    }

    async fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
        let sftp = self.sftp.lock().await;
        let entries = sftp
            .read_dir(path)
            .await
            .map_err(|error| error.to_string())?;
        Ok(entries
            .map(|entry| entry.file_name())
            .filter(|name| name != "." && name != "..")
            .collect())
    }

    async fn open_read(&self, path: &str) -> Result<Box<dyn RemoteReader>, String> {
        let sftp = self.sftp.lock().await;
        let file = sftp.open(path).await.map_err(|error| error.to_string())?;
        Ok(Box::new(RealReader { file }))
    }

    async fn delete_file(&self, path: &str) -> Result<(), String> {
        let sftp = self.sftp.lock().await;
        sftp.remove_file(path)
            .await
            .map_err(|error| error.to_string())
    }

    async fn delete_dir(&self, path: &str) -> Result<(), String> {
        let sftp = self.sftp.lock().await;
        sftp.remove_dir(path)
            .await
            .map_err(|error| error.to_string())
    }
}

struct RealReader {
    file: russh_sftp::client::fs::File,
}

#[async_trait]
impl RemoteReader for RealReader {
    async fn seek(&mut self, offset: u64) -> Result<(), String> {
        self.file
            .seek(tokio::io::SeekFrom::Start(offset))
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    async fn read_chunk(&mut self, len: usize) -> Result<Option<Vec<u8>>, String> {
        let mut buffer = vec![0u8; len];
        let read = self
            .file
            .read(&mut buffer)
            .await
            .map_err(|error| error.to_string())?;
        if read == 0 {
            Ok(None)
        } else {
            buffer.truncate(read);
            Ok(Some(buffer))
        }
    }

    async fn close(self: Box<Self>) -> Result<(), String> {
        let reader = *self;
        reader.file.close().await.map_err(|error| error.to_string())
    }
}

fn required_string<'a>(remote_fetch: &'a Value, field: &str) -> Result<&'a str, String> {
    remote_fetch
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("missing_field: {field}"))
}

fn port_of(remote_fetch: &Value) -> Result<u16, String> {
    match remote_fetch.get("port") {
        None | Some(Value::Null) => Ok(22),
        Some(Value::Number(number)) => number
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .ok_or_else(|| "invalid_port".to_owned()),
        Some(Value::String(text)) => text.parse::<u16>().map_err(|_| "invalid_port".to_owned()),
        Some(_) => Err("invalid_port".to_owned()),
    }
}

async fn open_remote(remote_fetch: &Value) -> Result<Box<dyn RemoteFs>, String> {
    let auth_method = required_string(remote_fetch, "auth_method")?;
    match auth_method {
        "password" => {
            required_string(remote_fetch, "host")?;
            required_string(remote_fetch, "username")?;
            required_string(remote_fetch, "password")?;
        }
        "ssh_key" => {
            required_string(remote_fetch, "host")?;
            required_string(remote_fetch, "username")?;
            required_string(remote_fetch, "private_key")?;
        }
        _ => return Err("missing_field: auth_method".to_owned()),
    }
    let host = required_string(remote_fetch, "host")?.to_owned();
    let username = required_string(remote_fetch, "username")?.to_owned();
    let port = port_of(remote_fetch)?;
    let config = russh::client::Config {
        inactivity_timeout: Some(Duration::from_secs(30)),
        nodelay: true,
        ..russh::client::Config::default()
    };
    let mut session = tokio::time::timeout(
        CONNECT_TIMEOUT,
        russh::client::connect(Arc::new(config), (host.as_str(), port), SeedboxClient),
    )
    .await
    .map_err(|_| "connect_timeout".to_owned())?
    .map_err(|error| error.to_string())?;
    match auth_method {
        "password" => {
            let password = required_string(remote_fetch, "password")?.to_owned();
            let result = session
                .authenticate_password(username, password)
                .await
                .map_err(|error| error.to_string())?;
            if !result.success() {
                return Err("authentication_failed".to_owned());
            }
        }
        "ssh_key" => {
            let private_key = required_string(remote_fetch, "private_key")?;
            let passphrase = remote_fetch
                .get("passphrase")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty());
            let key = russh::keys::decode_secret_key(private_key, passphrase)
                .map_err(|error| error.to_string())?;
            let hash_alg = session
                .best_supported_rsa_hash()
                .await
                .map_err(|error| error.to_string())?
                .flatten();
            let result = session
                .authenticate_publickey(
                    username,
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                )
                .await
                .map_err(|error| error.to_string())?;
            if !result.success() {
                return Err("authentication_failed".to_owned());
            }
        }
        _ => return Err("missing_field: auth_method".to_owned()),
    }
    let channel = session
        .channel_open_session()
        .await
        .map_err(|error| error.to_string())?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|error| error.to_string())?;
    let sftp = SftpSession::new(channel.into_stream())
        .await
        .map_err(|error| error.to_string())?;
    sftp.set_timeout(30);
    Ok(Box::new(RealRemote {
        sftp: tokio::sync::Mutex::new(sftp),
        _session: tokio::sync::Mutex::new(session),
    }))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::float_cmp,
        clippy::too_many_lines,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use std::collections::HashMap as StdHashMap;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};
    use mydia_config::{ConfigHandle, LoadOptions, load};
    use mydia_core::clock::{Clock as _, FixedClock};
    use mydia_db::harness::TestDb;
    use mydia_events::EventBus;
    use mydia_jobs::Jobs;
    use sea_orm::Set;

    use super::*;

    async fn service() -> (Downloads, TestDb, Arc<FixedClock>) {
        let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let events = EventBus::new(64);
        let jobs = Jobs::new(test_db.db().clone(), clock.clone());
        let service =
            Downloads::new(test_db.db().clone(), config, clock.clone(), events).with_jobs(jobs);
        (service, test_db, clock)
    }

    fn status(id: &str, state: DownloadState, save_path: &str) -> DownloadStatus {
        let mut status = DownloadStatus::new(id, id, state);
        status.save_path = save_path.to_owned();
        status.size = 200;
        status
    }

    fn client_config(remote_fetch: &Value) -> ClientConfig {
        ClientConfig {
            id: "c1".to_owned(),
            name: "qbit".to_owned(),
            client_type: ClientType::Qbittorrent,
            enabled: true,
            priority: 1,
            host: Some("qbit.local".to_owned()),
            port: Some(8080),
            use_ssl: false,
            url_base: None,
            web_ui_url: None,
            username: None,
            password: None,
            api_key: None,
            category: None,
            categories: json!({}),
            priority_profile: json!({}),
            incomplete_grace_minutes: 60,
            download_directory: None,
            connection_settings: json!({"remote_fetch": remote_fetch}),
            remove_completed: false,
            external_torrents: "auto".to_owned(),
            updated_by_id: None,
            inserted_at: None,
            updated_at: None,
            runtime: false,
            built_in: None,
        }
    }

    #[test]
    fn remote_fetch_config_and_transfer_limits_match_elixir() {
        assert!(remote_fetch_config(&client_config(&json!({"enabled": false}))).is_none());
        assert!(remote_fetch_config(&client_config(&json!({"enabled": "false"}))).is_none());
        assert!(remote_fetch_config(&client_config(&json!({"enabled": "maybe"}))).is_none());
        assert!(remote_fetch_config(&client_config(&json!({"host": "x"}))).is_none());
        assert!(remote_fetch_config(&client_config(&json!({"enabled": "true"}))).is_some());
        assert!(remote_fetch_config(&client_config(&json!({"enabled": true}))).is_some());

        assert_eq!(max_concurrent_transfers(&json!({})), 2);
        assert_eq!(
            max_concurrent_transfers(&json!({"max_concurrent_transfers": 5})),
            5
        );
        // Form params round-trip as strings, and garbage falls back to 2.
        assert_eq!(
            max_concurrent_transfers(&json!({"max_concurrent_transfers": "3"})),
            3
        );
        assert_eq!(
            max_concurrent_transfers(&json!({"max_concurrent_transfers": "nope"})),
            2
        );
        assert!(!delete_after_transfer(&json!({})));
        assert!(delete_after_transfer(
            &json!({"delete_after_transfer": "true"})
        ));

        let path = "/jail/downloads/complete/X";
        assert_eq!(
            strip_prefix(path, &json!({"remote_path_prefix": "/jail"})),
            "/downloads/complete/X"
        );
        assert_eq!(strip_prefix(path, &json!({"remote_path_prefix": ""})), path);
        let path = "/downloads/complete/Y";
        assert_eq!(
            strip_prefix(path, &json!({"remote_path_prefix": "/jail"})),
            path
        );
    }

    #[tokio::test]
    async fn remote_fetch_intercepts_statuses_like_elixir() {
        let (service, _db, clock) = service().await;
        let now = clock.now();
        let local = service
            .create_download(crate::history::NewDownload {
                title: "Local".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("local".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let fetched = format!("/local/{}", local.id.0);
        let metadata = json!({"save_path": fetched}).to_string();
        let local = service
            .update_download(local, |active| active.metadata = Set(Some(metadata)))
            .await
            .unwrap();
        // Adopted from the client, stopped there after it finished.
        let adopted = service
            .create_download(crate::history::NewDownload {
                title: "Adopted".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("adopted".to_owned()),
                metadata: Some(json!({"save_path": "/remote/adopted"})),
                ..Default::default()
            })
            .await
            .unwrap();
        let failed = service
            .create_download(crate::history::NewDownload {
                title: "Failed".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("failed".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(failed.clone(), |active| {
                active.import_failed_at = Set(Some(UtcSeconds::new(now)));
            })
            .await
            .unwrap();
        let stalled = service
            .create_download(crate::history::NewDownload {
                title: "Stalled".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("stalled".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(stalled, |active| {
                active.import_failed_at = Set(Some(UtcSeconds::new(now)));
                active.import_next_retry_at = Set(Some(UtcSeconds::new(now)));
            })
            .await
            .unwrap();
        let done = service
            .create_download(crate::history::NewDownload {
                title: "Done".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("done".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let downloading = service
            .create_download(crate::history::NewDownload {
                title: "Downloading".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("downloading".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let running = service
            .create_download(crate::history::NewDownload {
                title: "Running".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("running".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        service
            .update_download(running.clone(), |active| {
                active.bytes_pulled = Set(Some(50));
            })
            .await
            .unwrap();
        service.seedbox.claim(running.id.0, "qbit");
        let rows = service.list_downloads().await.unwrap();
        let config = client_config(&json!({
            "enabled": "true",
            "max_concurrent_transfers": "0"
        }));
        let mut torrents: HashMap<String, DownloadStatus> = HashMap::new();
        torrents.insert(
            "local".to_owned(),
            status("local", DownloadState::Completed, "/remote/local"),
        );
        let mut stopped = status("adopted", DownloadState::Paused, "/remote/adopted");
        stopped.progress = 100.0;
        torrents.insert("adopted".to_owned(), stopped);
        torrents.insert(
            "failed".to_owned(),
            status("failed", DownloadState::Seeding, "/remote/failed"),
        );
        torrents.insert(
            "stalled".to_owned(),
            status("stalled", DownloadState::Seeding, "/remote/stalled"),
        );
        torrents.insert(
            "done".to_owned(),
            status("done", DownloadState::Seeding, "/remote/done"),
        );
        torrents.insert(
            "downloading".to_owned(),
            status(
                "downloading",
                DownloadState::Downloading,
                "/remote/downloading",
            ),
        );
        torrents.insert(
            "running".to_owned(),
            status("running", DownloadState::Completed, "/remote/running"),
        );
        service.apply_remote_fetch(&config, &mut torrents, &rows);

        assert_eq!(torrents["local"].save_path, fetched);
        assert_eq!(torrents["local"].state, DownloadState::Completed);
        assert_eq!(torrents["adopted"].state, DownloadState::Queued);
        assert_eq!(torrents["failed"].state, DownloadState::Error);
        // Its import waits for the copy, which still has to be fetched.
        assert_eq!(torrents["stalled"].state, DownloadState::Queued);
        // max_concurrent_transfers 0 suppresses the claim but still holds the
        // torrent in queued until a slot exists.
        assert_eq!(torrents["done"].state, DownloadState::Queued);
        assert_eq!(torrents["done"].progress, 0.0);
        assert_eq!(torrents["done"].downloaded, 0);
        assert!(!service.seedbox.is_running(done.id.0));
        assert_eq!(torrents["downloading"].state, DownloadState::Downloading);
        assert_eq!(torrents["downloading"].save_path, "/remote/downloading");
        assert_eq!(torrents["running"].state, DownloadState::Downloading);
        assert_eq!(torrents["running"].downloaded, 50);
        assert_eq!(torrents["running"].progress, 25.0);
        assert_eq!(service.seedbox.count_running("qbit"), 1);
        let _ = (local, adopted, downloading);
    }

    struct FakeRemote {
        files: Mutex<StdHashMap<String, Vec<u8>>>,
        dirs: Mutex<StdHashMap<String, Vec<String>>>,
        deleted: Mutex<Vec<String>>,
    }

    impl FakeRemote {
        fn new(files: &[(&str, &[u8])], dirs: &[(&str, &[&str])]) -> Self {
            Self {
                files: Mutex::new(
                    files
                        .iter()
                        .map(|(path, data)| ((*path).to_owned(), data.to_vec()))
                        .collect(),
                ),
                dirs: Mutex::new(
                    dirs.iter()
                        .map(|(path, names)| {
                            (
                                (*path).to_owned(),
                                names.iter().map(|n| (*n).to_owned()).collect(),
                            )
                        })
                        .collect(),
                ),
                deleted: Mutex::new(Vec::new()),
            }
        }

        /// Removes `path` from its folder's listing.
        fn unlist(&self, path: &str) {
            let (parent, name) = path.rsplit_once('/').unwrap();
            if let Some(names) = self.dirs.lock().unwrap().get_mut(parent) {
                names.retain(|listed| listed != name);
            }
        }
    }

    struct FakeReader {
        data: Vec<u8>,
        position: usize,
    }

    #[async_trait]
    impl RemoteReader for FakeReader {
        async fn seek(&mut self, offset: u64) -> Result<(), String> {
            self.position = usize::try_from(offset).unwrap();
            Ok(())
        }

        async fn read_chunk(&mut self, len: usize) -> Result<Option<Vec<u8>>, String> {
            if self.position >= self.data.len() {
                return Ok(None);
            }
            let end = (self.position + len).min(self.data.len());
            let chunk = self.data[self.position..end].to_vec();
            self.position = end;
            Ok(Some(chunk))
        }

        async fn close(self: Box<Self>) -> Result<(), String> {
            Ok(())
        }
    }

    #[async_trait]
    impl RemoteFs for FakeRemote {
        async fn metadata(&self, path: &str) -> Result<RemoteEntry, String> {
            if let Some(data) = self.files.lock().unwrap().get(path) {
                return Ok(RemoteEntry::File {
                    size: data.len() as u64,
                });
            }
            if self.dirs.lock().unwrap().contains_key(path) {
                return Ok(RemoteEntry::Dir);
            }
            Err(format!("no such path: {path}"))
        }

        async fn list_dir(&self, path: &str) -> Result<Vec<String>, String> {
            self.dirs
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or_else(|| format!("no such dir: {path}"))
        }

        async fn open_read(&self, path: &str) -> Result<Box<dyn RemoteReader>, String> {
            let data = self
                .files
                .lock()
                .unwrap()
                .get(path)
                .cloned()
                .ok_or_else(|| format!("no such file: {path}"))?;
            Ok(Box::new(FakeReader { data, position: 0 }))
        }

        async fn delete_file(&self, path: &str) -> Result<(), String> {
            self.files.lock().unwrap().remove(path);
            self.unlist(path);
            self.deleted.lock().unwrap().push(path.to_owned());
            Ok(())
        }

        async fn delete_dir(&self, path: &str) -> Result<(), String> {
            self.dirs.lock().unwrap().remove(path);
            self.unlist(path);
            self.deleted.lock().unwrap().push(path.to_owned());
            Ok(())
        }
    }

    fn fetch_state(
        download_id: Uuid,
        remote_fetch: &Value,
        directory: &Path,
        own_paths: &[String],
    ) -> FetchState {
        FetchState {
            download_id,
            client: client_config(remote_fetch),
            client_id: "hash".to_owned(),
            remote_fetch: remote_fetch.clone(),
            shared_folder: "/remote".to_owned(),
            own_paths: own_paths.to_vec(),
            download_directory: Some(directory.display().to_string()),
            max_retries: 0,
            retry_delay_base_ms: 0,
        }
    }

    #[test]
    fn only_a_torrents_own_paths_are_fetched() {
        let mut shared = status("x", DownloadState::Completed, "/remote");
        for client_type in [ClientType::Rtorrent, ClientType::Rqbit] {
            shared.files = None;
            assert!(own_paths(client_type, &shared).is_empty());
            shared.files = Some(vec!["/remote/Release".to_owned()]);
            assert_eq!(own_paths(client_type, &shared), ["/remote/Release"]);
        }
        // Another torrent of the same name can have files in that folder.
        assert!(own_paths(ClientType::Qbittorrent, &shared).is_empty());
        let own = status("x", DownloadState::Completed, "/remote/Release");
        assert_eq!(
            own_paths(ClientType::Transmission, &own),
            ["/remote/Release"]
        );
    }

    /// A torrent without a folder of its own: its files sit in the folder every
    /// download shares, next to another one's.
    #[tokio::test]
    async fn other_downloads_in_the_shared_folder_are_left_alone() {
        let (service, _db, _clock) = service().await;
        let dir = tempfile::tempdir().unwrap();
        let new = crate::history::NewDownload {
            title: "Loose".to_owned(),
            ..Default::default()
        };
        let download = service.create_download(new).await.unwrap();
        let remote_fetch = json!({"enabled": true, "delete_after_transfer": true});
        let paths = ["/remote/one/a.mkv".to_owned(), "/remote/two/a.mkv".into()];
        let deleted = ["/remote/one/a.mkv", "/remote/two/a.mkv", "/remote/two"];
        let state = fetch_state(download.id.0, &remote_fetch, dir.path(), &paths);
        let remote = FakeRemote::new(
            &[
                ("/remote/one/a.mkv", b"first"),
                ("/remote/two/a.mkv", b"second"),
                ("/remote/one/b.mkv", b"not ours"),
                ("/remote/other.mkv", b"not ours"),
            ],
            &[
                ("/remote", &["one", "two", "other.mkv"]),
                ("/remote/one", &["a.mkv", "b.mkv"]),
                ("/remote/two", &["a.mkv"]),
            ],
        );
        let directory = dir.path().display().to_string();

        // Without the row there is no copy to find, so the source stays.
        let gone = fetch_state(Uuid::new_v4(), &remote_fetch, dir.path(), &paths);
        let attempt = fetch(&remote, &gone, &paths, &service, &directory).await;
        assert!(matches!(attempt, Attempt::Deleted));
        assert!(remote.deleted.lock().unwrap().is_empty());

        // An interrupted fetch of the whole folder left this one here.
        let local = dir.path().join(download.id.0.to_string());
        std::fs::create_dir_all(local.join("one")).unwrap();
        std::fs::write(local.join("one/b.mkv"), b"not ours").unwrap();
        let attempt = fetch(&remote, &state, &paths, &service, &directory).await;
        assert!(matches!(attempt, Attempt::Done));
        assert_eq!(std::fs::read(local.join("one/a.mkv")).unwrap(), b"first");
        assert_eq!(std::fs::read(local.join("two/a.mkv")).unwrap(), b"second");
        assert!(!local.join("one/b.mkv").exists());
        assert!(!local.join("other.mkv").exists());
        assert_eq!(*remote.deleted.lock().unwrap(), deleted);
        // A fetch started from an older look at the row leaves the copy alone:
        // it ends before it would connect, which these settings cannot.
        let attempt = run_attempt(&service, &state).await;
        assert!(matches!(attempt, Attempt::Done));

        assert!(local_final_path(&state, "../other.mkv").is_err());
        assert!(local_final_path(&state, "/etc/passwd").is_err());
    }

    /// The torrent moved between the status that started the fetch and the
    /// client's file list, so no file is below the folder the status named.
    #[tokio::test]
    async fn files_of_a_torrent_that_moved_stay_apart() {
        let (service, _db, _clock) = service().await;
        let dir = tempfile::tempdir().unwrap();
        let remote_fetch = json!({"enabled": true});
        // Without a leading slash as a stripped `remote_path_prefix` leaves it.
        for folder in ["/moved/", ""] {
            let paths = [
                format!("{folder}Season 1/Episode.mkv"),
                format!("{folder}Season 2/Episode.mkv"),
            ];
            let state = fetch_state(Uuid::new_v4(), &remote_fetch, dir.path(), &paths);
            let files: [(&str, &[u8]); 2] = [(&paths[0], b"one"), (&paths[1], b"two")];
            let remote = FakeRemote::new(&files, &[]);
            transfer_all(&remote, &state, &paths, &service)
                .await
                .unwrap();
            let local = dir.path().join(state.download_id.to_string());
            for (season, data) in [("Season 1", b"one"), ("Season 2", b"two")] {
                let copy = local.join(season).join("Episode.mkv");
                assert_eq!(std::fs::read(copy).unwrap(), data, "{folder:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_client_that_names_no_files_is_never_given_the_shared_folder() {
        let (service, _db, _clock) = service().await;
        let dir = tempfile::tempdir().unwrap();
        let remote_fetch = json!({"enabled": true, "remote_path_prefix": "/jail"});
        let mut state = fetch_state(Uuid::new_v4(), &remote_fetch, dir.path(), &[]);
        // rTorrent has no file listing to fall back on.
        state.client.client_type = ClientType::Rtorrent;
        assert!(source_paths(&service, &state).await.is_err());
        state.own_paths = vec!["/jail/remote/Release".to_owned()];
        assert_eq!(
            source_paths(&service, &state).await.unwrap(),
            ["/remote/Release"]
        );
    }

    #[tokio::test]
    async fn transfers_directory_resumes_part_files_and_finalizes_save_path() {
        let (service, _db, _clock) = service().await;
        let dir = tempfile::tempdir().unwrap();
        let download = service
            .create_download(crate::history::NewDownload {
                title: "Release".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("hash".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let local_dir = dir.path().join(download.id.0.to_string());
        std::fs::create_dir_all(local_dir.join("sub")).unwrap();
        // Resume: a `.part` with the first five bytes already present.
        std::fs::write(local_dir.join("sub/a.mkv.part"), b"hello").unwrap();
        let remote_fetch = json!({"enabled": true, "delete_after_transfer": true});
        let paths = ["/remote/Release".to_owned()];
        let state = fetch_state(download.id.0, &remote_fetch, dir.path(), &paths);
        let remote = FakeRemote::new(
            &[
                ("/remote/Release/sub/a.mkv", b"hello world"),
                ("/remote/Release/b.mkv", b"second"),
            ],
            &[
                ("/remote/Release", &["sub", "b.mkv"]),
                ("/remote/Release/sub", &["a.mkv"]),
            ],
        );
        transfer_all(&remote, &state, &paths, &service)
            .await
            .unwrap();
        assert_eq!(
            std::fs::read(local_dir.join("sub/a.mkv")).unwrap(),
            b"hello world"
        );
        assert!(!local_dir.join("sub/a.mkv.part").exists());
        assert_eq!(std::fs::read(local_dir.join("b.mkv")).unwrap(), b"second");
        let row = service.get_download(download.id.0).await.unwrap().unwrap();
        assert_eq!(row.bytes_pulled, Some(6));

        maybe_delete_remote(&remote, &state, &paths).await;
        let deleted = remote.deleted.lock().unwrap().clone();
        assert!(deleted.contains(&"/remote/Release/sub/a.mkv".to_owned()));
        assert!(deleted.contains(&"/remote/Release/b.mkv".to_owned()));
        assert!(deleted.contains(&"/remote/Release/sub".to_owned()));
        assert!(deleted.contains(&"/remote/Release".to_owned()));

        let outcome = finalize(&service, &state, &dir.path().display().to_string()).await;
        assert!(matches!(outcome, Attempt::Done));
        let row = service.get_download(download.id.0).await.unwrap().unwrap();
        let metadata = row_metadata(&row);
        assert_eq!(
            metadata["save_path"],
            json!(local_dir.display().to_string())
        );
        // Finalize deliberately leaves completed_at nil for DownloadMonitor.
        assert!(row.completed_at.is_none());
    }

    #[tokio::test]
    async fn size_mismatch_fails_transfer_keeps_part_and_fail_download_records_error() {
        let (service, _db, _clock) = service().await;
        let dir = tempfile::tempdir().unwrap();
        let download = service
            .create_download(crate::history::NewDownload {
                title: "Mismatch".to_owned(),
                download_client: Some("qbit".to_owned()),
                download_client_id: Some("hash".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let paths = ["/remote/file.mkv".to_owned()];
        let state = fetch_state(download.id.0, &json!({"enabled": true}), dir.path(), &paths);
        let remote = FakeRemote::new(&[("/remote/file.mkv", b"short")], &[]);
        // Report a larger size than the body streams.
        remote
            .files
            .lock()
            .unwrap()
            .insert("/remote/file.mkv".to_owned(), b"short".to_vec());
        let local_path = dir.path().join(download.id.0.to_string()).join("file.mkv");
        let error = transfer_file(
            &remote,
            "/remote/file.mkv",
            &local_path,
            100,
            &state,
            &service,
        )
        .await
        .unwrap_err();
        assert!(error.contains("size_mismatch"), "{error}");
        assert!(
            dir.path()
                .join(download.id.0.to_string())
                .join("file.mkv.part")
                .exists()
        );
        assert!(!local_path.exists());

        fail_download(&service, download.id.0, &error).await;
        let row = service.get_download(download.id.0).await.unwrap().unwrap();
        assert!(row.import_failed_at.is_some());
        assert!(
            row.import_last_error
                .as_deref()
                .unwrap_or("")
                .starts_with("seedbox_fetch_failed:")
        );
        assert!(matches!(
            finalize(&service, &state, &dir.path().display().to_string()).await,
            Attempt::Done
        ));
        // A row that vanished mid-pull is terminal, not retryable.
        let deleted = service.get_download(Uuid::new_v4()).await.unwrap();
        assert!(deleted.is_none());
    }
}
