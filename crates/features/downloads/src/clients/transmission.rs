//! Transmission RPC adapter (`Mydia.Downloads.Client.Transmission`).

use async_trait::async_trait;
use base64::Engine as _;
use mydia_net::RawRequest;
use serde_json::{Value, json};

use super::helpers::{self, parse_non_negative_i64, parse_timestamp_unix};
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Transmission;

const FIELDS: &[&str] = &[
    "id",
    "hashString",
    "name",
    "status",
    "percentDone",
    "rateDownload",
    "rateUpload",
    "downloadedEver",
    "uploadedEver",
    "totalSize",
    "eta",
    "uploadRatio",
    "downloadDir",
    "addedDate",
    "doneDate",
    "secondsSeeding",
    "labels",
    "files",
    "isPrivate",
    "seedRatioMode",
    "seedIdleMode",
];

fn rpc_url(config: &AdapterConfig) -> String {
    let path = config
        .setting_str("rpc_path")
        .unwrap_or("/transmission/rpc");
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    format!("{}{path}", config.base_url())
}

fn auth_header(config: &AdapterConfig) -> Option<String> {
    http::basic_auth(
        config.username.as_deref(),
        config.password.as_deref().or(Some("")),
    )
}

async fn rpc_call(
    config: &AdapterConfig,
    method: &str,
    arguments: Value,
) -> Result<Value, ClientError> {
    let body = json!({
        "method": method,
        "arguments": arguments,
        "tag": 1,
    });
    let mut session_id: Option<String> = None;
    for _ in 0..2 {
        let mut request = RawRequest::post_json(rpc_url(config), body.clone(), http::TIMEOUT);
        if let Some(auth) = auth_header(config) {
            request = request.header("authorization", auth);
        }
        if let Some(session) = &session_id {
            request = request.header("x-transmission-session-id", session.clone());
        }
        let reply = http::send(request).await?;
        match reply.status {
            409 => {
                session_id = reply.header("x-transmission-session-id").map(str::to_owned);
                if session_id.is_none() {
                    return Err(ClientError::api_error(
                        "Failed to extract session ID from 409 response",
                    ));
                }
            }
            200 => return http::json_body(&reply),
            401 => {
                return Err(ClientError::authentication_failed(
                    "Invalid username or password",
                ));
            }
            _ => return Err(http::status_error(&reply, "Unexpected response status")),
        }
    }
    Err(ClientError::api_error(
        "Transmission session could not be established",
    ))
}

/// Whether the torrent is seeding on the global limits, rather than on its own
/// limit or told to seed regardless of any (which is left to the user).
fn seeds_on_global_limits(torrent: &Value) -> bool {
    let global = |key: &str| torrent.get(key).and_then(Value::as_i64) == Some(0);
    parse_state(torrent.get("status").and_then(Value::as_i64)) == DownloadState::Seeding
        && global("seedRatioMode")
        && global("seedIdleMode")
}

/// Whether neither global limit is on, so nothing stops a torrent that uses
/// them. `false` when Transmission does not say.
async fn no_global_limits(config: &AdapterConfig) -> bool {
    match rpc_call(config, "session-get", json!({})).await {
        Ok(reply) => {
            let off = |key: &str| {
                reply
                    .pointer("/arguments")
                    .and_then(|arguments| arguments.get(key))
                    .and_then(Value::as_bool)
                    == Some(false)
            };
            off("seedRatioLimited") && off("idle-seeding-limit-enabled")
        }
        Err(error) => {
            tracing::warn!(%error, "Could not read Transmission's seeding limits");
            false
        }
    }
}

fn result_error(result: &str, context: &str) -> ClientError {
    if result == "success" {
        ClientError::api_error(context)
    } else {
        ClientError::api_error(format!("{context}: {result}"))
    }
}

fn parse_state(status: Option<i64>) -> DownloadState {
    match status {
        Some(0) => DownloadState::Paused,
        Some(1 | 2) => DownloadState::Checking,
        Some(3 | 4) => DownloadState::Downloading,
        Some(5 | 6) => DownloadState::Seeding,
        _ => DownloadState::Error,
    }
}

fn parse_labels(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(Value::as_str)
                .filter(|label| !label.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_torrent(torrent: &Value) -> DownloadStatus {
    let download_dir = torrent
        .get("downloadDir")
        .and_then(Value::as_str)
        .unwrap_or("");
    let name = torrent.get("name").and_then(Value::as_str).unwrap_or("");
    let save_path = if !download_dir.is_empty() && !name.is_empty() {
        format!(
            "{}/{}",
            download_dir.trim_end_matches('/'),
            name.trim_start_matches('/')
        )
    } else {
        download_dir.to_owned()
    };
    let files = torrent
        .get("files")
        .and_then(Value::as_array)
        .and_then(|files| {
            let paths: Vec<String> = files
                .iter()
                .filter_map(|file| file.get("name").and_then(Value::as_str))
                .filter(|p| !p.is_empty())
                .map(|path| {
                    format!(
                        "{}/{}",
                        download_dir.trim_end_matches('/'),
                        path.trim_start_matches('/')
                    )
                })
                .collect();
            (!paths.is_empty()).then_some(paths)
        });
    let mut status = DownloadStatus::new(
        torrent
            .get("hashString")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        name.to_owned(),
        parse_state(torrent.get("status").and_then(Value::as_i64)),
    );
    status.progress = helpers::value_f64(torrent, "percentDone") * 100.0;
    status.download_speed = torrent
        .get("rateDownload")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.upload_speed = torrent
        .get("rateUpload")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.downloaded = torrent
        .get("downloadedEver")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.uploaded = torrent
        .get("uploadedEver")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.size = torrent
        .get("totalSize")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.eta = torrent
        .get("eta")
        .and_then(Value::as_i64)
        .filter(|v| *v >= 0);
    status.ratio = helpers::value_f64(torrent, "uploadRatio");
    status.save_path = save_path;
    status.files = files;
    status.added_at = parse_timestamp_unix(torrent.get("addedDate"));
    status.completed_at = parse_timestamp_unix(torrent.get("doneDate"));
    status.seeding_time = parse_non_negative_i64(torrent.get("secondsSeeding"));
    status.categories = parse_labels(torrent.get("labels"));
    status.private = torrent.get("isPrivate").and_then(Value::as_bool);
    status
}

fn add_arguments(input: &TorrentInput, opts: &AddOptions, config: &AdapterConfig) -> Value {
    let args = match input {
        TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
            json!({ "filename": magnet })
        }
        TorrentInput::File(bytes) => {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            json!({ "metainfo": encoded })
        }
    };
    let mut object = args.as_object().cloned().unwrap_or_default();
    if let Some(path) = &opts.save_path {
        object.insert("download-dir".into(), json!(path));
    }
    if opts.paused {
        object.insert("paused".into(), json!(true));
    }
    let labels: Vec<String> = if opts.tags.is_empty() {
        opts.category
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(|v| vec![v.to_owned()])
            .unwrap_or_default()
    } else {
        opts.tags.clone()
    };
    if !labels.is_empty() {
        object.insert("labels".into(), json!(labels));
    }
    if let Some(priority) = helpers::resolve_priority(
        helpers::priority_atom_from_opts(opts),
        &config.priority_profile,
        None,
    ) {
        object.insert("bandwidthPriority".into(), priority);
    }
    Value::Object(object)
}

#[async_trait]
impl DownloadClient for Transmission {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let reply = rpc_call(config, "session-get", json!({})).await?;
        let version = reply
            .pointer("/arguments/version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let rpc_version = reply.pointer("/arguments/rpc-version").map_or_else(
            || "unknown".to_owned(),
            |v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
        );
        let mut info = ClientInfo::new(version);
        info.rpc_version = Some(rpc_version);
        Ok(info)
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        // Elixir sends magnet/URL/metainfo to the RPC and takes the hash from
        // the `torrent-added`/`torrent-duplicate` response; it never extracts
        // the hash locally, so a URL grab is fetched by Transmission, not Mydia.
        let arguments = add_arguments(&input, opts, config);
        let reply = rpc_call(config, "torrent-add", arguments).await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result != "success" {
            return Err(ClientError::api_error(format!(
                "Failed to add torrent: {result}"
            )));
        }
        let added = reply
            .pointer("/arguments/torrent-added/hashString")
            .or_else(|| reply.pointer("/arguments/torrent-duplicate/hashString"))
            .and_then(Value::as_str)
            .filter(|hash| !hash.is_empty());
        match added {
            Some(hash) => Ok(hash.to_owned()),
            None => Err(ClientError::api_error(
                "Failed to add torrent: response did not include a torrent hash",
            )),
        }
    }

    async fn default_save_path(
        &self,
        config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        let reply = rpc_call(config, "session-get", json!({})).await?;
        Ok(reply
            .pointer("/arguments/download-dir")
            .and_then(Value::as_str)
            .map(str::to_owned))
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let reply = rpc_call(
            config,
            "torrent-get",
            json!({ "ids": [client_id], "fields": FIELDS }),
        )
        .await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result != "success" {
            return Err(result_error(result, "Failed to get torrent status"));
        }
        match reply
            .pointer("/arguments/torrents")
            .and_then(Value::as_array)
            .and_then(|torrents| torrents.first())
        {
            Some(torrent) => {
                let mut status = parse_torrent(torrent);
                status.seeds_without_limit =
                    seeds_on_global_limits(torrent) && no_global_limits(config).await;
                Ok(status)
            }
            None => Err(ClientError::not_found("Torrent not found")),
        }
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let reply = rpc_call(config, "torrent-get", json!({ "fields": FIELDS })).await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result != "success" {
            return Err(result_error(result, "Failed to list torrents"));
        }
        let torrents = reply
            .pointer("/arguments/torrents")
            .and_then(Value::as_array)
            .ok_or_else(|| ClientError::parse_error("Unexpected response body"))?;
        let statuses: Vec<_> = torrents.iter().map(parse_torrent).collect();
        Ok(helpers::filter_statuses(statuses, opts.filter.as_deref()))
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        let reply = rpc_call(
            config,
            "torrent-remove",
            json!({ "ids": [client_id], "delete-local-data": opts.delete_files }),
        )
        .await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result == "success" {
            Ok(())
        } else {
            Err(result_error(result, "Failed to remove torrent"))
        }
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        let reply = rpc_call(config, "torrent-stop", json!({ "ids": [client_id] })).await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result == "success" {
            Ok(())
        } else {
            Err(result_error(result, "Failed to pause torrent"))
        }
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        let reply = rpc_call(config, "torrent-start", json!({ "ids": [client_id] })).await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result == "success" {
            Ok(())
        } else {
            Err(result_error(result, "Failed to resume torrent"))
        }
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

    async fn set_share_limits(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        ratio: Option<f64>,
        _seed_time: Option<i64>,
    ) -> Result<(), ClientError> {
        let Some(ratio) = ratio else {
            return Ok(());
        };
        let reply = rpc_call(
            config,
            "torrent-set",
            json!({
                "ids": [client_id],
                "seedRatioLimit": ratio,
                "seedRatioMode": 1,
            }),
        )
        .await?;
        let result = reply
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("success");
        if result == "success" {
            Ok(())
        } else {
            Err(result_error(result, "Failed to set share limits"))
        }
    }
}
