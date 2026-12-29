//! `Mydia.Downloads.Client.Debrid.Fetcher`: streams a ready provider job's
//! resolved URLs into `<download_directory>/<download_id>`, resumes `.part`
//! files, persists `debrid_urls`/`save_path` metadata, retries transient
//! failures and records terminal fetch failures for the import pipeline.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use mydia_db::types::{DbUuid, UtcMicros, UtcSeconds};
use mydia_net::gate::{AddressPolicy, GateError};
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{AdapterConfig, ClientError, JobState, ProviderJob, materialize_descriptor};
use super::{get_provider_job, resolve_download_urls};
use crate::clients::helpers::percent_decode;
use crate::entities::downloads;
use crate::model::{ClientConfig, DownloadState, DownloadStatus};
use crate::service::Downloads;

const DEFAULT_MAX_RETRIES: u32 = 3;
const DEFAULT_RETRY_DELAY_BASE_MS: u64 = 5_000;
const STREAM_TIMEOUT: Duration = Duration::from_hours(24);
const STREAM_MAX_BYTES: usize = usize::MAX;
/// Longest file or folder name, in bytes. File systems take 255; the rest is
/// for the suffix of the temporary file.
const MAX_NAME_BYTES: usize = 240;
/// Longest extension, in bytes, that a shortened name keeps.
const MAX_EXTENSION_BYTES: usize = 16;

/// Registry of running debrid fetchers (`FetcherRegistry`/`FetcherSupervisor`
/// claim): one per download id, holding its cancel flag and task handle.
#[derive(Default)]
pub struct DebridState {
    running: Mutex<HashMap<Uuid, RunningFetch>>,
}

struct RunningFetch {
    cancel: Arc<AtomicBool>,
    abort: Option<tokio::task::AbortHandle>,
}

struct RunningGuard {
    state: Arc<DebridState>,
    download_id: Uuid,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        self.state.release(self.download_id);
    }
}

impl DebridState {
    pub(crate) fn is_running(&self, download_id: Uuid) -> bool {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(&download_id)
    }

    fn claim(&self, download_id: Uuid) -> Option<Arc<AtomicBool>> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if running.contains_key(&download_id) {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        running.insert(
            download_id,
            RunningFetch {
                cancel: Arc::clone(&cancel),
                abort: None,
            },
        );
        Some(cancel)
    }

    fn set_abort(&self, download_id: Uuid, abort: tokio::task::AbortHandle) {
        if let Some(entry) = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(&download_id)
        {
            entry.abort = Some(abort);
        }
    }

    pub(crate) fn cancel(&self, download_id: Uuid) {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = running.get(&download_id) {
            entry.cancel.store(true, Ordering::SeqCst);
            if let Some(abort) = &entry.abort {
                abort.abort();
            }
        }
    }

    fn release(&self, download_id: Uuid) {
        self.running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&download_id);
    }

    fn guard(self: &Arc<Self>, download_id: Uuid) -> RunningGuard {
        RunningGuard {
            state: Arc::clone(self),
            download_id,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct FetchOptions {
    max_retries: u32,
    retry_delay_base_ms: u64,
    startup_jitter_max_ms: u64,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_RETRIES,
            retry_delay_base_ms: DEFAULT_RETRY_DELAY_BASE_MS,
            startup_jitter_max_ms: 0,
        }
    }
}

#[derive(Clone)]
struct FetchState {
    download_id: Uuid,
    config: ClientConfig,
    provider_job: ProviderJob,
    prefetched_urls: Option<Vec<PreparedLink>>,
    download_directory: Option<String>,
    cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone)]
enum PreparedLink {
    Url(String),
    Descriptor(Value),
}

enum Attempt {
    Done,
    Deleted,
    Cancelled,
    Failed(String),
}

enum StepError {
    Cancelled,
    Failed(String),
}

enum PersistOutcome {
    Updated,
    Deleted,
    Failed(String),
}

/// `Debrid.list_torrents/2`'s ready-job transition and status synthesis for
/// the service's client poll: persists `debrid_urls`, claims the local fetcher
/// for a ready job, and reports `save_path`/completed with the row's state.
pub(crate) async fn apply_debrid_fetch(
    downloads: &Downloads,
    config: &ClientConfig,
    jobs: &[ProviderJob],
    rows: &[downloads::Model],
) -> HashMap<String, DownloadStatus> {
    let adapter_config = downloads.adapter_config(config);
    let mut rows_by_id: HashMap<&str, &downloads::Model> = HashMap::new();
    for row in rows {
        if row.download_client.as_deref() == Some(config.name.as_str())
            && let Some(client_id) = row.download_client_id.as_deref()
        {
            rows_by_id.insert(client_id, row);
        }
    }
    let mut statuses = HashMap::with_capacity(jobs.len());
    for job in jobs {
        let download = rows_by_id.get(job.provider_id.as_str()).copied();
        if job.state == JobState::Ready
            && let Some(row) = download
            && !downloads.debrid.is_running(row.id.0)
            && metadata_save_path(Some(row)).is_none()
            && still_unfetched(downloads, row.id.0).await
        {
            claim_debrid_fetch(downloads, config, &adapter_config, job, row).await;
        }
        let fetcher_running = download.is_some_and(|row| downloads.debrid.is_running(row.id.0));
        let status = synthesize_status(job, download, fetcher_running, downloads.now());
        statuses.insert(status.id.clone(), status);
    }
    statuses
}

/// `Debrid.get_status/2`: the synchronous status read (queue re-verify,
/// import `save_path` resolution). It loads the Mydia download by its
/// `download_client_id` so a ready job reports the local fetcher's
/// `downloading` progress or `completed` with `save_path`, but neither
/// persists `debrid_urls` nor claims the fetcher (the poll's job).
pub(crate) async fn debrid_status(
    downloads: &Downloads,
    config: &AdapterConfig,
    client_id: &str,
) -> Result<DownloadStatus, ClientError> {
    let job = get_provider_job(config, client_id).await?;
    let download = download_by_client_id(downloads, client_id).await;
    let fetcher_running = download
        .as_ref()
        .is_some_and(|row| downloads.debrid.is_running(row.id.0));
    Ok(synthesize_status(
        &job,
        download.as_ref(),
        fetcher_running,
        downloads.now(),
    ))
}

/// `lookup_download_by_client_id/1`: the first row with this client id; a
/// failed lookup is no row, as Elixir's `rescue _ -> nil`.
async fn download_by_client_id(downloads: &Downloads, client_id: &str) -> Option<downloads::Model> {
    match downloads::Entity::find()
        .filter(downloads::Column::DownloadClientId.eq(client_id))
        .one(downloads.db.conn())
        .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::debug!(client_id, %error, "Could not load the debrid download row");
            None
        }
    }
}

/// Reads the row again: a listing can take minutes, and a fetch that finished
/// meanwhile must not start over.
async fn still_unfetched(downloads: &Downloads, id: Uuid) -> bool {
    match downloads.get_download(id).await {
        Ok(Some(row)) => metadata_save_path(Some(&row)).is_none(),
        Ok(None) => false,
        Err(error) => {
            tracing::warn!(download_id = %id, %error, "Could not reload a download");
            false
        }
    }
}

async fn claim_debrid_fetch(
    downloads: &Downloads,
    config: &ClientConfig,
    adapter_config: &AdapterConfig,
    job: &ProviderJob,
    row: &downloads::Model,
) {
    let prepared = match resolve_prepared(adapter_config, job).await {
        Ok(links) => links,
        Err(error) => {
            record_download_error(downloads, row.id.0, &error.message()).await;
            return;
        }
    };
    let persisted = build_persisted(&prepared, downloads.now());
    match merge_metadata(
        downloads,
        row.id.0,
        vec![("debrid_urls", Value::Array(persisted))],
        true,
    )
    .await
    {
        PersistOutcome::Updated => {}
        PersistOutcome::Deleted => return,
        PersistOutcome::Failed(reason) => {
            tracing::warn!(
                download_id = %row.id.0,
                %reason,
                "Could not persist debrid_urls"
            );
            return;
        }
    }
    let Some(cancel) = downloads.debrid.claim(row.id.0) else {
        return;
    };
    let guard = downloads.debrid.guard(row.id.0);
    let options = FetchOptions {
        startup_jitter_max_ms: u64::try_from(downloads.debrid_startup_jitter_max.as_millis())
            .unwrap_or(0),
        ..FetchOptions::default()
    };
    let state = FetchState {
        download_id: row.id.0,
        config: config.clone(),
        provider_job: job.clone(),
        prefetched_urls: Some(prepared),
        download_directory: None,
        cancel,
    };
    let worker = downloads.clone();
    let handle = tokio::spawn(async move {
        let _guard = guard;
        run_fetcher(&worker, state, options).await;
    });
    downloads.debrid.set_abort(row.id.0, handle.abort_handle());
}

async fn resolve_prepared(
    config: &AdapterConfig,
    job: &ProviderJob,
) -> Result<Vec<PreparedLink>, ClientError> {
    let values = resolve_download_urls(config, job).await?;
    prepare_links(config, values).await
}

async fn prepare_links(
    config: &AdapterConfig,
    values: Vec<Value>,
) -> Result<Vec<PreparedLink>, ClientError> {
    let mut links = Vec::with_capacity(values.len());
    for value in values {
        match value {
            Value::String(url) => {
                let validated = validate_download_url(config, &url).await?;
                links.push(PreparedLink::Url(validated));
            }
            other @ Value::Object(_) if other.get("provider").is_some() => {
                links.push(PreparedLink::Descriptor(other));
            }
            _ => {
                return Err(ClientError::api_error("unrecognised debrid URL/descriptor"));
            }
        }
    }
    Ok(links)
}

fn build_persisted(links: &[PreparedLink], now: DateTime<Utc>) -> Vec<Value> {
    let resolved_at = now.to_rfc3339_opts(SecondsFormat::AutoSi, true);
    links
        .iter()
        .map(|link| match link {
            PreparedLink::Url(url) => json!({
                "url": url,
                "resolved_at": &resolved_at,
            }),
            PreparedLink::Descriptor(descriptor) => descriptor.clone(),
        })
        .collect()
}

fn relaxed_url_validation(config: &AdapterConfig) -> bool {
    let Some(base) = config.setting_str("base_url") else {
        return false;
    };
    url::Url::parse(base).is_ok_and(|parsed| {
        parsed.host_str().is_some_and(|host| {
            let trimmed = host.trim_start_matches('[').trim_end_matches(']');
            trimmed.eq_ignore_ascii_case("localhost")
                || trimmed.parse::<IpAddr>().is_ok_and(own_network)
        })
    })
}

/// Whether `ip` belongs to this machine or its local network, where a
/// provider can only be the operator's own. Narrower than "not public": a
/// carrier-grade NAT address, say, keeps the checks on its links.
fn own_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

async fn validate_download_url(config: &AdapterConfig, raw: &str) -> Result<String, ClientError> {
    let parsed = url::Url::parse(raw).map_err(|_| ClientError::api_error("invalid debrid URL"))?;
    let Some(host) = parsed.host_str().filter(|host| !host.is_empty()) else {
        return Err(ClientError::api_error("URL missing host"));
    };
    if relaxed_url_validation(config) {
        return Ok(parsed.to_string());
    }
    if parsed.scheme() != "https" {
        return Err(ClientError::api_error("non-HTTPS URL refused"));
    }
    public_host(&config.other_net()?, &parsed, host).await?;
    Ok(parsed.to_string())
}

/// Refuses a `host` that is, or resolves to, a private address. The name is
/// looked up where the download will go (through the VPN when it carries the
/// request). One that does not resolve here is refused too, since a proxy
/// could still resolve it to a private address.
async fn public_host(
    net: &mydia_net::Client,
    url: &url::Url,
    host: &str,
) -> Result<(), ClientError> {
    let refused = || ClientError::api_error("private/link-local host refused");
    let trimmed = host.trim_start_matches('[').trim_end_matches(']');
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("localhost") || trimmed == "::1" {
        return Err(refused());
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return if mydia_net::gate::public_ip(ip) {
            Ok(())
        } else {
            Err(refused())
        };
    }
    match net.resolve(url, AddressPolicy::PublicOnly).await {
        Ok(_) => Ok(()),
        Err(GateError::Blocked(_)) => Err(refused()),
        Err(error) => Err(ClientError::connection_failed(error.to_string())),
    }
}

fn row_metadata(row: &downloads::Model) -> Value {
    row.metadata
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| json!({}))
}

fn metadata_save_path(row: Option<&downloads::Model>) -> Option<String> {
    row_metadata(row?)
        .get("save_path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
}

fn synthesize_status(
    job: &ProviderJob,
    download: Option<&downloads::Model>,
    fetcher_running: bool,
    now: DateTime<Utc>,
) -> DownloadStatus {
    let mut status = job.status();
    if let Some(save_path) = metadata_save_path(download) {
        status.save_path = save_path;
    }
    if job.state == JobState::Ready {
        if !status.save_path.is_empty() {
            status.state = DownloadState::Completed;
            status.progress = 100.0;
            status.downloaded = status.size;
            status.completed_at = Some(now);
        } else if fetcher_running && let Some(row) = download {
            let bytes = row.bytes_pulled.unwrap_or(0);
            status.state = DownloadState::Downloading;
            status.downloaded = bytes;
            status.progress = if status.size > 0 {
                (bytes as f64 / status.size as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
        } else {
            status.state = DownloadState::Queued;
            status.progress = 0.0;
            status.downloaded = 0;
        }
    }
    status
}

async fn merge_metadata(
    downloads: &Downloads,
    download_id: Uuid,
    updates: Vec<(&str, Value)>,
    clear_debrid_error: bool,
) -> PersistOutcome {
    let row = match downloads.get_download(download_id).await {
        Ok(Some(row)) => row,
        Ok(None) => return PersistOutcome::Deleted,
        Err(error) => return PersistOutcome::Failed(error.to_string()),
    };
    let mut metadata = row_metadata(&row);
    if !metadata.is_object() {
        metadata = json!({});
    }
    if let Some(object) = metadata.as_object_mut() {
        for (key, value) in updates {
            object.insert(key.to_owned(), value);
        }
    }
    let metadata_text = metadata.to_string();
    let clear_error = clear_debrid_error
        && row
            .error_message
            .as_deref()
            .is_some_and(|message| message.starts_with("Debrid: "));
    match downloads
        .update_download(row, move |active| {
            active.metadata = Set(Some(metadata_text));
            if clear_error {
                active.error_message = Set(None);
            }
        })
        .await
    {
        Ok(_) => PersistOutcome::Updated,
        Err(error) => match downloads.get_download(download_id).await {
            Ok(None) => PersistOutcome::Deleted,
            _ => PersistOutcome::Failed(error.to_string()),
        },
    }
}

async fn record_download_error(downloads: &Downloads, download_id: Uuid, message: &str) {
    let Ok(Some(row)) = downloads.get_download(download_id).await else {
        return;
    };
    let message = format!("Debrid: {message}");
    let _ = downloads
        .update_download(row, move |active| {
            active.error_message = Set(Some(message));
        })
        .await;
}

async fn fail_download(downloads: &Downloads, download_id: Uuid, reason: &str) {
    tracing::warn!(download_id = %download_id, reason, "Debrid fetch failed");
    let Ok(Some(row)) = downloads.get_download(download_id).await else {
        return;
    };
    let now = UtcSeconds::new(downloads.now());
    let error = format!("fetch_failed: {reason}");
    let _ = downloads
        .update_download(row, move |active| {
            active.import_failed_at = Set(Some(now));
            active.import_last_error = Set(Some(error));
        })
        .await;
}

async fn run_fetcher(downloads: &Downloads, mut state: FetchState, options: FetchOptions) {
    if options.startup_jitter_max_ms > 0 {
        let delay = jitter_delay_ms(options.startup_jitter_max_ms);
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
    if state.cancel.load(Ordering::SeqCst) {
        return;
    }
    let mut retries_left = options.max_retries;
    loop {
        if state.cancel.load(Ordering::SeqCst) {
            return;
        }
        match run_attempt(downloads, &mut state).await {
            Attempt::Done | Attempt::Deleted | Attempt::Cancelled => return,
            Attempt::Failed(reason) => {
                if retries_left > 0 {
                    let attempt = options.max_retries - retries_left + 1;
                    tracing::warn!(
                        download_id = %state.download_id,
                        retries_left,
                        reason = %reason,
                        "Debrid fetch attempt failed"
                    );
                    let delay = u64::from(attempt).saturating_mul(options.retry_delay_base_ms);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    retries_left -= 1;
                    state.prefetched_urls = None;
                    continue;
                }
                fail_download(downloads, state.download_id, &reason).await;
                return;
            }
        }
    }
}

fn jitter_delay_ms(max_ms: u64) -> u64 {
    if max_ms == 0 {
        return 0;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| u64::from(duration.subsec_nanos()));
    nanos % max_ms.saturating_add(1)
}

async fn run_attempt(downloads: &Downloads, state: &mut FetchState) -> Attempt {
    let adapter_config = downloads.adapter_config(&state.config);
    let links = match state.prefetched_urls.take() {
        Some(links) if !links.is_empty() => links,
        _ => match resolve_prepared(&adapter_config, &state.provider_job).await {
            Ok(links) => links,
            Err(error) => return Attempt::Failed(error.message()),
        },
    };
    if state.cancel.load(Ordering::SeqCst) {
        return Attempt::Cancelled;
    }
    let persisted = build_persisted(&links, downloads.now());
    match merge_metadata(
        downloads,
        state.download_id,
        vec![("debrid_urls", Value::Array(persisted))],
        false,
    )
    .await
    {
        PersistOutcome::Updated => {}
        PersistOutcome::Deleted => return Attempt::Deleted,
        PersistOutcome::Failed(reason) => {
            return Attempt::Failed(format!("persist_url_failed: {reason}"));
        }
    }
    let directory = download_dir(state);
    if let Err(error) = tokio::fs::create_dir_all(&directory).await {
        return Attempt::Failed(format!("create_download_directory_failed: {error}"));
    }
    match stream_all(&links, &directory, &adapter_config, state, downloads).await {
        Ok(()) => {}
        Err(StepError::Cancelled) => return Attempt::Cancelled,
        Err(StepError::Failed(reason)) => return Attempt::Failed(reason),
    }
    finalize(downloads, state, &directory).await
}

async fn finalize(downloads: &Downloads, state: &FetchState, directory: &Path) -> Attempt {
    // Do NOT set completed_at here: DownloadMonitor uses a nil
    // db_completed_at as its newly-completed import trigger. save_path is
    // what signals completion through the ready+save_path status synthesis.
    let save_path = mydia_core::paths::to_stored(directory);
    match merge_metadata(
        downloads,
        state.download_id,
        vec![("save_path", Value::String(save_path))],
        false,
    )
    .await
    {
        PersistOutcome::Updated => Attempt::Done,
        PersistOutcome::Deleted => Attempt::Deleted,
        PersistOutcome::Failed(reason) => {
            Attempt::Failed(format!("failed_to_finalize_download: {reason}"))
        }
    }
}

fn download_dir(state: &FetchState) -> PathBuf {
    let base = state
        .download_directory
        .as_deref()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            state
                .config
                .download_directory
                .as_deref()
                .filter(|value| !value.is_empty())
        })
        .map_or_else(default_download_root, PathBuf::from);
    base.join(state.download_id.to_string())
}

fn default_download_root() -> PathBuf {
    let data = Path::new("/data");
    if writable_dir(data) {
        PathBuf::from("/data/debrid-downloads")
    } else {
        std::env::temp_dir().join("mydia-debrid-downloads")
    }
}

fn writable_dir(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.permissions().readonly())
}

async fn stream_all(
    links: &[PreparedLink],
    directory: &Path,
    config: &AdapterConfig,
    state: &FetchState,
    downloads: &Downloads,
) -> Result<(), StepError> {
    for (link, target) in links.iter().zip(save_paths(links)) {
        if state.cancel.load(Ordering::SeqCst) {
            return Err(StepError::Cancelled);
        }
        let raw_url = link_url(config, link)?;
        let url = validate_download_url(config, &raw_url)
            .await
            .map_err(|error| StepError::Failed(error.message()))?;
        let final_path = directory.join(target.file);
        if let Some(folder) = final_path.parent() {
            tokio::fs::create_dir_all(folder).await.map_err(|error| {
                StepError::Failed(format!("create_download_directory_failed: {error}"))
            })?;
        }
        let part_path = directory.join(target.part);
        stream_one(config, &url, &part_path, &final_path, state, downloads).await?;
    }
    Ok(())
}

/// Where one file of a download is saved, relative to the download's folder.
struct SavePath {
    file: PathBuf,
    /// The file it is streamed into until it is complete.
    part: PathBuf,
}

/// The paths of all files of a download, no two of them the same. A file whose
/// path another one has goes into a folder of its own, and a temporary file
/// never takes the path of a file (a torrent can hold `a.mkv` and
/// `a.mkv.part`). The same links give the same paths, so a retry resumes.
fn save_paths(links: &[PreparedLink]) -> Vec<SavePath> {
    let mut taken = TakenPaths::default();
    let files: Vec<String> = links
        .iter()
        .map(|link| {
            let path = link_path(link);
            taken.free_path(path.clone(), |n| format!("copy-{n}/{path}"))
        })
        .collect();
    files
        .into_iter()
        .map(|file| {
            let part = taken.free_path(format!("{file}.part"), |n| format!("{file}.{n}.part"));
            SavePath {
                file: file.split('/').collect(),
                part: part.split('/').collect(),
            }
        })
        .collect()
}

/// The paths a download's files use, and the folders those are in. Lowercased:
/// names that differ only in case are one file on some disks.
#[derive(Default)]
struct TakenPaths {
    files: HashSet<String>,
    folders: HashSet<String>,
}

impl TakenPaths {
    /// Takes `path`, or the first of `other(2)`, `other(3)`, ... that is free.
    fn free_path(&mut self, mut path: String, other: impl Fn(usize) -> String) -> String {
        let mut n = 2;
        while !self.take(&path.to_lowercase()) {
            path = other(n);
            n += 1;
        }
        path
    }

    /// Whether `path` was free, as a file and with its folders as folders.
    fn take(&mut self, path: &str) -> bool {
        let folders = || path.match_indices('/').map(|(end, _)| &path[..end]);
        if self.files.contains(path)
            || self.folders.contains(path)
            || folders().any(|folder| self.files.contains(folder))
        {
            return false;
        }
        self.folders.extend(folders().map(str::to_owned));
        self.files.insert(path.to_owned())
    }
}

/// The `/`-separated path a link's file asks for.
fn link_path(link: &PreparedLink) -> String {
    match link {
        PreparedLink::Url(url) => safe_filename(&url_name_hint(url)),
        PreparedLink::Descriptor(descriptor) => {
            if let Some(name) = descriptor.get("name").and_then(Value::as_str) {
                let parts: Vec<String> = name.split('/').map(safe_filename).collect();
                return parts.join("/");
            }
            let id = |key: &str| {
                descriptor
                    .get(key)
                    .and_then(super::value_text)
                    .unwrap_or_else(|| "unknown".to_owned())
            };
            safe_filename(&format!(
                "torbox-{}-{}.bin",
                id("torrent_id"),
                id("file_id")
            ))
        }
    }
}

fn link_url(config: &AdapterConfig, link: &PreparedLink) -> Result<String, StepError> {
    match link {
        PreparedLink::Url(url) => Ok(url.clone()),
        PreparedLink::Descriptor(descriptor) => materialize_descriptor(config, descriptor)
            .map_err(|error| StepError::Failed(error.message())),
    }
}

fn url_name_hint(raw: &str) -> String {
    let path = url::Url::parse(raw)
        .map(|parsed| parsed.path().to_owned())
        .unwrap_or_default();
    let segment = path
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or("debrid-file");
    let decoded = percent_decode(segment);
    if decoded.is_empty() || decoded == "." || decoded == ".." {
        "debrid-file".to_owned()
    } else {
        decoded
    }
}

fn safe_filename(name: &str) -> String {
    // On Windows, `C:` would lead out of the folder the name is joined to.
    let cleaned = name.replace(['/', '\\', ':'], "_");
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        "debrid-file".to_owned()
    } else {
        shorten_name(cleaned)
    }
}

/// Cuts a name to `MAX_NAME_BYTES`, keeping its extension: an import takes a
/// file by it.
fn shorten_name(name: String) -> String {
    if name.len() <= MAX_NAME_BYTES {
        return name;
    }
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if name.len() - dot <= MAX_EXTENSION_BYTES => name.split_at(dot),
        _ => (name.as_str(), ""),
    };
    let end = stem.floor_char_boundary(MAX_NAME_BYTES - extension.len());
    format!("{}{extension}", &stem[..end])
}

async fn stream_one(
    config: &AdapterConfig,
    url: &str,
    part_path: &Path,
    final_path: &Path,
    state: &FetchState,
    downloads: &Downloads,
) -> Result<(), StepError> {
    let offset = prepare_part(part_path, downloads, state.download_id).await?;
    if state.cancel.load(Ordering::SeqCst) {
        return Err(StepError::Cancelled);
    }
    let client = config
        .other_net()
        .map_err(|error| StepError::Failed(error.message()))?;
    let total = client
        .download_to_file_resume(url, part_path, offset, STREAM_TIMEOUT, STREAM_MAX_BYTES)
        .await
        .map_err(|error| StepError::Failed(error.to_string()))?;
    update_bytes_pulled(
        downloads,
        state.download_id,
        i64::try_from(total).unwrap_or(i64::MAX),
    )
    .await;
    if state.cancel.load(Ordering::SeqCst) {
        return Err(StepError::Cancelled);
    }
    tokio::fs::rename(part_path, final_path)
        .await
        .map_err(|error| StepError::Failed(format!("rename_failed: {error}")))?;
    Ok(())
}

async fn prepare_part(
    part_path: &Path,
    downloads: &Downloads,
    download_id: Uuid,
) -> Result<u64, StepError> {
    match tokio::fs::metadata(part_path).await {
        Ok(metadata) if metadata.is_file() => {
            let size = metadata.len();
            if size > 0 {
                update_bytes_pulled(
                    downloads,
                    download_id,
                    i64::try_from(size).unwrap_or(i64::MAX),
                )
                .await;
                Ok(size)
            } else {
                update_bytes_pulled(downloads, download_id, 0).await;
                Ok(0)
            }
        }
        Ok(_) => Err(StepError::Failed("part_path_not_a_file".to_owned())),
        Err(_) => {
            tokio::fs::write(part_path, b"")
                .await
                .map_err(|error| StepError::Failed(format!("part_create_failed: {error}")))?;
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

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::float_cmp,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    use crate::clients::AdapterConfig;
    use crate::model::ClientType;
    use serde_json::json;

    fn adapter_config(base_url: Option<&str>) -> AdapterConfig {
        let connection_settings = match base_url {
            Some(url) => json!({"provider": "real_debrid", "base_url": url}),
            None => json!({"provider": "real_debrid"}),
        };
        AdapterConfig {
            client_type: ClientType::Debrid,
            host: None,
            port: None,
            use_ssl: false,
            username: None,
            password: None,
            api_key: Some("test-key".to_owned()),
            url_base: None,
            connection_settings,
            categories: json!({}),
            priority_profile: json!({}),
            download_directory: None,
            incomplete_grace_minutes: None,
            indexer_client: None,
            other_client: Some(mydia_net::Client::direct()),
            built_in: None,
        }
    }

    /// Listed without the folder, the download would finish with files missing.
    #[tokio::test]
    async fn a_nested_folder_that_cannot_be_listed_fails_the_lookup() {
        use axum::extract::RawQuery;
        let router = axum::Router::new().fallback(|RawQuery(query): RawQuery| async move {
            axum::Json(if query.is_some_and(|query| query.contains("root")) {
                json!({"status": "success", "content": [
                    {"type": "file", "link": "https://files.example.test/a"},
                    {"type": "folder", "id": "inner"},
                ]})
            } else {
                json!({"status": "error", "message": "try again"})
            })
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        let mut config = adapter_config(None);
        config.connection_settings = json!({"provider": "premiumize", "base_url": base});
        super::super::pm_folder_urls(&config, &json!("root"))
            .await
            .unwrap_err();
    }

    #[tokio::test]
    async fn validates_download_urls_unless_the_provider_base_is_local() {
        let strict = adapter_config(Some("https://api.real-debrid.com/rest/1.0"));
        // A proxy might still resolve a name that does not resolve here.
        validate_download_url(&strict, "https://hoster.invalid/file")
            .await
            .unwrap_err();
        let error = validate_download_url(&strict, "http://hoster.example/file")
            .await
            .unwrap_err();
        assert_eq!(error.message(), "non-HTTPS URL refused");
        for url in [
            "https://169.254.169.254/secret",
            "https://100.100.100.200/secret",
            "https://240.0.0.1/secret",
        ] {
            let error = validate_download_url(&strict, url).await.unwrap_err();
            assert_eq!(error.message(), "private/link-local host refused", "{url}");
        }

        let carrier = adapter_config(Some("http://100.64.0.1:4321"));
        assert!(
            validate_download_url(&carrier, "http://127.0.0.1:5678/file.bin")
                .await
                .is_err()
        );

        let local = adapter_config(Some("http://127.0.0.1:4321"));
        let url = validate_download_url(&local, "http://127.0.0.1:5678/file.bin")
            .await
            .unwrap();
        assert_eq!(url, "http://127.0.0.1:5678/file.bin");
    }

    #[tokio::test]
    async fn persists_plain_urls_with_resolved_at_and_descriptors_tokenless() {
        let config = adapter_config(Some("http://127.0.0.1:4321"));
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let links = prepare_links(
            &config,
            vec![
                json!("http://127.0.0.1:5678/Movie%20Name.mkv"),
                json!({"provider": "torbox", "torrent_id": 5, "file_id": 7}),
            ],
        )
        .await
        .unwrap();
        let persisted = build_persisted(&links, now);
        assert_eq!(
            persisted[0],
            json!({"url": "http://127.0.0.1:5678/Movie%20Name.mkv", "resolved_at": "2027-01-15T08:00:00Z"})
        );
        assert_eq!(
            persisted[1],
            json!({"provider": "torbox", "torrent_id": 5, "file_id": 7})
        );
        assert!(
            !serde_json::to_string(&persisted)
                .unwrap()
                .contains("token=")
        );
    }

    #[test]
    fn url_name_hint_decodes_the_basename_and_keeps_names_safe() {
        assert_eq!(
            url_name_hint("http://127.0.0.1:5678/Project%20Hail%20Mary.mkv"),
            "Project Hail Mary.mkv"
        );
        assert_eq!(url_name_hint("http://127.0.0.1:5678/"), "debrid-file");
        assert_eq!(safe_filename("../escape.mkv"), ".._escape.mkv");
        assert_eq!(safe_filename("C:"), "C_");
        assert_eq!(safe_filename(".."), "debrid-file");
    }

    /// The file and temporary paths of a torrent's files, as stored paths.
    fn torbox_paths(files: &Value) -> Vec<(String, String)> {
        let job = ProviderJob {
            provider_id: "5".to_owned(),
            state: JobState::Ready,
            progress: 100.0,
            name: "Show".to_owned(),
            total_bytes: 0,
            failure_category: None,
            failure_detail: None,
            raw: json!({ "files": files }),
        };
        let links: Vec<PreparedLink> = super::super::tb_download_urls(&job)
            .into_iter()
            .map(PreparedLink::Descriptor)
            .collect();
        save_paths(&links)
            .iter()
            .map(|path| {
                (
                    mydia_core::paths::to_stored(&path.file),
                    mydia_core::paths::to_stored(&path.part),
                )
            })
            .collect()
    }

    #[test]
    fn torbox_files_keep_their_paths_inside_the_download_folder() {
        let saved = |files: Value| -> Vec<String> {
            torbox_paths(&files)
                .into_iter()
                .map(|(file, _)| file)
                .collect()
        };
        // Folders stay, so equal names in two seasons are two files.
        assert_eq!(
            saved(json!([
                {"id": 1, "name": "Show/S01/01.mkv", "short_name": "01.mkv"},
                {"id": 2, "name": "Show/S02/01.mkv", "short_name": "01.mkv"},
            ])),
            ["Show/S01/01.mkv", "Show/S02/01.mkv"]
        );
        // The same path twice, whatever its case, replaces nothing.
        assert_eq!(
            saved(json!([
                {"id": 1, "short_name": "Film.mkv"},
                {"id": 2, "short_name": "film.mkv"},
            ])),
            ["Film.mkv", "copy-2/film.mkv"]
        );
        assert_eq!(
            saved(json!([
                {"id": 1, "name": "../../etc/./a.mkv"},
                {"id": 2, "name": "/Show\\..\\b.mkv"},
                {"id": 3, "name": "", "absolute_path": "/data/abc/c.mkv"},
                {"id": 4},
                {"id": 5, "name": ".."},
            ])),
            [
                "etc/a.mkv",
                "Show/b.mkv",
                "c.mkv",
                "torbox-5-4.bin",
                "torbox-5-5.bin"
            ]
        );
    }

    /// Every file can be streamed and renamed in the order of the listing.
    #[test]
    fn all_files_of_a_torrent_fit_beside_each_other() {
        let listings: [&[&str]; 4] = [
            &["Film.mkv", "film.mkv", "copy-2/film.mkv"],
            &["Film.mkv", "film.mkv", "copy-2"],
            &["a:b.mkv", "a_b.mkv", "A_b.mkv/c.mkv"],
            &["x.mkv", "x.mkv.part/extra.mkv", "x.mkv.2.part"],
        ];
        for names in listings {
            let files: Vec<Value> = names.iter().map(|name| json!({"name": name})).collect();
            let reversed: Vec<Value> = files.iter().rev().cloned().collect();
            for files in [files, reversed] {
                let folder = tempfile::tempdir().unwrap();
                let paths = torbox_paths(&json!(files));
                for (index, (file, part)) in paths.iter().enumerate() {
                    let (file, part) = (folder.path().join(file), folder.path().join(part));
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    assert!(!part.exists(), "{paths:?}");
                    std::fs::write(&part, index.to_string()).unwrap();
                    std::fs::rename(&part, &file).unwrap();
                }
                for (index, (file, _)) in paths.iter().enumerate() {
                    let saved = std::fs::read_to_string(folder.path().join(file)).unwrap();
                    assert_eq!(saved, index.to_string(), "{paths:?}");
                }
            }
        }
    }

    #[test]
    fn a_temporary_file_never_takes_the_path_of_a_file() {
        let path = |file: &str, part: &str| (file.to_owned(), part.to_owned());
        assert_eq!(
            torbox_paths(&json!([{"name": "x.mkv.PART"}, {"name": "x.mkv"}])),
            [
                path("x.mkv.PART", "x.mkv.PART.part"),
                path("x.mkv", "x.mkv.2.part"),
            ]
        );
    }

    #[test]
    fn long_names_are_cut_and_keep_their_extension() {
        // Two-byte characters, and names that are equal once they are cut.
        let long = "é".repeat(200);
        let paths = torbox_paths(&json!([
            {"name": format!("{long}/{long}1.mkv")},
            {"name": format!("{long}/{long}2.mkv")},
        ]));
        assert_ne!(paths[0].0, paths[1].0);
        for (file, part) in &paths {
            assert!(file.ends_with("é.mkv"), "{file}");
            assert!(part.split('/').all(|name| name.len() <= 255), "{part}");
        }
        // Too long to be an extension.
        let name = format!("a.{}", "b".repeat(300));
        assert_eq!(safe_filename(&name).len(), MAX_NAME_BYTES);
    }

    #[test]
    fn download_dir_uses_the_configured_directory_and_id() {
        let id = Uuid::new_v4();
        let state = FetchState {
            download_id: id,
            config: ClientConfig {
                id: "c1".to_owned(),
                name: "debrid".to_owned(),
                client_type: ClientType::Debrid,
                enabled: true,
                priority: 1,
                host: None,
                port: None,
                use_ssl: false,
                url_base: None,
                web_ui_url: None,
                username: None,
                password: None,
                api_key: Some("key".to_owned()),
                category: None,
                categories: json!({}),
                priority_profile: json!({}),
                incomplete_grace_minutes: 1440,
                download_directory: Some("/tmp/staging".to_owned()),
                connection_settings: json!({"provider": "real_debrid"}),
                remove_completed: false,
                external_torrents: "auto".to_owned(),
                updated_by_id: None,
                inserted_at: None,
                updated_at: None,
                runtime: false,
                built_in: None,
            },
            provider_job: ProviderJob {
                provider_id: "rd1".to_owned(),
                state: JobState::Ready,
                progress: 100.0,
                name: "Movie".to_owned(),
                total_bytes: 100,
                failure_category: None,
                failure_detail: None,
                raw: json!({}),
            },
            prefetched_urls: None,
            download_directory: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        assert_eq!(
            download_dir(&state),
            Path::new("/tmp/staging").join(id.to_string())
        );
    }

    #[test]
    fn synthesizes_ready_jobs_from_the_download_row() {
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let job = ProviderJob {
            provider_id: "rd1".to_owned(),
            state: JobState::Ready,
            progress: 100.0,
            name: "Movie.mkv".to_owned(),
            total_bytes: 1000,
            failure_category: None,
            failure_detail: None,
            raw: json!({}),
        };
        let row_with = |metadata: Option<&str>, bytes_pulled: Option<i64>| downloads::Model {
            id: DbUuid(Uuid::new_v4()),
            media_item_id: None,
            episode_id: None,
            indexer: None,
            title: "Movie".to_owned(),
            download_url: None,
            download_client: Some("debrid".to_owned()),
            download_client_id: Some("rd1".to_owned()),
            completed_at: None,
            error_message: None,
            metadata: metadata.map(str::to_owned),
            inserted_at: UtcSeconds::new(now),
            updated_at: UtcSeconds::new(now),
            import_retry_count: Some(0),
            import_last_error: None,
            import_next_retry_at: None,
            import_failed_at: None,
            library_path_id: None,
            imported_at: None,
            match_status: None,
            last_progress_at: None,
            last_known_bytes: Some(0),
            bytes_pulled,
            import_failure_reason: None,
            import_reported_path: None,
            last_observed_at: None,
            stalled_since: None,
            content_checked_at: None,
            client_removed_at: None,
            removal_requested_at: None,
            removal_kind: None,
            removal_delete_files: false,
            removal_error: None,
            path_mapping_remote_prefix: None,
            path_mapping_local_prefix: None,
            path_mapping_searched_at: None,
        };

        let completed_row = row_with(Some(r#"{"save_path":"/staging/rd1"}"#), Some(1000));
        let status = synthesize_status(&job, Some(&completed_row), false, now);
        assert_eq!(status.state, DownloadState::Completed);
        assert_eq!(status.save_path, "/staging/rd1");
        assert_eq!(status.progress, 100.0);
        assert_eq!(status.downloaded, 1000);

        let running_row = row_with(Some("{}"), Some(250));
        let status = synthesize_status(&job, Some(&running_row), true, now);
        assert_eq!(status.state, DownloadState::Downloading);
        assert_eq!(status.downloaded, 250);
        assert_eq!(status.progress, 25.0);

        let idle_row = row_with(Some("{}"), None);
        let status = synthesize_status(&job, Some(&idle_row), false, now);
        assert_eq!(status.state, DownloadState::Queued);
        assert_eq!(status.progress, 0.0);
    }
}
