//! `NZBGet` JSON-RPC adapter (`Mydia.Downloads.Client.Nzbget`).

use async_trait::async_trait;
use base64::Engine as _;
use mydia_net::{Method, RawRequest};
use serde_json::{Value, json};

use super::helpers::{self, parse_timestamp_unix};
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Nzbget;

fn rpc_url(config: &AdapterConfig) -> String {
    let base = config
        .url_base
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    format!("{}{base}/jsonrpc", config.base_url())
}

fn auth_header(config: &AdapterConfig) -> Result<String, ClientError> {
    let username = config
        .username
        .as_deref()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ClientError::invalid_config("Username and password are required for NZBGet")
        })?;
    let password = config.password.as_deref().unwrap_or("");
    if password.is_empty() {
        return Err(ClientError::invalid_config(
            "Username and password are required for NZBGet",
        ));
    }
    http::basic_auth(Some(username), Some(password))
        .ok_or_else(|| ClientError::invalid_config("Invalid NZBGet credentials"))
}

async fn rpc_call(
    config: &AdapterConfig,
    method: &str,
    params: Value,
) -> Result<Value, ClientError> {
    let auth = auth_header(config)?;
    let body = json!({
        "jsonrpc": "2.0",
        "method": method,
        "params": params,
        "id": 1,
    });
    let request =
        RawRequest::post_json(rpc_url(config), body, http::TIMEOUT).header("authorization", auth);
    let reply = http::send(request).await?;
    if reply.status == 401 {
        return Err(ClientError::authentication_failed(
            "Invalid username or password",
        ));
    }
    if reply.status != 200 {
        return Err(http::status_error(&reply, "Unexpected response status"));
    }
    let body = http::json_body(&reply)?;
    if let Some(result) = body.get("result") {
        return Ok(result.clone());
    }
    if let Some(error) = body.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Unknown RPC error");
        return Err(ClientError::api_error(format!("RPC error: {message}")));
    }
    Err(ClientError::parse_error("Invalid JSON-RPC response"))
}

fn map_priority(atom: Option<&str>, profile: &Value) -> Value {
    let Some(atom) = atom else {
        return json!(0);
    };
    let default = match atom {
        "verylow" => json!(-100),
        "low" => json!(-50),
        "normal" => json!(0),
        "high" => json!(50),
        "veryhigh" => json!(100),
        _ => return json!(0),
    };
    helpers::resolve_priority(Some(atom), profile, Some(default.clone())).unwrap_or(default)
}

fn class(status: &str) -> &str {
    status.split('/').next().unwrap_or("")
}

/// The states of `listgroups` and the `TOTAL/DETAIL` ones of `history`, as
/// `NZBGet`'s API documentation lists them. `Error` blames the release: the
/// monitor blacklists it and deletes the download. So only what a different
/// release can fix is one, and a state this list does not know is work in
/// progress.
fn parse_state(status: &str) -> DownloadState {
    match status {
        // The files are there; only the user's own script failed.
        "WARNING/SCRIPT"
        // Slightly damaged, without archives or repair files: as delivered as
        // it will get.
        | "WARNING/HEALTH" => return DownloadState::Completed,
        // A locked archive, damage NZBGet is set not to repair, and a link
        // that led to something else than an NZB.
        "WARNING/PASSWORD" | "WARNING/DAMAGED" | "WARNING/REPAIRABLE" | "WARNING/SKIPPED" => {
            return DownloadState::Error;
        }
        _ => {}
    }
    match class(status) {
        "DOWNLOADING" | "FETCHING" | "QUEUED" => DownloadState::Downloading,
        "PAUSED" => DownloadState::Paused,
        "SUCCESS" => DownloadState::Completed,
        "DELETED" | "FAILURE" => DownloadState::Error,
        // PP_QUEUED, LOADING_PARS, VERIFYING_SOURCES, REPAIRING,
        // VERIFYING_REPAIRED, RENAMING, UNPACKING, MOVING, the *_RENAMING
        // steps, EXECUTING_SCRIPT and PP_FINISHED; also WARNING/SPACE, a full
        // disk, which another release would run into too.
        _ => DownloadState::Checking,
    }
}

fn parse_item_status(item: &Value) -> DownloadStatus {
    let id = item
        .get("NZBID")
        .or_else(|| item.get("ID"))
        .map(|v| match v {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let name = item
        .get("NZBName")
        .or_else(|| item.get("Name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let status = item
        .get("Status")
        .and_then(Value::as_str)
        .unwrap_or("UNKNOWN");
    let file_size_bytes = helpers::parse_size_mb_to_bytes(item.get("FileSizeMB"));
    let remaining_bytes = helpers::parse_size_mb_to_bytes(item.get("RemainingSizeMB"));
    let downloaded = file_size_bytes - remaining_bytes;
    let progress = if file_size_bytes > 0 {
        downloaded as f64 / file_size_bytes as f64 * 100.0
    } else {
        0.0
    };
    let speed = item
        .get("DownloadRate")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let eta = if speed > 0 {
        Some(remaining_bytes / speed)
    } else {
        None
    };
    let dest_dir = item
        .get("DestDir")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let added_at = parse_timestamp_unix(item.get("MinPostTime"));
    let completed_at = if parse_state(status) == DownloadState::Completed {
        parse_timestamp_unix(item.get("HistoryTime"))
    } else {
        None
    };
    let mut download = DownloadStatus::new(id, name, parse_state(status));
    download.progress = progress;
    download.download_speed = speed;
    download.downloaded = downloaded;
    download.size = file_size_bytes;
    download.eta = eta;
    download.save_path = dest_dir;
    download.added_at = added_at;
    download.completed_at = completed_at;
    download
}

async fn list_groups(config: &AdapterConfig) -> Result<Vec<Value>, ClientError> {
    match rpc_call(config, "listgroups", json!([])).await? {
        Value::Array(groups) => Ok(groups),
        _ => Err(ClientError::api_error("Invalid listgroups response")),
    }
}

async fn list_history(config: &AdapterConfig) -> Result<Vec<Value>, ClientError> {
    match rpc_call(config, "history", json!([false])).await? {
        Value::Array(history) => Ok(history),
        _ => Err(ClientError::api_error("Invalid history response")),
    }
}

fn parse_nzb_id(client_id: &str) -> Result<i64, ClientError> {
    client_id
        .parse::<i64>()
        .map_err(|_| ClientError::invalid_torrent("Invalid NZB ID format"))
}

async fn edit_queue(
    config: &AdapterConfig,
    command: &str,
    nzb_id: i64,
) -> Result<bool, ClientError> {
    match rpc_call(config, "editqueue", json!([command, 0, "", [nzb_id]])).await? {
        Value::Bool(value) => Ok(value),
        _ => Err(ClientError::api_error("Invalid editqueue response")),
    }
}

#[async_trait]
impl DownloadClient for Nzbget {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Nzb]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        auth_header(config)?;
        match rpc_call(config, "version", json!([])).await? {
            Value::String(version) => Ok(ClientInfo::new(version).with_api_version("JSON-RPC 2.0")),
            _ => Err(ClientError::api_error("Unexpected version response")),
        }
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        auth_header(config)?;
        let bytes = match input {
            TorrentInput::Magnet(_) => {
                return Err(ClientError::invalid_torrent(
                    "NZBGet does not support magnet links (Usenet client)",
                ));
            }
            TorrentInput::File(bytes) => bytes,
            TorrentInput::Url(url) => {
                let reply =
                    http::send_with(&config.indexer_net()?, http::request(Method::Get, url))
                        .await?;
                if reply.status != 200 {
                    return Err(ClientError::api_error(format!(
                        "Failed to fetch NZB from URL: HTTP {}",
                        reply.status
                    )));
                }
                reply.body
            }
        };
        let filename = opts
            .title
            .as_deref()
            .map_or_else(|| "upload.nzb".to_owned(), |t| format!("{t}.nzb"));
        let content = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let category = opts.category.clone().unwrap_or_default();
        let priority = map_priority(
            helpers::priority_atom_from_opts(opts),
            &config.priority_profile,
        );
        let params = json!([
            filename,
            content,
            category,
            priority,
            false,
            opts.paused,
            "",
            0,
            "SCORE"
        ]);
        match rpc_call(config, "append", params).await? {
            Value::Number(number) => Ok(number.to_string()),
            _ => Err(ClientError::api_error("Failed to add NZB")),
        }
    }

    async fn default_save_path(
        &self,
        config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        let options = rpc_call(config, "config", json!([])).await?;
        Ok(options
            .as_array()
            .into_iter()
            .flatten()
            .find(|option| option.get("Name").and_then(Value::as_str) == Some("DestDir"))
            .and_then(|option| option.get("Value").and_then(Value::as_str))
            .map(str::to_owned))
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        auth_header(config)?;
        let nzb_id = parse_nzb_id(client_id)?;
        let mut items = list_groups(config).await?;
        items.extend(list_history(config).await?);
        items
            .iter()
            .find(|item| {
                item.get("NZBID")
                    .or_else(|| item.get("ID"))
                    .and_then(Value::as_i64)
                    == Some(nzb_id)
            })
            .map(parse_item_status)
            .ok_or_else(|| ClientError::not_found("Download not found"))
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        auth_header(config)?;
        let mut items = list_groups(config).await?;
        items.extend(list_history(config).await?);
        let allowed = |item: &Value| -> bool {
            let status = item.get("Status").and_then(Value::as_str).unwrap_or("");
            let state = parse_state(status);
            match opts.filter.as_deref() {
                None | Some("all") => true,
                Some("downloading") => state == DownloadState::Downloading,
                Some("paused") => state == DownloadState::Paused,
                Some("completed") => state == DownloadState::Completed,
                Some("active") => {
                    status != "QUEUED"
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
        auth_header(config)?;
        let nzb_id = parse_nzb_id(client_id)?;
        if edit_queue(config, "GroupDelete", nzb_id).await? {
            return Ok(());
        }
        match rpc_call(config, "history", json!(["delete", 0, "", [nzb_id]])).await? {
            Value::Bool(true) => {
                if opts.delete_files {
                    let _ = rpc_call(config, "history", json!(["finaldelete", 0, "", [nzb_id]]))
                        .await?;
                }
                Ok(())
            }
            _ => Err(ClientError::not_found(
                "Download not found in queue or history",
            )),
        }
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        auth_header(config)?;
        let nzb_id = parse_nzb_id(client_id)?;
        if edit_queue(config, "GroupPause", nzb_id).await? {
            Ok(())
        } else {
            Err(ClientError::api_error(
                "Failed to pause download (not in queue)",
            ))
        }
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        auth_header(config)?;
        let nzb_id = parse_nzb_id(client_id)?;
        if edit_queue(config, "GroupResume", nzb_id).await? {
            Ok(())
        } else {
            Err(ClientError::api_error(
                "Failed to resume download (not in queue)",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_processing_is_not_a_failure() {
        for status in [
            "PP_QUEUED",
            "LOADING_PARS",
            "VERIFYING_SOURCES",
            "REPAIRING",
            "VERIFYING_REPAIRED",
            "RENAMING",
            "UNPACKING",
            "MOVING",
            "POST_UNPACK_RENAMING",
            "POST_DOWNLOAD_RENAMING",
            "EXECUTING_SCRIPT",
            "PP_FINISHED",
            "A_STATE_OF_A_LATER_VERSION",
            "WARNING/SPACE",
        ] {
            assert_eq!(parse_state(status), DownloadState::Checking, "{status}");
        }
    }

    #[test]
    fn only_a_release_at_fault_is_an_error() {
        for status in [
            "FAILURE/PAR",
            "FAILURE/UNPACK",
            "DELETED/HEALTH",
            "WARNING/PASSWORD",
            "WARNING/DAMAGED",
            "WARNING/REPAIRABLE",
            "WARNING/SKIPPED",
        ] {
            assert_eq!(parse_state(status), DownloadState::Error, "{status}");
        }
        for status in ["SUCCESS/ALL", "WARNING/SCRIPT", "WARNING/HEALTH"] {
            assert_eq!(parse_state(status), DownloadState::Completed, "{status}");
        }
    }

    #[test]
    fn a_delivered_download_with_a_failed_script_has_a_completion_time() {
        let item = json!({"NZBID": 1, "Status": "WARNING/SCRIPT", "HistoryTime": 1_700_000_000});
        assert!(parse_item_status(&item).completed_at.is_some());
    }
}
