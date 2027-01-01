//! `SABnzbd` API adapter (`Mydia.Downloads.Client.Sabnzbd`).

use async_trait::async_trait;
use mydia_net::{Method, RawRequest};
use serde_json::{Value, json};

use super::helpers::{self, BYTES_PER_MIB, parse_timestamp_unix};
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Sabnzbd;

fn api_url(config: &AdapterConfig) -> String {
    let base = config
        .url_base
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    format!("{}{base}/api", config.base_url())
}

fn required_key(config: &AdapterConfig) -> Result<&str, ClientError> {
    config
        .api_key()
        .ok_or_else(|| ClientError::invalid_config("API key is required for SABnzbd"))
}

fn api_key_rejected() -> ClientError {
    ClientError::authentication_failed(
        "SABnzbd rejected the API key. Use the API Key from SABnzbd's Config > General, not the NZB Key.",
    )
}

async fn get_json(
    config: &AdapterConfig,
    params: Vec<(String, String)>,
) -> Result<Value, ClientError> {
    let mut request = http::request(Method::Get, api_url(config));
    for (key, value) in params {
        request = request.query(key, value);
    }
    let reply = http::send(request).await?;
    if reply.status == 403 {
        return Err(api_key_rejected());
    }
    let text = String::from_utf8_lossy(&reply.body);
    if text.starts_with("API Key") {
        return Err(api_key_rejected());
    }
    if reply.status != 200 {
        return Err(http::status_error(&reply, "Unexpected response status"));
    }
    let body = serde_json::from_str::<Value>(&text)
        .map_err(|err| ClientError::parse_error(format!("Unexpected response body: {err}")))?;
    if let Some(error) = body.get("error").and_then(Value::as_str)
        && error.starts_with("API Key")
    {
        return Err(api_key_rejected());
    }
    Ok(body)
}

fn base_params(config: &AdapterConfig, mode: &str) -> Result<Vec<(String, String)>, ClientError> {
    Ok(vec![
        ("apikey".to_owned(), required_key(config)?.to_owned()),
        ("output".to_owned(), "json".to_owned()),
        ("mode".to_owned(), mode.to_owned()),
    ])
}

async fn list_queue_items(config: &AdapterConfig) -> Result<Vec<Value>, ClientError> {
    let body = get_json(config, base_params(config, "queue")?).await?;
    Ok(body
        .pointer("/queue/slots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

async fn list_history_items(config: &AdapterConfig) -> Result<Vec<Value>, ClientError> {
    let mut params = base_params(config, "history")?;
    params.push(("limit".to_owned(), "100".to_owned()));
    let body = get_json(config, params).await?;
    Ok(body
        .pointer("/history/slots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

fn resolve_priority(atom: Option<&str>, profile: &Value) -> Option<Value> {
    let default = match atom? {
        "verylow" => json!("-100"),
        "low" => json!("-1"),
        "normal" => json!("0"),
        "high" => json!("1"),
        "veryhigh" => json!("2"),
        _ => return None,
    };
    Some(helpers::resolve_priority(atom, profile, Some(default.clone())).unwrap_or(default))
}

fn map_priority_value(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `SABnzbd`'s `Status` constants (`sabnzbd/constants.py`). `Error` makes the
/// monitor blacklist the release and delete the download, so only a failed or
/// deleted job is one, and a state this list does not know is work in progress.
fn parse_state(status: &str) -> DownloadState {
    match status {
        "Downloading" | "Fetching" | "Queued" | "Grabbing" | "Propagating" | "Idle" => {
            DownloadState::Downloading
        }
        "Paused" => DownloadState::Paused,
        "Completed" => DownloadState::Completed,
        "Failed" | "Deleted" => DownloadState::Error,
        // Checking, QuickCheck, Verifying, Repairing, Extracting, Moving and
        // Running (the user's script).
        _ => DownloadState::Checking,
    }
}

fn parse_size_mb(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n
            .as_f64()
            .map_or(0.0, |v| if n.is_i64() { v / 1_048_576.0 } else { v }),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn parse_eta_text(value: Option<&Value>) -> Option<i64> {
    let text = value?.as_str()?;
    let parts: Vec<_> = text.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let s: i64 = parts[2].parse().ok()?;
    Some(h * 3600 + m * 60 + s)
}

fn parse_item_status(item: &Value) -> DownloadStatus {
    let nzo_id = item.get("nzo_id").and_then(Value::as_str).unwrap_or("");
    let filename = item.get("filename").and_then(Value::as_str).unwrap_or("");
    let status = item
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("Unknown");
    let size_mb = parse_size_mb(item.get("mb").or_else(|| item.get("size")));
    let mb_left = parse_size_mb(item.get("mbleft").or_else(|| item.get("mb_left")));
    let downloaded_mb = size_mb - mb_left;
    let size_bytes = (size_mb * BYTES_PER_MIB as f64).round() as i64;
    let downloaded_bytes = (downloaded_mb * BYTES_PER_MIB as f64).round() as i64;
    let progress = if size_mb > 0.0 {
        downloaded_mb / size_mb * 100.0
    } else {
        0.0
    };
    let speed_kb = match item.get("kbpersec") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    };
    let storage = item
        .get("storage")
        .or_else(|| item.get("path"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let added_at = parse_timestamp_unix(item.get("added"));
    let completed_at = if status == "Completed" {
        parse_timestamp_unix(item.get("completed"))
    } else {
        None
    };
    let mut download = DownloadStatus::new(nzo_id, filename, parse_state(status));
    download.progress = progress;
    download.download_speed = (speed_kb * 1024.0).round() as i64;
    download.downloaded = downloaded_bytes;
    download.size = size_bytes;
    download.eta = parse_eta_text(item.get("timeleft"));
    download.save_path = storage;
    download.added_at = added_at;
    download.completed_at = completed_at;
    download
}

fn normalize_title(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn sanitize_filename_title(title: Option<&str>) -> Option<String> {
    let title = title?.trim();
    let sanitized: String = title
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    (!sanitized.is_empty()).then_some(sanitized)
}

fn nzb_filename(title: Option<&str>) -> String {
    sanitize_filename_title(title).map_or_else(|| "upload.nzb".to_owned(), |t| format!("{t}.nzb"))
}

async fn queue_action(
    config: &AdapterConfig,
    name: &str,
    client_id: &str,
) -> Result<(), ClientError> {
    let mut params = base_params(config, "queue")?;
    params.push(("name".to_owned(), name.to_owned()));
    params.push(("value".to_owned(), client_id.to_owned()));
    let body = get_json(config, params).await?;
    if body.get("status").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(ClientError::api_error(format!(
            "Failed to {} download",
            if name == "pause" { "pause" } else { "resume" }
        )))
    }
}

#[async_trait]
impl DownloadClient for Sabnzbd {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Nzb]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        required_key(config)?;
        let body = get_json(config, base_params(config, "version")?).await?;
        if !body.is_object() {
            return Err(ClientError::parse_error("Unexpected response status"));
        }
        let version = body
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let mut queue = base_params(config, "queue")?;
        queue.push(("limit".to_owned(), "1".to_owned()));
        let queue_body = get_json(config, queue).await?;
        if !queue_body.get("queue").is_some_and(Value::is_object) {
            return Err(ClientError::parse_error("Unexpected queue response"));
        }
        Ok(ClientInfo::new(version).with_api_version("1.0"))
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        required_key(config)?;
        match input {
            TorrentInput::Magnet(_) => Err(ClientError::invalid_torrent(
                "SABnzbd does not support magnet links (Usenet client)",
            )),
            TorrentInput::Url(url) => {
                let mut params = base_params(config, "addurl")?;
                params.push(("name".to_owned(), url));
                if let Some(category) = opts.category.as_deref().filter(|v| !v.is_empty()) {
                    params.push(("cat".to_owned(), category.to_owned()));
                }
                if let Some(priority) = resolve_priority(
                    helpers::priority_atom_from_opts(opts),
                    &config.priority_profile,
                )
                .and_then(|v| map_priority_value(&v))
                {
                    params.push(("priority".to_owned(), priority));
                }
                if let Some(title) = normalize_title(opts.title.as_deref()) {
                    params.push(("nzbname".to_owned(), title));
                }
                let body = get_json(config, params).await?;
                nzo_id_from(&body, "Failed to add NZB")
            }
            TorrentInput::File(bytes) => {
                let mut params = base_params(config, "addfile")?;
                if let Some(category) = opts.category.as_deref().filter(|v| !v.is_empty()) {
                    params.push(("cat".to_owned(), category.to_owned()));
                }
                if let Some(priority) = resolve_priority(
                    helpers::priority_atom_from_opts(opts),
                    &config.priority_profile,
                )
                .and_then(|v| map_priority_value(&v))
                {
                    params.push(("priority".to_owned(), priority));
                }
                let title = normalize_title(opts.title.as_deref());
                if let Some(title) = &title {
                    params.push(("nzbname".to_owned(), title.clone()));
                }
                let filename = nzb_filename(title.as_deref());
                let (multipart, content_type) = http::Multipart::new()
                    .file("nzbfile", &filename, "application/x-nzb", &bytes)
                    .finish();
                let mut request = RawRequest::method(Method::Post, api_url(config), http::TIMEOUT)
                    .raw_body(multipart, Some(content_type.as_str()));
                for (key, value) in params {
                    request = request.query(key, value);
                }
                let reply = http::send(request).await?;
                if reply.status == 403 {
                    return Err(api_key_rejected());
                }
                if reply.status != 200 {
                    return Err(http::status_error(&reply, "Failed to add NZB"));
                }
                let body = http::json_body(&reply)?;
                nzo_id_from(&body, "Failed to add NZB")
            }
        }
    }

    async fn default_save_path(
        &self,
        config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        let mut params = base_params(config, "fullstatus")?;
        // The dashboard looks up the public address and measures the disks.
        params.push(("skip_dashboard".to_owned(), "1".to_owned()));
        let body = get_json(config, params).await?;
        Ok(body
            .pointer("/status/completedir")
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        required_key(config)?;
        let mut items = list_queue_items(config).await?;
        items.extend(list_history_items(config).await?);
        items
            .iter()
            .find(|item| item.get("nzo_id").and_then(Value::as_str) == Some(client_id))
            .map(parse_item_status)
            .ok_or_else(|| ClientError::not_found("Download not found"))
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        required_key(config)?;
        let mut items = list_queue_items(config).await?;
        items.extend(list_history_items(config).await?);
        let allowed = |item: &Value| -> bool {
            let status = item.get("status").and_then(Value::as_str).unwrap_or("");
            let state = parse_state(status);
            match opts.filter.as_deref() {
                None | Some("all") => true,
                Some("downloading") => state == DownloadState::Downloading,
                Some("paused") => state == DownloadState::Paused,
                Some("completed") => state == DownloadState::Completed,
                Some("active") => {
                    status != "Queued"
                        && matches!(state, DownloadState::Downloading | DownloadState::Checking)
                }
                _ => true,
            }
        };
        Ok(items
            .iter()
            .filter(|item| allowed(item))
            .map(parse_item_status)
            .collect())
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        required_key(config)?;
        let mut params = base_params(config, "queue")?;
        params.push(("name".to_owned(), "delete".to_owned()));
        params.push(("value".to_owned(), client_id.to_owned()));
        params.push((
            "del_files".to_owned(),
            if opts.delete_files { "1" } else { "0" }.to_owned(),
        ));
        let body = get_json(config, params).await?;
        if body.get("status").and_then(Value::as_bool) == Some(true) {
            return Ok(());
        }
        let mut history = base_params(config, "history")?;
        history.push(("name".to_owned(), "delete".to_owned()));
        history.push(("value".to_owned(), client_id.to_owned()));
        history.push((
            "del_files".to_owned(),
            if opts.delete_files { "1" } else { "0" }.to_owned(),
        ));
        let body = get_json(config, history).await?;
        if body.get("status").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(ClientError::not_found(
                "Download not found in queue or history",
            ))
        }
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        required_key(config)?;
        queue_action(config, "pause", client_id).await
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        required_key(config)?;
        queue_action(config, "resume", client_id).await
    }
}

fn nzo_id_from(body: &Value, context: &str) -> Result<String, ClientError> {
    if let Some(id) = body
        .get("nzo_ids")
        .and_then(Value::as_array)
        .and_then(|ids| ids.first())
        .and_then(Value::as_str)
    {
        return Ok(id.to_owned());
    }
    if body.get("status").and_then(Value::as_bool) == Some(false) {
        let error = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("Unknown error");
        Err(ClientError::api_error(format!("{context}: {error}")))
    } else {
        Err(ClientError::api_error("Invalid response from SABnzbd"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_failed_or_deleted_job_is_an_error() {
        let of = |statuses: &[&str], state| {
            for status in statuses {
                assert_eq!(parse_state(status), state, "{status}");
            }
        };
        of(
            &[
                "Downloading",
                "Fetching",
                "Queued",
                "Grabbing",
                "Propagating",
            ],
            DownloadState::Downloading,
        );
        of(
            &[
                "Checking",
                "QuickCheck",
                "Verifying",
                "Repairing",
                "Extracting",
                "Moving",
                "Running",
                "A state of a later version",
            ],
            DownloadState::Checking,
        );
        of(&["Completed"], DownloadState::Completed);
        of(&["Failed", "Deleted"], DownloadState::Error);
    }
}
