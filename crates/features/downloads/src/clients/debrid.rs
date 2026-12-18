//! Debrid download adapter (`Mydia.Downloads.Client.Debrid`), dispatching to
//! Real-Debrid, `AllDebrid`, Premiumize and `TorBox`.
//!
//! SIMPLIFIED(debrid): the provider-side submission/polling/removal and
//! credential checks are ported, but Mydia's local fetcher that streams a
//! ready provider link into staging (`Client.Debrid.Fetcher`), the persisted
//! URL metadata and per-token rate limiting are not ported yet. A ready job
//! therefore reports `:queued` with no `save_path`, as Elixir does before its
//! fetcher claims the job.

use async_trait::async_trait;
use mydia_net::{Method, RawRequest};
use serde_json::{Value, json};

use super::helpers;
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub struct Debrid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    RealDebrid,
    AllDebrid,
    Premiumize,
    TorBox,
}

impl Provider {
    fn parse(config: &AdapterConfig) -> Result<Self, ClientError> {
        match config.setting_str("provider") {
            Some("real_debrid") => Ok(Self::RealDebrid),
            Some("all_debrid") => Ok(Self::AllDebrid),
            Some("premiumize") => Ok(Self::Premiumize),
            Some("tor_box") => Ok(Self::TorBox),
            Some(other) => Err(ClientError::invalid_config(format!(
                "unknown debrid provider: {other:?} (must be one of: real_debrid, all_debrid, premiumize, tor_box)"
            ))),
            None => Err(ClientError::invalid_config(
                "debrid config is missing connection_settings[\"provider\"]",
            )),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::RealDebrid => "Real-Debrid",
            Self::AllDebrid => "AllDebrid",
            Self::Premiumize => "Premiumize",
            Self::TorBox => "TorBox",
        }
    }

    fn base_url(self, config: &AdapterConfig) -> String {
        let default = match self {
            Self::RealDebrid => "https://api.real-debrid.com/rest/1.0",
            Self::AllDebrid => "https://api.alldebrid.com",
            Self::Premiumize => "https://www.premiumize.me/api",
            Self::TorBox => "https://api.torbox.app/v1/api",
        };
        config.provider_base_url(default)
    }
}

fn api_key(config: &AdapterConfig) -> Result<&str, ClientError> {
    config
        .api_key()
        .ok_or_else(|| ClientError::invalid_config("API key is required for debrid clients"))
}

fn auth_headers(
    config: &AdapterConfig,
    mut request: RawRequest,
) -> Result<RawRequest, ClientError> {
    let key = api_key(config)?;
    request = request.header("authorization", format!("Bearer {key}"));
    Ok(request)
}

fn status_from_reply(reply: &mydia_net::RawReply, provider: Provider) -> ClientError {
    match reply.status {
        401 | 403 => {
            ClientError::authentication_failed(format!("{} rejected the API key", provider.label()))
        }
        404 => ClientError::not_found("Resource not found"),
        429 => ClientError::api_error(format!("{} rate-limited", provider.label())),
        503 => ClientError::network_error(format!("{} upstream unavailable", provider.label())),
        status if status >= 500 => {
            ClientError::network_error(format!("{} upstream error {status}", provider.label()))
        }
        status => ClientError::api_error(format!("{} HTTP {status}", provider.label())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobState {
    Queued,
    Downloading,
    Finalizing,
    Ready,
    Error,
}

#[derive(Debug, Clone)]
struct ProviderJob {
    provider_id: String,
    state: JobState,
    progress: f64,
    name: String,
    total_bytes: i64,
    failure_category: Option<&'static str>,
    failure_detail: Option<String>,
    #[allow(dead_code, reason = "kept for provider-specific follow-up work")]
    raw: Value,
}

impl ProviderJob {
    fn status(&self) -> DownloadStatus {
        let mut status = DownloadStatus::new(
            self.provider_id.clone(),
            self.name.clone(),
            DownloadState::Unknown,
        );
        status.size = self.total_bytes;
        status.progress = self.progress.clamp(0.0, 100.0);
        match self.state {
            JobState::Queued => {
                status.state = DownloadState::Queued;
                status.progress = 0.0;
            }
            JobState::Downloading => {
                status.state = DownloadState::Downloading;
                status.downloaded = if self.total_bytes > 0 {
                    (self.total_bytes as f64 * status.progress / 100.0) as i64
                } else {
                    0
                };
            }
            JobState::Finalizing => {
                status.state = DownloadState::Checking;
                status.progress = 0.0;
            }
            JobState::Ready => {
                // The local fetcher is not ported yet, so the bytes are not
                // on this host: Elixir also reports :queued until its fetcher
                // finishes writing a save_path.
                status.state = DownloadState::Queued;
                status.progress = 0.0;
            }
            JobState::Error => {
                status.state = DownloadState::Error;
                status.progress = 0.0;
                status.failure_category = self.failure_category.map(str::to_owned);
                status.failure_detail = self.failure_detail.clone();
            }
        }
        status
    }
}

fn clean_detail(value: Option<Value>) -> Option<String> {
    let text = match value? {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    helpers::sanitize_failure_detail(Some(&text))
}

// ── Real-Debrid ────────────────────────────────────────────────────────────

async fn rd_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/user", Provider::RealDebrid.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::RealDebrid));
    }
    let body = http::json_body(&reply)?;
    if body.get("type").and_then(Value::as_str) == Some("premium")
        && body.get("premium").and_then(Value::as_i64).unwrap_or(0) > 0
    {
        Ok(ClientInfo::new("Real-Debrid (premium)").with_api_version("1.0"))
    } else if let Some(kind) = body.get("type").and_then(Value::as_str) {
        Err(ClientError::authentication_failed(format!(
            "Real-Debrid subscription not premium ({kind})"
        )))
    } else {
        Err(ClientError::parse_error("Unexpected /user response"))
    }
}

async fn rd_submit(config: &AdapterConfig, input: &TorrentInput) -> Result<String, ClientError> {
    let base = Provider::RealDebrid.base_url(config);
    match input {
        TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
            let body = http::form_body(&[("magnet", magnet.clone())]);
            let request = RawRequest::method(
                Method::Post,
                format!("{base}/torrents/addMagnet"),
                http::TIMEOUT,
            )
            .raw_body(body, Some("application/x-www-form-urlencoded"));
            let reply = http::send(auth_headers(config, request)?).await?;
            if !matches!(reply.status, 200 | 201) {
                return Err(status_from_reply(&reply, Provider::RealDebrid));
            }
            let body = http::json_body(&reply)?;
            let id = body
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .ok_or_else(|| ClientError::not_found("RD resource not found"))?;
            let select_body = http::form_body(&[("files", "all".to_owned())]);
            let select = RawRequest::method(
                Method::Post,
                format!("{base}/torrents/selectFiles/{id}"),
                http::TIMEOUT,
            )
            .raw_body(select_body, Some("application/x-www-form-urlencoded"));
            let reply = http::send(auth_headers(config, select)?).await?;
            if !matches!(reply.status, 200 | 204) {
                return Err(status_from_reply(&reply, Provider::RealDebrid));
            }
            Ok(id)
        }
        TorrentInput::File(bytes) => {
            let request = RawRequest::method(
                Method::Put,
                format!("{base}/torrents/addTorrent"),
                http::TIMEOUT,
            )
            .raw_body(bytes.clone(), Some("application/x-bittorrent"));
            let reply = http::send(auth_headers(config, request)?).await?;
            if !(200..300).contains(&reply.status) {
                return Err(status_from_reply(&reply, Provider::RealDebrid));
            }
            let body = http::json_body(&reply)?;
            let id = body
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .ok_or_else(|| ClientError::parse_error("Unexpected RD addTorrent response"))?;
            let select_body = http::form_body(&[("files", "all".to_owned())]);
            let select = RawRequest::method(
                Method::Post,
                format!("{base}/torrents/selectFiles/{id}"),
                http::TIMEOUT,
            )
            .raw_body(select_body, Some("application/x-www-form-urlencoded"));
            let reply = http::send(auth_headers(config, select)?).await?;
            if !matches!(reply.status, 200 | 204) {
                return Err(status_from_reply(&reply, Provider::RealDebrid));
            }
            Ok(id)
        }
    }
}

fn rd_parse_job(id: &str, body: &Value) -> ProviderJob {
    let native = body.get("status").and_then(Value::as_str).unwrap_or("");
    let state = match native {
        "downloading" => JobState::Downloading,
        "compressing" | "uploading" => JobState::Finalizing,
        "downloaded" => JobState::Ready,
        "error" | "virus" | "dead" | "magnet_error" => JobState::Error,
        _ => JobState::Queued,
    };
    let (category, detail) = if state == JobState::Error {
        let category = match native {
            "dead" => Some("no_peers"),
            "virus" | "magnet_error" => Some("rejected_content"),
            "error" => Some("provider_error"),
            _ => None,
        };
        (category, helpers::sanitize_failure_detail(Some(native)))
    } else {
        (None, None)
    };
    ProviderJob {
        provider_id: id.to_owned(),
        state,
        progress: helpers::value_f64(body, "progress") * 100.0,
        name: body
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        total_bytes: body.get("bytes").and_then(Value::as_i64).unwrap_or(0),
        failure_category: category,
        failure_detail: detail,
        raw: body.clone(),
    }
}

async fn rd_job(config: &AdapterConfig, id: &str) -> Result<ProviderJob, ClientError> {
    let url = format!(
        "{}/torrents/info/{id}",
        Provider::RealDebrid.base_url(config)
    );
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::RealDebrid));
    }
    let body = http::json_body(&reply)?;
    Ok(rd_parse_job(id, &body))
}

async fn rd_delete(config: &AdapterConfig, id: &str) -> Result<(), ClientError> {
    let url = format!(
        "{}/torrents/delete/{id}",
        Provider::RealDebrid.base_url(config)
    );
    let request = auth_headers(config, http::request(Method::Delete, url))?;
    let reply = http::send(request).await?;
    match reply.status {
        200 | 204 | 404 => Ok(()),
        _ => Err(status_from_reply(&reply, Provider::RealDebrid)),
    }
}

// ── AllDebrid ──────────────────────────────────────────────────────────────

fn wrap_ad(body: &Value) -> Result<Value, ClientError> {
    match body.get("status").and_then(Value::as_str) {
        Some("success") => Ok(body.get("data").cloned().unwrap_or(Value::Null)),
        Some("error") => {
            let code = body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("UNKNOWN");
            match code {
                "AUTH_BAD_APIKEY" | "AUTH_MISSING_APIKEY" | "AUTH_BLOCKED" | "AUTH_USER_BANNED" => {
                    Err(ClientError::authentication_failed(format!(
                        "AD bad/blocked API key ({code})"
                    )))
                }
                "MUST_BE_PREMIUM" | "MAGNET_MUST_BE_PREMIUM" => {
                    Err(ClientError::authentication_failed("AD premium required"))
                }
                "MAGNET_INVALID_URI" | "MAGNET_INVALID_FILE" => {
                    Err(ClientError::invalid_torrent("AD invalid magnet/file"))
                }
                "MAGNET_INVALID_ID" => Err(ClientError::not_found("AD magnet not found")),
                "MAGNET_TOO_MANY_ACTIVE" | "MAGNET_TOO_MANY" => {
                    Err(ClientError::api_error("AD slot limit"))
                }
                _ => Err(ClientError::api_error(format!("AD error: {code}"))),
            }
        }
        _ => Err(ClientError::parse_error("Unexpected AD envelope")),
    }
}

async fn ad_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/v4/user", Provider::AllDebrid.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::AllDebrid));
    }
    let data = wrap_ad(&http::json_body(&reply)?)?;
    let user = data.get("user").cloned().unwrap_or(Value::Null);
    if user.get("isPremium").and_then(Value::as_bool) == Some(true)
        && user
            .get("premiumUntil")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            > 0
    {
        Ok(ClientInfo::new("AllDebrid (premium)").with_api_version("v4"))
    } else {
        Err(ClientError::authentication_failed(
            "AllDebrid subscription not premium",
        ))
    }
}

async fn ad_submit(config: &AdapterConfig, input: &TorrentInput) -> Result<String, ClientError> {
    let base = Provider::AllDebrid.base_url(config);
    match input {
        TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
            let body = http::form_body(&[("magnets[]", magnet.clone())]);
            let request = RawRequest::method(
                Method::Post,
                format!("{base}/v4/magnet/upload"),
                http::TIMEOUT,
            )
            .raw_body(body, Some("application/x-www-form-urlencoded"));
            let reply = http::send(auth_headers(config, request)?).await?;
            if reply.status != 200 {
                return Err(status_from_reply(&reply, Provider::AllDebrid));
            }
            let data = wrap_ad(&http::json_body(&reply)?)?;
            data.pointer("/magnets/0/id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .ok_or_else(|| ClientError::parse_error("Unexpected AD magnet/upload shape"))
        }
        TorrentInput::File(bytes) => {
            let (body, content_type) = http::Multipart::new()
                .file(
                    "files[]",
                    "release.torrent",
                    "application/x-bittorrent",
                    bytes,
                )
                .finish();
            let request = RawRequest::method(
                Method::Post,
                format!("{base}/v4/magnet/upload/file"),
                http::TIMEOUT,
            )
            .raw_body(body, Some(content_type.as_str()));
            let reply = http::send(auth_headers(config, request)?).await?;
            if reply.status != 200 {
                return Err(status_from_reply(&reply, Provider::AllDebrid));
            }
            let data = wrap_ad(&http::json_body(&reply)?)?;
            data.pointer("/files/0/id")
                .or_else(|| data.pointer("/magnets/0/id"))
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .ok_or_else(|| ClientError::parse_error("Unexpected AD magnet/upload/file shape"))
        }
    }
}

fn ad_parse_job(magnet: &Value) -> ProviderJob {
    let id = magnet
        .get("id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let code = magnet
        .get("statusCode")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let state = match code {
        0 => JobState::Queued,
        1 => JobState::Downloading,
        2 | 3 => JobState::Finalizing,
        4 => JobState::Ready,
        n if n >= 5 => JobState::Error,
        _ => JobState::Queued,
    };
    let (category, detail) = if state == JobState::Error {
        let category = match code {
            5 | 6 | 9 => Some("provider_error"),
            7 | 10 => Some("no_peers"),
            8 => Some("rejected_content"),
            11 => Some("missing_files"),
            _ => None,
        };
        let detail = magnet
            .get("status")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| Some(format!("statusCode {code}")));
        (category, clean_detail(detail.map(Value::String)))
    } else {
        (None, None)
    };
    let size = magnet.get("size").and_then(Value::as_i64).unwrap_or(0);
    let downloaded = magnet
        .get("downloaded")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    ProviderJob {
        provider_id: id,
        state,
        progress: if size > 0 {
            downloaded as f64 / size as f64 * 100.0
        } else {
            0.0
        },
        name: magnet
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        total_bytes: size,
        failure_category: category,
        failure_detail: detail,
        raw: magnet.clone(),
    }
}

async fn ad_job(config: &AdapterConfig, id: &str) -> Result<ProviderJob, ClientError> {
    let url = format!(
        "{}/v4.1/magnet/status",
        Provider::AllDebrid.base_url(config)
    );
    let body = http::form_body(&[("id", id.to_owned())]);
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(body, Some("application/x-www-form-urlencoded"));
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::AllDebrid));
    }
    let data = wrap_ad(&http::json_body(&reply)?)?;
    let magnet = data
        .get("magnets")
        .and_then(|v| match v {
            Value::Array(items) => items.first().cloned(),
            other if other.is_object() => Some(other.clone()),
            _ => None,
        })
        .ok_or_else(|| ClientError::parse_error("Unexpected AD magnet/status shape"))?;
    Ok(ad_parse_job(&magnet))
}

async fn ad_list_jobs(
    config: &AdapterConfig,
    ids: &[String],
) -> Result<Vec<ProviderJob>, ClientError> {
    let url = format!(
        "{}/v4.1/magnet/status",
        Provider::AllDebrid.base_url(config)
    );
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(Vec::new(), Some("application/x-www-form-urlencoded"));
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::AllDebrid));
    }
    let data = wrap_ad(&http::json_body(&reply)?)?;
    let magnets = data
        .get("magnets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(magnets
        .iter()
        .filter(|magnet| {
            let id = magnet
                .get("id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            ids.contains(&id)
        })
        .map(ad_parse_job)
        .collect())
}

async fn ad_delete(config: &AdapterConfig, id: &str) -> Result<(), ClientError> {
    let url = format!("{}/v4/magnet/delete", Provider::AllDebrid.base_url(config));
    let body = http::form_body(&[("id", id.to_owned())]);
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(body, Some("application/x-www-form-urlencoded"));
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::AllDebrid));
    }
    match wrap_ad(&http::json_body(&reply)?) {
        Ok(_) => Ok(()),
        Err(ClientError::NotFound(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

// ── Premiumize ─────────────────────────────────────────────────────────────

fn wrap_pm(body: &Value) -> Result<Value, ClientError> {
    match body.get("status").and_then(Value::as_str) {
        Some("success") => Ok(body.clone()),
        Some("error") => {
            let code = body
                .get("error_code")
                .or_else(|| body.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match code {
                "authentication_failed" | "permission_denied" => Err(
                    ClientError::authentication_failed("PM authentication failed"),
                ),
                "not_found" => Err(ClientError::not_found("PM resource not found")),
                "service_unsupported" => {
                    Err(ClientError::invalid_torrent("PM service unsupported"))
                }
                "account_limit_reached" => Err(ClientError::api_error("PM account limit")),
                "service_limit_reached" | "service_down" => {
                    Err(ClientError::api_error("PM provider unavailable"))
                }
                "rate_limit_reached" => Err(ClientError::api_error("PM rate limited")),
                _ => Err(ClientError::api_error(format!("PM error: {code}"))),
            }
        }
        _ => Err(ClientError::parse_error("Unexpected PM envelope")),
    }
}

async fn pm_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/account/info", Provider::Premiumize.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    let data = wrap_pm(&http::json_body(&reply)?)?;
    if data
        .get("premium_until")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        > 0
    {
        Ok(ClientInfo::new("Premiumize (premium)").with_api_version("v1"))
    } else {
        Err(ClientError::authentication_failed(
            "Premiumize subscription expired",
        ))
    }
}

async fn pm_submit(config: &AdapterConfig, input: &TorrentInput) -> Result<String, ClientError> {
    let base = Provider::Premiumize.base_url(config);
    let url = format!("{base}/transfer/create");
    let request = match input {
        TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
            let body = http::form_body(&[("src", magnet.clone())]);
            RawRequest::method(Method::Post, url, http::TIMEOUT)
                .raw_body(body, Some("application/x-www-form-urlencoded"))
        }
        TorrentInput::File(bytes) => {
            let (body, content_type) = http::Multipart::new()
                .file("src", "release.torrent", "application/x-bittorrent", bytes)
                .finish();
            RawRequest::method(Method::Post, url, http::TIMEOUT)
                .raw_body(body, Some(content_type.as_str()))
        }
    };
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    let data = wrap_pm(&http::json_body(&reply)?)?;
    data.get("id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .ok_or_else(|| ClientError::parse_error("Unexpected PM transfer/create shape"))
}

fn pm_parse_job(transfer: &Value) -> ProviderJob {
    let id = transfer
        .get("id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let native = transfer.get("status").and_then(Value::as_str).unwrap_or("");
    let state = match native {
        "running" => JobState::Downloading,
        "seeding" | "finished" => JobState::Ready,
        "error" => JobState::Error,
        _ => JobState::Queued,
    };
    let (category, detail) = if state == JobState::Error {
        let detail = transfer
            .get("message")
            .or_else(|| transfer.get("status"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        (
            Some("provider_error"),
            clean_detail(detail.map(Value::String)),
        )
    } else {
        (None, None)
    };
    ProviderJob {
        provider_id: id,
        state,
        progress: helpers::value_f64(transfer, "progress") * 100.0,
        name: transfer
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        total_bytes: transfer.get("size").and_then(Value::as_i64).unwrap_or(0),
        failure_category: category,
        failure_detail: detail,
        raw: transfer.clone(),
    }
}

async fn pm_transfers(config: &AdapterConfig) -> Result<Vec<Value>, ClientError> {
    let url = format!("{}/transfer/list", Provider::Premiumize.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    let data = wrap_pm(&http::json_body(&reply)?)?;
    Ok(data
        .get("transfers")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

async fn pm_job(config: &AdapterConfig, id: &str) -> Result<ProviderJob, ClientError> {
    pm_transfers(config)
        .await?
        .iter()
        .find(|transfer| {
            transfer
                .get("id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .as_deref()
                == Some(id)
        })
        .map(pm_parse_job)
        .ok_or_else(|| ClientError::not_found("PM transfer not found"))
}

async fn pm_delete(config: &AdapterConfig, id: &str) -> Result<(), ClientError> {
    let url = format!("{}/transfer/delete", Provider::Premiumize.base_url(config));
    let body = http::form_body(&[("id", id.to_owned())]);
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(body, Some("application/x-www-form-urlencoded"));
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    match wrap_pm(&http::json_body(&reply)?) {
        Ok(_) => Ok(()),
        Err(ClientError::NotFound(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

// ── TorBox ─────────────────────────────────────────────────────────────────

fn wrap_tb(body: &Value) -> Result<Value, ClientError> {
    match body.get("success").and_then(Value::as_bool) {
        Some(true) => Ok(body.get("data").cloned().unwrap_or(Value::Null)),
        Some(false) => {
            let code = body
                .get("error")
                .or_else(|| body.get("detail"))
                .and_then(Value::as_str)
                .unwrap_or("UNKNOWN_ERROR");
            match code {
                "BAD_TOKEN" | "AUTH_ERROR" | "NO_AUTH" => {
                    Err(ClientError::authentication_failed("TB auth failed"))
                }
                "PLAN_RESTRICTED_FEATURE" | "MONTHLY_LIMIT" => {
                    Err(ClientError::authentication_failed("TB plan limit"))
                }
                "ACTIVE_LIMIT" => Err(ClientError::api_error("TB active limit")),
                "DOWNLOAD_TOO_LARGE" => Err(ClientError::invalid_torrent("TB download too large")),
                "DATABASE_ERROR" | "UNKNOWN_ERROR" | "DOWNLOAD_SERVER_ERROR" => {
                    Err(ClientError::network_error("TB upstream error"))
                }
                _ => Err(ClientError::api_error(format!("TB error: {code}"))),
            }
        }
        None => Err(ClientError::parse_error("Unexpected TB envelope")),
    }
}

async fn tb_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/user/me", Provider::TorBox.base_url(config));
    let request = auth_headers(
        config,
        http::request(Method::Get, url).query("settings", "true"),
    )?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::TorBox));
    }
    let data = wrap_tb(&http::json_body(&reply)?)?;
    let plan = data.get("plan").and_then(Value::as_i64).unwrap_or(0);
    let expiry = data.get("premium_expires_at").and_then(Value::as_str);
    if plan > 0 && expiry.is_some() {
        Ok(ClientInfo::new(format!("TorBox (plan {plan})")).with_api_version("v1"))
    } else {
        Err(ClientError::authentication_failed("TorBox plan not active"))
    }
}

async fn tb_submit(config: &AdapterConfig, input: &TorrentInput) -> Result<String, ClientError> {
    let url = format!(
        "{}/torrents/createtorrent",
        Provider::TorBox.base_url(config)
    );
    let (body, content_type) = match input {
        TorrentInput::Magnet(magnet) | TorrentInput::Url(magnet) => {
            http::Multipart::new().text("magnet", magnet).finish()
        }
        TorrentInput::File(bytes) => http::Multipart::new()
            .file("file", "release.torrent", "application/x-bittorrent", bytes)
            .finish(),
    };
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(body, Some(content_type.as_str()));
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::TorBox));
    }
    let data = wrap_tb(&http::json_body(&reply)?)?;
    data.get("torrent_id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .ok_or_else(|| ClientError::parse_error("Unexpected TB createtorrent shape"))
}

fn tb_parse_job(torrent: &Value) -> ProviderJob {
    let id = torrent
        .get("id")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let native = torrent
        .get("download_state")
        .and_then(Value::as_str)
        .unwrap_or("");
    let state = if torrent.get("download_finished").and_then(Value::as_bool) == Some(true)
        && torrent.get("download_present").and_then(Value::as_bool) == Some(true)
    {
        JobState::Ready
    } else {
        match native {
            "downloading" | "metaDL" | "checking" | "checkingResumeData" | "stalledDL"
            | "stalled (no seeds)" | "allocating" => JobState::Downloading,
            "completed" | "cached" | "uploading" => JobState::Finalizing,
            "error" | "missingFiles" => JobState::Error,
            _ => JobState::Queued,
        }
    };
    let (category, detail) = if state == JobState::Error {
        let category = match native {
            "missingFiles" => Some("missing_files"),
            "error" => Some("provider_error"),
            _ => None,
        };
        (category, helpers::sanitize_failure_detail(Some(native)))
    } else {
        (None, None)
    };
    ProviderJob {
        provider_id: id,
        state,
        progress: helpers::value_f64(torrent, "progress") * 100.0,
        name: torrent
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        total_bytes: torrent.get("size").and_then(Value::as_i64).unwrap_or(0),
        failure_category: category,
        failure_detail: detail,
        raw: torrent.clone(),
    }
}

async fn tb_job(config: &AdapterConfig, id: &str) -> Result<ProviderJob, ClientError> {
    let url = format!("{}/torrents/mylist", Provider::TorBox.base_url(config));
    let request = auth_headers(
        config,
        http::request(Method::Get, url)
            .query("id", id)
            .query("bypass_cache", "true"),
    )?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::TorBox));
    }
    let data = wrap_tb(&http::json_body(&reply)?)?;
    if data.is_object() {
        Ok(tb_parse_job(&data))
    } else {
        Err(ClientError::parse_error("Unexpected TB mylist shape"))
    }
}

async fn tb_list_jobs(
    config: &AdapterConfig,
    ids: &[String],
) -> Result<Vec<ProviderJob>, ClientError> {
    let url = format!("{}/torrents/mylist", Provider::TorBox.base_url(config));
    let request = auth_headers(
        config,
        http::request(Method::Get, url).query("bypass_cache", "true"),
    )?;
    let reply = http::send(request).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::TorBox));
    }
    let data = wrap_tb(&http::json_body(&reply)?)?;
    let list = data.as_array().cloned().unwrap_or_default();
    Ok(list
        .iter()
        .filter(|torrent| {
            let id = torrent
                .get("id")
                .map(|v| match v {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            ids.contains(&id)
        })
        .map(tb_parse_job)
        .collect())
}

async fn tb_delete(config: &AdapterConfig, id: &str) -> Result<(), ClientError> {
    let url = format!(
        "{}/torrents/controltorrent",
        Provider::TorBox.base_url(config)
    );
    let torrent_id = id.parse::<i64>().map_or_else(|_| json!(id), |n| json!(n));
    let request = RawRequest::post_json(
        url,
        json!({ "torrent_id": torrent_id, "operation": "delete" }),
        http::TIMEOUT,
    );
    let reply = http::send(auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::TorBox));
    }
    match wrap_tb(&http::json_body(&reply)?) {
        Ok(_) => Ok(()),
        Err(ClientError::NotFound(_)) => Ok(()),
        Err(error) => Err(error),
    }
}

// ── Dispatch ───────────────────────────────────────────────────────────────

async fn validate(config: &AdapterConfig, provider: Provider) -> Result<ClientInfo, ClientError> {
    let info = match provider {
        Provider::RealDebrid => rd_validate(config).await?,
        Provider::AllDebrid => ad_validate(config).await?,
        Provider::Premiumize => pm_validate(config).await?,
        Provider::TorBox => tb_validate(config).await?,
    };
    Ok(ClientInfo {
        version: format!("Debrid ({}) — {}", provider.label(), info.version),
        api_version: info.api_version,
        rpc_version: info.rpc_version,
    })
}

async fn submit(
    config: &AdapterConfig,
    provider: Provider,
    input: &TorrentInput,
) -> Result<String, ClientError> {
    match provider {
        Provider::RealDebrid => rd_submit(config, input).await,
        Provider::AllDebrid => ad_submit(config, input).await,
        Provider::Premiumize => pm_submit(config, input).await,
        Provider::TorBox => tb_submit(config, input).await,
    }
}

async fn get_job(
    config: &AdapterConfig,
    provider: Provider,
    id: &str,
) -> Result<ProviderJob, ClientError> {
    match provider {
        Provider::RealDebrid => rd_job(config, id).await,
        Provider::AllDebrid => ad_job(config, id).await,
        Provider::Premiumize => pm_job(config, id).await,
        Provider::TorBox => tb_job(config, id).await,
    }
}

async fn list_jobs(
    config: &AdapterConfig,
    provider: Provider,
    ids: &[String],
) -> Result<Vec<ProviderJob>, ClientError> {
    match provider {
        Provider::RealDebrid => {
            let mut jobs = Vec::new();
            for id in ids {
                if let Ok(job) = rd_job(config, id).await {
                    jobs.push(job);
                }
            }
            Ok(jobs)
        }
        Provider::AllDebrid => ad_list_jobs(config, ids).await,
        Provider::Premiumize => Ok(pm_transfers(config)
            .await?
            .iter()
            .filter(|t| {
                let id = t
                    .get("id")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                ids.contains(&id)
            })
            .map(pm_parse_job)
            .collect()),
        Provider::TorBox => tb_list_jobs(config, ids).await,
    }
}

async fn delete(config: &AdapterConfig, provider: Provider, id: &str) -> Result<(), ClientError> {
    match provider {
        Provider::RealDebrid => rd_delete(config, id).await,
        Provider::AllDebrid => ad_delete(config, id).await,
        Provider::Premiumize => pm_delete(config, id).await,
        Provider::TorBox => tb_delete(config, id).await,
    }
}

#[async_trait]
impl DownloadClient for Debrid {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let provider = Provider::parse(config)?;
        validate(config, provider).await
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        _opts: &AddOptions,
    ) -> Result<String, ClientError> {
        let provider = Provider::parse(config)?;
        api_key(config)?;
        let input = match input {
            TorrentInput::Url(url) if !url.starts_with("magnet:") => {
                // A release's .torrent link is indexer traffic (Elixir
                // `Egress.get(:indexers, ..)`); the provider API calls stay
                // on the direct client.
                let reply =
                    http::send_with(&config.indexer_net()?, http::request(Method::Get, url))
                        .await?;
                if !(200..300).contains(&reply.status) {
                    return Err(ClientError::api_error(format!(
                        "Failed to download torrent: HTTP {}",
                        reply.status
                    )));
                }
                TorrentInput::File(reply.body)
            }
            other => other,
        };
        if let TorrentInput::File(bytes) = &input
            && (bytes.starts_with(b"<?xml") || bytes.windows(4).any(|w| w == b"<nzb"))
        {
            return Err(ClientError::invalid_torrent(
                "NZB content cannot be submitted to a debrid client",
            ));
        }
        submit(config, provider, &input).await
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let provider = Provider::parse(config)?;
        api_key(config)?;
        Ok(get_job(config, provider, client_id).await?.status())
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let provider = Provider::parse(config)?;
        api_key(config)?;
        if opts.tracked_ids.is_empty() {
            return Ok(Vec::new());
        }
        let jobs = list_jobs(config, provider, &opts.tracked_ids).await?;
        Ok(jobs.iter().map(ProviderJob::status).collect())
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        _opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        let provider = Provider::parse(config)?;
        api_key(config)?;
        delete(config, provider, client_id).await
    }

    async fn pause_torrent(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<(), ClientError> {
        // Debrid providers do not expose pause.
        Ok(())
    }

    async fn resume_torrent(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<(), ClientError> {
        Ok(())
    }
}
