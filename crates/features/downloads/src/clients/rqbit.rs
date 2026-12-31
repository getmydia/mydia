//! rqbit HTTP adapter (`Mydia.Downloads.Client.Rqbit`).

use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_net::{Method, RawRequest};
use serde_json::{Value, json};

use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, FileProgress, ListOptions, Protocol,
    RemoveOptions, TorrentFile, TorrentFileEntry, TorrentInput, TorrentListing,
};

pub struct Rqbit;

const BYTES_PER_MIB: f64 = 1_048_576.0;

// A status read that took longer cannot be ordered against another read;
// see `ordered_read_at`. Well under ObservedUpload's 300-second window.
const MAX_ORDERED_READ_MS: i64 = 120_000;

fn request_clock() -> (DateTime<Utc>, std::time::Instant) {
    (Utc::now(), std::time::Instant::now())
}

// The time the upload counter was asked for, or `None` when the answer took
// longer than `MAX_ORDERED_READ_MS` (the `max_ordered_read_ms` option can only
// lower it). `ObservedUpload` counts a lower counter as a reset only when read
// 300 seconds after the last one; a read that finished within this bound
// cannot be older than one asked for that much later.
fn ordered_read_at(
    config: &AdapterConfig,
    requested_at: DateTime<Utc>,
    started: std::time::Instant,
) -> Option<DateTime<Utc>> {
    let override_ms = config
        .connection_settings
        .get("max_ordered_read_ms")
        .and_then(Value::as_i64)
        .unwrap_or(MAX_ORDERED_READ_MS);
    let bound = override_ms.min(MAX_ORDERED_READ_MS);
    let elapsed = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    (elapsed <= bound).then_some(requested_at)
}

/// How long an add or a listing waits. rqbit answers both only once it has the
/// torrent's metadata; the `metadata_wait_ms` option can only lower it.
fn metadata_wait(config: &AdapterConfig) -> std::time::Duration {
    config
        .setting_u64("metadata_wait_ms")
        .map_or(http::TIMEOUT, |ms| {
            std::time::Duration::from_millis(ms).min(http::TIMEOUT)
        })
}

fn endpoint(config: &AdapterConfig, path: &str) -> String {
    format!("{}{path}", config.base_url())
}

fn authed(config: &AdapterConfig, mut request: RawRequest) -> RawRequest {
    if let Some(auth) = http::basic_auth(config.username.as_deref(), config.password.as_deref()) {
        request = request.header("authorization", auth);
    }
    request
}

/// Every request to rqbit goes through here, so none reaches the managed
/// client while it is blocked.
async fn send(
    config: &AdapterConfig,
    request: RawRequest,
) -> Result<mydia_net::RawReply, ClientError> {
    config.guard_managed()?;
    http::send(authed(config, request)).await
}

/// The system's codes for a file that exists already: Unix, then Windows.
const FILE_EXISTS: [u32; 3] = [17, 80, 183];
/// Its codes for a disk that takes no file at all: an I/O error (Unix) or
/// access denied (Windows), permission denied, disk full, read-only (Unix),
/// disk full (Windows).
const DISK_UNUSABLE: [u32; 5] = [5, 13, 28, 30, 112];

/// rqbit's message ends with the I/O error behind it, whose text depends on
/// the system and its language but whose code does not.
fn has_os_error(message: &str, codes: &[u32]) -> bool {
    codes
        .iter()
        .any(|code| message.ends_with(&format!("(os error {code})")))
}

fn api_error_from(reply: &mydia_net::RawReply) -> ClientError {
    let body = reply.json();
    let kind = body
        .as_ref()
        .and_then(|b| b.get("error_kind"))
        .and_then(Value::as_str);
    let message = body
        .as_ref()
        .and_then(|b| b.get("human_readable"))
        .and_then(Value::as_str)
        .map_or_else(
            || format!("rqbit API error (HTTP {})", reply.status),
            str::to_owned,
        );
    if kind == Some("torrent_not_found") || reply.status == 404 {
        ClientError::not_found(message)
    } else if kind == Some("unauthorized") || reply.status == 401 {
        ClientError::authentication_failed(message)
    } else if message.contains("allow_overwrite") && has_os_error(&message, &FILE_EXISTS) {
        ClientError::FileExists(message)
    } else if reply.status == 429 || has_os_error(&message, &DISK_UNUSABLE) {
        ClientError::limited(message)
    } else {
        ClientError::api_error(message)
    }
}

async fn request_json(
    config: &AdapterConfig,
    method: Method,
    path: impl AsRef<str>,
    query: Vec<(String, String)>,
) -> Result<(u16, Value), ClientError> {
    let mut request = http::request(method, endpoint(config, path.as_ref()));
    for (key, value) in query {
        request = request.query(key, value);
    }
    let reply = send(config, request).await?;
    if !(200..300).contains(&reply.status) {
        return Err(api_error_from(&reply));
    }
    let body = reply.json().unwrap_or(Value::Null);
    Ok((reply.status, body))
}

fn parse_state(stats: &Value) -> DownloadState {
    match stats.get("state").and_then(Value::as_str) {
        Some("error") => DownloadState::Error,
        Some("initializing") => DownloadState::Checking,
        Some("paused") => DownloadState::Paused,
        Some("live") if stats.get("finished").and_then(Value::as_bool) == Some(true) => {
            DownloadState::Seeding
        }
        Some("live") => DownloadState::Downloading,
        _ => DownloadState::Unknown,
    }
}

fn file_included(file: &Value) -> bool {
    file.get("included").and_then(Value::as_bool) != Some(false)
}

fn relative_path(file: &Value) -> Option<String> {
    if let Some(name) = file.get("name").and_then(Value::as_str)
        && !name.is_empty()
    {
        return Some(name.to_owned());
    }
    let parts = file.get("components").and_then(Value::as_array)?;
    if parts.is_empty() {
        return None;
    }
    Some(
        parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("/"),
    )
}

fn absolute_path(output_folder: &str, file: &Value) -> Option<String> {
    let relative = relative_path(file)?;
    if output_folder.is_empty() {
        Some(relative)
    } else {
        Some(format!(
            "{}/{}",
            output_folder.trim_end_matches('/'),
            relative.trim_start_matches('/')
        ))
    }
}

fn speed_bytes(stats: &Value, key: &str) -> i64 {
    stats
        .pointer(&format!("/live/{key}/mbps"))
        .and_then(Value::as_f64)
        .map_or(0, |mbps| (mbps * BYTES_PER_MIB).round() as i64)
}

fn build_status(
    details: &Value,
    transfer_stats: &Value,
    read_at: Option<DateTime<Utc>>,
) -> DownloadStatus {
    let finished = transfer_stats.get("finished").and_then(Value::as_bool) == Some(true);
    let total_bytes = transfer_stats
        .get("total_bytes")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let progress_bytes = transfer_stats
        .get("progress_bytes")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output_folder = details
        .get("output_folder")
        .and_then(Value::as_str)
        .unwrap_or("");
    let progress = if finished {
        100.0
    } else if total_bytes > 0 {
        progress_bytes as f64 / total_bytes as f64 * 100.0
    } else {
        0.0
    };
    let uploaded = transfer_stats
        .get("uploaded_bytes")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let files = details.get("files").and_then(Value::as_array).map(|files| {
        let paths: Vec<String> = files
            .iter()
            .filter(|file| file_included(file))
            .filter_map(|file| absolute_path(output_folder, file))
            .filter(|path| !path.is_empty())
            .collect();
        paths
    });
    let file_progress = details
        .get("files")
        .and_then(Value::as_array)
        .zip(
            transfer_stats
                .get("file_progress")
                .and_then(Value::as_array),
        )
        .map(|(files, have)| {
            files
                .iter()
                .zip(have.iter())
                .enumerate()
                .filter(|(_, (file, _))| file_included(file))
                .filter_map(|(index, (file, bytes))| {
                    let path = absolute_path(output_folder, file)?;
                    Some(FileProgress {
                        index: index as u32,
                        path: mydia_core::paths::to_stored(Path::new(&path)),
                        length: file.get("length").and_then(Value::as_i64).unwrap_or(0),
                        have: bytes.as_i64().unwrap_or(0),
                    })
                })
                .collect::<Vec<_>>()
        })
        .filter(|items| !items.is_empty());
    let eta = transfer_stats
        .pointer("/live/time_remaining/duration/secs")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0);
    let mut status = DownloadStatus::new(
        details
            .get("info_hash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        details
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        parse_state(transfer_stats),
    );
    status.progress = progress;
    status.download_speed = speed_bytes(transfer_stats, "download_speed");
    status.upload_speed = speed_bytes(transfer_stats, "upload_speed");
    status.downloaded = progress_bytes;
    status.uploaded = uploaded;
    status.size = total_bytes;
    status.eta = eta;
    status.ratio = if total_bytes > 0 {
        uploaded as f64 / total_bytes as f64
    } else {
        0.0
    };
    status.save_path = output_folder.to_owned();
    status.files = files.filter(|paths| !paths.is_empty());
    status.file_progress = file_progress;
    status.uploaded_session_only = read_at.is_some();
    status.observed_at = read_at;
    status
}

fn add_query(opts: &AddOptions, is_url: bool) -> Vec<(String, String)> {
    let mut query = vec![("is_url".to_owned(), is_url.to_string())];
    if let Some(output) = &opts.save_path {
        query.push(("output_folder".to_owned(), output.clone()));
    }
    if let Some(files) = &opts.only_files
        && !files.is_empty()
    {
        query.push((
            "only_files".to_owned(),
            files
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        ));
    }
    if let Some(peers) = &opts.initial_peers
        && !peers.is_empty()
    {
        query.push(("initial_peers".to_owned(), peers.join(",")));
    }
    query
}

fn extract_info_hash(body: &Value) -> Option<String> {
    body.pointer("/details/info_hash")
        .or_else(|| body.get("info_hash"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// `Rqbit.listing_path/1`: the components joined when rqbit reports them,
/// else the file's name.
fn listing_path(file: &Value) -> String {
    if let Some(parts) = file.get("components").and_then(Value::as_array)
        && !parts.is_empty()
    {
        return parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("/");
    }
    file.get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// `Rqbit.parse_listing/1`: the listed files with their indexes, relative
/// paths and lengths, plus the peers seen while fetching metadata.
fn parse_listing(body: &Value) -> TorrentListing {
    let files = body
        .pointer("/details/files")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .enumerate()
                .map(|(index, file)| TorrentFileEntry {
                    index: u32::try_from(index).unwrap_or(u32::MAX),
                    path: listing_path(file),
                    length: file
                        .get("length")
                        .and_then(Value::as_i64)
                        .unwrap_or(0)
                        .max(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let peers = body
        .get("seen_peers")
        .and_then(Value::as_array)
        .map(|peers| {
            peers
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    TorrentListing { files, peers }
}

/// The files of an added torrent; each index is the file's position, which
/// is what rqbit takes back.
fn parse_torrent_files(details: &Value, stats: &Value) -> Vec<TorrentFile> {
    let have = stats.get("file_progress").and_then(Value::as_array);
    details
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(index, file)| TorrentFile {
            index: u32::try_from(index).unwrap_or(u32::MAX),
            path: relative_path(file).unwrap_or_default(),
            size: file.get("length").and_then(Value::as_i64).unwrap_or(0),
            included: file_included(file),
            downloaded: have
                .and_then(|have| have.get(index))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
        .collect()
}

/// Whether the torrent is private, from its `.torrent` file: rqbit's listing
/// does not say. `None` when that cannot be told.
pub(crate) async fn is_private(config: &AdapterConfig, client_id: &str) -> Option<bool> {
    let url = endpoint(config, &format!("/torrents/{client_id}/metadata"));
    match send(config, http::request(Method::Get, url)).await {
        Ok(reply) if (200..300).contains(&reply.status) => {
            super::torrent_hash::private_flag(&reply.body)
        }
        Ok(reply) => {
            tracing::warn!(
                client_id,
                status = reply.status,
                "Could not read a torrent's file"
            );
            None
        }
        Err(error) => {
            tracing::warn!(client_id, %error, "Could not read a torrent's file");
            None
        }
    }
}

async fn control(config: &AdapterConfig, client_id: &str, action: &str) -> Result<(), ClientError> {
    let request = http::request(
        Method::Post,
        endpoint(config, &format!("/torrents/{client_id}/{action}")),
    )
    .raw_body(Vec::new(), None);
    let reply = send(config, request).await?;
    if (200..300).contains(&reply.status) {
        Ok(())
    } else {
        Err(api_error_from(&reply))
    }
}

#[async_trait]
impl DownloadClient for Rqbit {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        request_json(config, Method::Get, "/torrents", Vec::new()).await?;
        Ok(ClientInfo::new("rqbit"))
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        let (body, is_url) = match &input {
            TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
                (magnet.clone().into_bytes(), true)
            }
            TorrentInput::File(bytes) => (bytes.clone(), false),
        };
        let mut request = http::request(Method::Post, endpoint(config, "/torrents")).raw_body(
            body,
            Some(if is_url {
                "text/plain"
            } else {
                "application/x-bittorrent"
            }),
        );
        request.timeout = metadata_wait(config);
        for (key, value) in add_query(opts, is_url) {
            request = request.query(key, value);
        }
        let reply = match send(config, request).await {
            // rqbit answers an add only once it has the magnet's metadata, so
            // a timeout of a client that still answers is the torrent's.
            Err(ClientError::Timeout(_))
                if matches!(input, TorrentInput::Magnet(_))
                    && self.test_connection(config).await.is_ok() =>
            {
                return Err(ClientError::NoMetadata(
                    "nobody answered with the torrent's file list in time".to_owned(),
                ));
            }
            reply => reply?,
        };
        if !(200..300).contains(&reply.status) {
            return Err(api_error_from(&reply));
        }
        let response = reply.json().unwrap_or(Value::Null);
        let hash = extract_info_hash(&response)
            .ok_or_else(|| ClientError::parse_error("rqbit add response missing info_hash"))?;
        if let Some(only_files) = &opts.only_files
            && !only_files.is_empty()
            && let Some(files) = response.pointer("/details/files").and_then(Value::as_array)
        {
            let reported: Vec<u32> = files
                .iter()
                .enumerate()
                .filter(|(_, file)| file_included(file))
                .map(|(index, _)| index as u32)
                .collect();
            let mut wanted = only_files.clone();
            wanted.sort_unstable();
            if reported != wanted {
                // rqbit already had the torrent with another selection.
                self.set_file_selection(config, &hash, &wanted).await?;
            }
        }
        if opts.paused {
            let _ = self.pause_torrent(config, &hash).await;
        }
        Ok(hash)
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let (requested_at, started) = request_clock();
        let (_, details) = request_json(
            config,
            Method::Get,
            &format!("/torrents/{client_id}"),
            Vec::new(),
        )
        .await?;
        let (_, stats) = request_json(
            config,
            Method::Get,
            &format!("/torrents/{client_id}/stats/v1"),
            Vec::new(),
        )
        .await?;
        let read_at = ordered_read_at(config, requested_at, started);
        Ok(build_status(&details, &stats, read_at))
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let (requested_at, started) = request_clock();
        let (_, body) = request_json(
            config,
            Method::Get,
            "/torrents",
            vec![("with_stats".to_owned(), "true".to_owned())],
        )
        .await?;
        let read_at = ordered_read_at(config, requested_at, started);
        let torrents = body
            .get("torrents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let statuses: Vec<_> = torrents
            .iter()
            .map(|torrent| {
                build_status(
                    torrent,
                    torrent.get("stats").unwrap_or(&Value::Null),
                    read_at,
                )
            })
            .collect();
        Ok(super::helpers::filter_statuses(
            statuses,
            opts.filter.as_deref(),
        ))
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        let action = if opts.delete_files {
            "delete"
        } else {
            "forget"
        };
        control(config, client_id, action).await
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        control(config, client_id, "pause").await
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        control(config, client_id, "start").await
    }

    async fn list_files(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<Vec<String>, ClientError> {
        Ok(self
            .get_status(config, client_id)
            .await?
            .files
            .unwrap_or_default())
    }

    async fn list_torrent_files(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
    ) -> Result<TorrentListing, ClientError> {
        let (body, is_url) = match &input {
            TorrentInput::Magnet(text) | TorrentInput::Url(text) => {
                (text.clone().into_bytes(), true)
            }
            TorrentInput::File(bytes) => (bytes.clone(), false),
        };
        let mut request = http::request(Method::Post, endpoint(config, "/torrents")).raw_body(
            body,
            Some(if is_url {
                "text/plain"
            } else {
                "application/x-bittorrent"
            }),
        );
        request = request
            .query("is_url", is_url.to_string())
            .query("list_only", "true".to_owned());
        request.timeout = metadata_wait(config);
        let reply = send(config, request).await?;
        if !(200..300).contains(&reply.status) {
            return Err(api_error_from(&reply));
        }
        Ok(parse_listing(&reply.json().unwrap_or(Value::Null)))
    }

    async fn torrent_files(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<Vec<TorrentFile>, ClientError> {
        let get = |path: String| request_json(config, Method::Get, path, Vec::new());
        let (_, details) = get(format!("/torrents/{client_id}")).await?;
        let (_, stats) = get(format!("/torrents/{client_id}/stats/v1")).await?;
        Ok(parse_torrent_files(&details, &stats))
    }

    async fn set_file_selection(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        indexes: &[u32],
    ) -> Result<(), ClientError> {
        let request = RawRequest::post_json(
            endpoint(config, &format!("/torrents/{client_id}/update_only_files")),
            json!({ "only_files": indexes }),
            http::TIMEOUT,
        );
        let reply = send(config, request).await?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(api_error_from(&reply))
        }
    }
}
