//! Debrid download adapter (`Mydia.Downloads.Client.Debrid`), dispatching to
//! Real-Debrid, `AllDebrid`, Premiumize and `TorBox`, with the local fetcher
//! that streams a ready provider link into staging (`Client.Debrid.Fetcher`),
//! persisted URL metadata and per-token rate limiting.

mod fetcher;
mod rate_limiter;

use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use mydia_net::{Method, RawRequest};
use serde_json::{Value, json};

use super::helpers;
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

pub(crate) use fetcher::{DebridState, apply_debrid_fetch, debrid_status};

pub struct Debrid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

    fn rate_limit_budget(self) -> (usize, Duration) {
        let requests = match self {
            Self::RealDebrid => 250,
            Self::AllDebrid => 600,
            Self::Premiumize => 30,
            Self::TorBox => 300,
        };
        (requests, Duration::from_mins(1))
    }
}

fn acquire(config: &AdapterConfig, provider: Provider) -> Result<(), ClientError> {
    let api_key = config.api_key().unwrap_or("");
    if rate_limiter::acquire(provider, api_key, provider.rate_limit_budget()) {
        Ok(())
    } else {
        Err(ClientError::limited("rate-limited by debrid provider"))
    }
}

/// What a listing does when the request budget runs out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WhenLimited {
    /// Waits for the next window. For background work only: a list of a few
    /// hundred jobs takes minutes.
    Wait,
    /// Fails with [`ClientError::Timeout`], so that a page shows the last
    /// known status instead of waiting.
    GiveUp,
}

impl WhenLimited {
    async fn acquire(self, config: &AdapterConfig, provider: Provider) -> Result<(), ClientError> {
        let api_key = config.api_key().unwrap_or("");
        let budget = provider.rate_limit_budget();
        let acquired = match self {
            Self::Wait => rate_limiter::acquire_waiting(provider, api_key, budget).await,
            Self::GiveUp => rate_limiter::acquire(provider, api_key, budget),
        };
        if acquired {
            Ok(())
        } else {
            Err(ClientError::Timeout(
                "rate-limited by debrid provider".to_owned(),
            ))
        }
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
    if provider == Provider::RealDebrid {
        return rd_error_from_reply(reply);
    }
    match reply.status {
        401 | 403 => {
            ClientError::authentication_failed(format!("{} rejected the API key", provider.label()))
        }
        404 => ClientError::not_found("Resource not found"),
        429 => ClientError::limited(format!("{} rate-limited", provider.label())),
        503 => ClientError::network_error(format!("{} upstream unavailable", provider.label())),
        status if status >= 500 => {
            ClientError::network_error(format!("{} upstream error {status}", provider.label()))
        }
        status => ClientError::api_error(format!("{} HTTP {status}", provider.label())),
    }
}

fn rd_error_code(reply: &mydia_net::RawReply) -> Option<i64> {
    reply.json()?.get("error_code")?.as_i64()
}

/// Real-Debrid's `build_error/3`: `error_code` 8 and 7 come before any HTTP
/// status, then 401/403/429/404/503, then the rest of the code table, then a
/// status fallback.
fn rd_error_from_reply(reply: &mydia_net::RawReply) -> ClientError {
    let status = reply.status;
    let code = rd_error_code(reply);

    if code == Some(8) {
        return ClientError::authentication_failed("RD bad token");
    }
    if code == Some(7) {
        return ClientError::invalid_torrent("RD rejected the torrent after acceptance");
    }

    match status {
        401 => return ClientError::authentication_failed("RD auth failed"),
        403 => return ClientError::authentication_failed("RD access forbidden"),
        429 => return ClientError::limited("rate-limited"),
        404 => return ClientError::not_found("RD resource not found"),
        503 => return ClientError::network_error("RD upstream unavailable"),
        _ => {}
    }

    match code {
        Some(9 | 14) => ClientError::authentication_failed("RD permission denied"),
        Some(21) => ClientError::limited("RD active slot limit"),
        Some(23 | 36) => ClientError::limited("RD quota exhausted"),
        Some(33) => ClientError::DuplicateTorrent("RD duplicate".to_owned()),
        Some(34 | 5) => ClientError::limited("RD rate-limited"),
        Some(35) => ClientError::invalid_torrent("RD infringing"),
        Some(25) => ClientError::network_error("RD network error"),
        _ if status >= 500 => ClientError::network_error(format!("RD upstream error {status}")),
        _ => ClientError::api_error(format!("RD HTTP {status}")),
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
pub(crate) struct ProviderJob {
    provider_id: String,
    state: JobState,
    progress: f64,
    name: String,
    total_bytes: i64,
    failure_category: Option<&'static str>,
    failure_detail: Option<String>,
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
                // Without the download row the service synthesizes from, a
                // ready job has no local save_path yet: Elixir also reports
                // :queued until its fetcher writes one.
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

/// A provider API request, through the `other` egress category.
async fn api_send(
    config: &AdapterConfig,
    request: RawRequest,
) -> Result<mydia_net::RawReply, ClientError> {
    http::send_with(&config.other_net()?, request).await
}

// ── Real-Debrid ────────────────────────────────────────────────────────────

async fn rd_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/user", Provider::RealDebrid.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = api_send(config, request).await?;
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
            let reply = api_send(config, auth_headers(config, request)?).await?;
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
            rd_start(config, id).await
        }
        TorrentInput::File(bytes) => {
            let request = RawRequest::method(
                Method::Put,
                format!("{base}/torrents/addTorrent"),
                http::TIMEOUT,
            )
            .raw_body(bytes.clone(), Some("application/x-bittorrent"));
            let reply = api_send(config, auth_headers(config, request)?).await?;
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
            rd_start(config, id).await
        }
    }
}

/// Selects every file of the accepted torrent `id`, which starts it. When that
/// fails the torrent is removed again: the caller never learns its id, so it
/// would stay in the account with nothing tracking it.
async fn rd_start(config: &AdapterConfig, id: String) -> Result<String, ClientError> {
    if let Err(error) = rd_select_files(config, &id).await {
        if let Err(cleanup) = rd_delete(config, &id).await {
            tracing::warn!(%id, error = %cleanup, "Could not remove a Real-Debrid torrent that did not start");
        }
        return Err(error);
    }
    Ok(id)
}

async fn rd_select_files(config: &AdapterConfig, id: &str) -> Result<(), ClientError> {
    let request = RawRequest::method(
        Method::Post,
        format!(
            "{}/torrents/selectFiles/{id}",
            Provider::RealDebrid.base_url(config)
        ),
        http::TIMEOUT,
    )
    .raw_body(
        http::form_body(&[("files", "all".to_owned())]),
        Some("application/x-www-form-urlencoded"),
    );
    let reply = api_send(config, auth_headers(config, request)?).await?;
    if !matches!(reply.status, 200 | 204) {
        return Err(status_from_reply(&reply, Provider::RealDebrid));
    }
    Ok(())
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
        progress: helpers::value_f64(body, "progress"),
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
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, request).await?;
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
                    Err(ClientError::limited("AD slot limit"))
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
    let reply = api_send(config, request).await?;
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
            let reply = api_send(config, auth_headers(config, request)?).await?;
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
            let reply = api_send(config, auth_headers(config, request)?).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
                "account_limit_reached" => Err(ClientError::limited("PM account limit")),
                "service_limit_reached" | "service_down" => {
                    Err(ClientError::limited("PM provider unavailable"))
                }
                "rate_limit_reached" => Err(ClientError::limited("PM rate limited")),
                _ => Err(ClientError::api_error(format!("PM error: {code}"))),
            }
        }
        _ => Err(ClientError::parse_error("Unexpected PM envelope")),
    }
}

async fn pm_validate(config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
    let url = format!("{}/account/info", Provider::Premiumize.base_url(config));
    let request = auth_headers(config, http::request(Method::Get, url))?;
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
                "ACTIVE_LIMIT" => Err(ClientError::limited("TB active limit")),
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
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, request).await?;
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
    let reply = api_send(config, auth_headers(config, request)?).await?;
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
    limited: WhenLimited,
) -> Result<Vec<ProviderJob>, ClientError> {
    match provider {
        Provider::RealDebrid => {
            let mut jobs = Vec::new();
            for id in ids {
                // One request per job, so a long list needs several windows.
                limited.acquire(config, Provider::RealDebrid).await?;
                match rd_job(config, id).await {
                    Ok(job) => jobs.push(job),
                    Err(ClientError::NotFound(_) | ClientError::InvalidTorrent(_)) => {}
                    // Any other error says nothing about the job: left out of
                    // the list, it would be reported as gone.
                    Err(error) => return Err(error),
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

// ── Download URLs ──────────────────────────────────────────────────────────

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

async fn rd_download_urls(
    config: &AdapterConfig,
    job: &ProviderJob,
) -> Result<Vec<Value>, ClientError> {
    let links = job
        .raw
        .get("links")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let base = Provider::RealDebrid.base_url(config);
    let mut urls = Vec::with_capacity(links.len());
    for link in links {
        let body = http::form_body(&[("link", link)]);
        let request = RawRequest::method(
            Method::Post,
            format!("{base}/unrestrict/link"),
            http::TIMEOUT,
        )
        .raw_body(body, Some("application/x-www-form-urlencoded"));
        let reply = api_send(config, auth_headers(config, request)?).await?;
        if reply.status != 200 {
            return Err(status_from_reply(&reply, Provider::RealDebrid));
        }
        let body = http::json_body(&reply)?;
        let download = body
            .get("download")
            .and_then(Value::as_str)
            .ok_or_else(|| ClientError::parse_error("Unexpected RD unrestrict/link response"))?;
        urls.push(Value::String(download.to_owned()));
    }
    Ok(urls)
}

fn collect_ad_urls(value: &Value, out: &mut Vec<String>) {
    if let Some(url) = value.get("l").and_then(Value::as_str) {
        out.push(url.to_owned());
    } else if let Some(children) = value.get("e").and_then(Value::as_array) {
        for child in children {
            collect_ad_urls(child, out);
        }
    }
}

async fn ad_download_urls(
    config: &AdapterConfig,
    job: &ProviderJob,
) -> Result<Vec<Value>, ClientError> {
    let url = format!("{}/v4/magnet/files", Provider::AllDebrid.base_url(config));
    let body = http::form_body(&[("id[]", job.provider_id.clone())]);
    let request = RawRequest::method(Method::Post, url, http::TIMEOUT)
        .raw_body(body, Some("application/x-www-form-urlencoded"));
    let reply = api_send(config, auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::AllDebrid));
    }
    let data = wrap_ad(&http::json_body(&reply)?)?;
    let files = match data.get("magnets") {
        Some(Value::Array(items)) => items
            .first()
            .and_then(|magnet| magnet.get("files"))
            .cloned(),
        Some(Value::Object(magnet)) => magnet.get("files").cloned(),
        _ => None,
    }
    .ok_or_else(|| ClientError::parse_error("Unexpected AD magnet/files shape"))?;
    let mut urls = Vec::new();
    collect_ad_urls(&files, &mut urls);
    Ok(urls.into_iter().map(Value::String).collect())
}

async fn pm_item_details(config: &AdapterConfig, file_id: &Value) -> Result<Value, ClientError> {
    let id = value_text(file_id)
        .ok_or_else(|| ClientError::parse_error("Unexpected PM item/details shape"))?;
    let request = http::request(
        Method::Get,
        format!("{}/item/details", Provider::Premiumize.base_url(config)),
    )
    .query("id", id);
    let reply = api_send(config, auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    wrap_pm(&http::json_body(&reply)?)
}

async fn pm_folder_urls(
    config: &AdapterConfig,
    folder_id: &Value,
) -> Result<Vec<Value>, ClientError> {
    let id = value_text(folder_id)
        .ok_or_else(|| ClientError::parse_error("Unexpected PM folder/list shape"))?;
    let request = http::request(
        Method::Get,
        format!("{}/folder/list", Provider::Premiumize.base_url(config)),
    )
    .query("id", id);
    let reply = api_send(config, auth_headers(config, request)?).await?;
    if reply.status != 200 {
        return Err(status_from_reply(&reply, Provider::Premiumize));
    }
    let data = wrap_pm(&http::json_body(&reply)?)?;
    let entries = data
        .get("content")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut urls = Vec::new();
    for entry in entries {
        match entry.get("type").and_then(Value::as_str) {
            Some("file") => {
                if let Some(url) = entry.get("link").and_then(Value::as_str) {
                    urls.push(Value::String(url.to_owned()));
                }
            }
            Some("folder") => {
                // A folder that cannot be listed fails the whole fetch, which
                // is tried again: without it the download would end up
                // finished with files missing.
                if let Some(id) = entry.get("id") {
                    urls.append(&mut Box::pin(pm_folder_urls(config, id)).await?);
                }
            }
            _ => {}
        }
    }
    Ok(urls)
}

async fn pm_download_urls(
    config: &AdapterConfig,
    job: &ProviderJob,
) -> Result<Vec<Value>, ClientError> {
    if let Some(file_id) = job.raw.get("file_id").filter(|value| !value.is_null()) {
        let data = pm_item_details(config, file_id).await?;
        let link = data
            .get("link")
            .and_then(Value::as_str)
            .ok_or_else(|| ClientError::parse_error("Unexpected PM item/details shape"))?;
        return Ok(vec![Value::String(link.to_owned())]);
    }
    if let Some(folder_id) = job.raw.get("folder_id").filter(|value| !value.is_null()) {
        return pm_folder_urls(config, folder_id).await;
    }
    Ok(Vec::new())
}

/// The path a `TorBox` file is saved under, relative to the download's folder:
/// its path in the torrent (`name`), else its bare `short_name`, else the last
/// part of `absolute_path`, whose folders are `TorBox`'s own. Empty, `.` and
/// `..` parts are dropped, so the path never leaves the folder.
fn tb_file_name(file: &Value) -> Option<String> {
    let parts = |key: &str| -> Vec<&str> {
        file.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .split(['/', '\\'])
            .filter(|part| !matches!(part.trim(), "" | "." | ".."))
            .collect()
    };
    [parts("name"), parts("short_name")]
        .into_iter()
        .find(|path| !path.is_empty())
        .or_else(|| parts("absolute_path").pop().map(|last| vec![last]))
        .map(|path| path.join("/"))
}

fn tb_download_urls(job: &ProviderJob) -> Vec<Value> {
    let torrent_id = if let Ok(number) = job.provider_id.parse::<i64>() {
        json!(number)
    } else {
        json!(job.provider_id)
    };
    // Lowercased: names that differ only in case are one file on some disks.
    let mut taken = HashSet::new();
    job.raw
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|file| {
            let file_id = file.get("id").cloned().unwrap_or(Value::Null);
            let mut descriptor = json!({
                "provider": "torbox",
                "torrent_id": torrent_id,
                "file_id": file_id,
            });
            if let Some(mut name) = tb_file_name(file) {
                if !taken.insert(name.to_lowercase()) {
                    // A folder of its own, so it does not replace the first.
                    let folder = value_text(&file_id).unwrap_or_else(|| "unknown".to_owned());
                    name = format!("torbox-{folder}/{name}");
                }
                descriptor["name"] = Value::String(name);
            }
            descriptor
        })
        .collect()
}

pub(crate) fn materialize_descriptor(
    config: &AdapterConfig,
    descriptor: &Value,
) -> Result<String, ClientError> {
    if descriptor.get("provider").and_then(Value::as_str) != Some("torbox") {
        return Err(ClientError::api_error("unrecognised debrid URL/descriptor"));
    }
    let key = config
        .api_key()
        .ok_or_else(|| ClientError::invalid_config("TorBox config missing api_key"))?;
    let torrent_id = descriptor
        .get("torrent_id")
        .and_then(value_text)
        .ok_or_else(|| ClientError::invalid_config("TorBox descriptor missing torrent_id"))?;
    let file_id = descriptor
        .get("file_id")
        .and_then(value_text)
        .ok_or_else(|| ClientError::invalid_config("TorBox descriptor missing file_id"))?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("token", key)
        .append_pair("torrent_id", &torrent_id)
        .append_pair("file_id", &file_id)
        .append_pair("redirect", "true")
        .finish();
    Ok(format!(
        "{}/torrents/requestdl?{query}",
        Provider::TorBox.base_url(config)
    ))
}

async fn resolve_urls(
    config: &AdapterConfig,
    provider: Provider,
    job: &ProviderJob,
) -> Result<Vec<Value>, ClientError> {
    match provider {
        Provider::RealDebrid => rd_download_urls(config, job).await,
        Provider::AllDebrid => ad_download_urls(config, job).await,
        Provider::Premiumize => pm_download_urls(config, job).await,
        Provider::TorBox => Ok(tb_download_urls(job)),
    }
}

pub(crate) async fn resolve_download_urls(
    config: &AdapterConfig,
    job: &ProviderJob,
) -> Result<Vec<Value>, ClientError> {
    let provider = Provider::parse(config)?;
    api_key(config)?;
    acquire(config, provider)?;
    resolve_urls(config, provider, job).await
}

/// One provider job (`provider_module.get_job/2` after the credential check
/// and rate-limit acquire of `Debrid.get_status/2`).
pub(crate) async fn get_provider_job(
    config: &AdapterConfig,
    client_id: &str,
) -> Result<ProviderJob, ClientError> {
    let provider = Provider::parse(config)?;
    api_key(config)?;
    acquire(config, provider)?;
    get_job(config, provider, client_id).await
}

pub(crate) async fn list_provider_jobs(
    config: &AdapterConfig,
    ids: &[String],
    limited: WhenLimited,
) -> Result<Vec<ProviderJob>, ClientError> {
    let provider = Provider::parse(config)?;
    api_key(config)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    limited.acquire(config, provider).await?;
    list_jobs(config, provider, ids, limited).await
}

#[async_trait]
impl DownloadClient for Debrid {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let provider = Provider::parse(config)?;
        acquire(config, provider)?;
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
                // `Egress.get(:indexers, ..)`); the provider API calls use
                // the `other` category.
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
        acquire(config, provider)?;
        submit(config, provider, &input).await
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        // The provider's view only: the adapter holds no database handle, so
        // in-slice callers use `Downloads::client_status`, which synthesizes
        // the local fetcher state from the download row (`debrid_status`).
        Ok(get_provider_job(config, client_id).await?.status())
    }

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError> {
        let jobs = list_provider_jobs(config, &opts.tracked_ids, WhenLimited::GiveUp).await?;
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
        acquire(config, provider)?;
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
