//! qBittorrent Web API adapter (`Mydia.Downloads.Client.QBittorrent`).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mydia_net::{Method, RawRequest};
use serde_json::Value;

use super::helpers::{self, parse_non_negative_i64, parse_timestamp_unix};
use super::torrent_hash;
use super::{AdapterConfig, ClientError, DownloadClient, http};
use crate::model::{
    AddOptions, ClientInfo, DownloadState, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentInput,
};

/// How many times to poll `/torrents/info` after add before declaring the
/// torrent was silently rejected by qBittorrent (Elixir
/// `@default_post_add_poll_attempts`).
const DEFAULT_POST_ADD_POLL_ATTEMPTS: u64 = 5;
/// Delay between those polls (Elixir `@post_add_poll_interval_ms`).
const DEFAULT_POST_ADD_POLL_INTERVAL_MS: u64 = 250;

static SESSION_CACHE: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct QBittorrent;

fn cache_key(config: &AdapterConfig) -> String {
    format!(
        "{}|{}",
        config.base_url(),
        config.username.as_deref().unwrap_or("")
    )
}

fn api_key(config: &AdapterConfig) -> Option<&str> {
    config.api_key()
}

fn login_url(config: &AdapterConfig) -> String {
    format!("{}/api/v2/auth/login", config.base_url())
}

fn endpoint(config: &AdapterConfig, path: &str) -> String {
    format!("{}{path}", config.base_url())
}

fn extract_session_cookie(reply: &mydia_net::RawReply) -> Option<String> {
    for (name, value) in &reply.headers {
        if name != "set-cookie" {
            continue;
        }
        for part in value.split(';') {
            let part = part.trim();
            if let Some((cookie_name, _)) = part.split_once('=')
                && (cookie_name == "SID" || cookie_name.starts_with("QBT_SID_"))
            {
                return Some(part.to_owned());
            }
        }
    }
    None
}

async fn login(config: &AdapterConfig) -> Result<String, ClientError> {
    let username = config
        .username
        .as_deref()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            ClientError::invalid_config(
                "qBittorrent requires either an API key (5.2+) or a username and password",
            )
        })?;
    let password = config.password.as_deref().unwrap_or("");
    if password.is_empty() && config.username.as_deref() == Some("") {
        return Err(ClientError::invalid_config(
            "qBittorrent requires either an API key (5.2+) or a username and password",
        ));
    }
    let body = http::form_body(&[
        ("username", username.to_owned()),
        ("password", password.to_owned()),
    ]);
    let request = RawRequest::method(Method::Post, login_url(config), http::TIMEOUT)
        .raw_body(body, Some("application/x-www-form-urlencoded"));
    let reply = http::send(request).await?;
    match reply.status {
        status if (200..300).contains(&status) => {
            if String::from_utf8_lossy(&reply.body).trim() == "Fails." {
                return Err(ClientError::authentication_failed(
                    "Invalid username or password",
                ));
            }
            extract_session_cookie(&reply).ok_or_else(|| {
                ClientError::authentication_failed(
                    "Failed to extract session cookie: qBittorrent returned no recognisable \
                     session cookie (expected SID or QBT_SID_<port>)",
                )
            })
        }
        401 => Err(ClientError::authentication_failed(
            "Invalid username or password",
        )),
        403 => Err(ClientError::authentication_failed(
            "Invalid username or password: User's IP may be banned for too many failed login attempts",
        )),
        status => Err(ClientError::authentication_failed(format!(
            "Login failed: HTTP {status}"
        ))),
    }
}

async fn cached_or_login(config: &AdapterConfig) -> Result<String, ClientError> {
    let key = cache_key(config);
    if let Some(cookie) = SESSION_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned()
    {
        return Ok(cookie);
    }
    let cookie = login(config).await?;
    SESSION_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, cookie.clone());
    Ok(cookie)
}

async fn send_authed(
    config: &AdapterConfig,
    request: RawRequest,
) -> Result<mydia_net::RawReply, ClientError> {
    if let Some(key) = api_key(config) {
        let request = request.header("authorization", format!("Bearer {key}"));
        let reply = http::send(request).await?;
        if reply.status == 403 {
            return Err(ClientError::authentication_failed(
                "qBittorrent rejected the API key: Regenerate the key in qBittorrent under \
                 Preferences, WebUI, API Key",
            ));
        }
        return Ok(reply);
    }
    if config.username.as_deref().is_none_or(str::is_empty) {
        return Err(ClientError::invalid_config(
            "qBittorrent requires either an API key (5.2+) or a username and password",
        ));
    }
    let cookie = cached_or_login(config).await?;
    let reply = http::send(request.clone().header("cookie", cookie)).await?;
    if reply.status != 403 {
        return Ok(reply);
    }
    // Session expired or evicted: drop it and log in once more.
    SESSION_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&cache_key(config));
    let fresh = login(config).await?;
    SESSION_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(cache_key(config), fresh.clone());
    let retry = http::send(request.header("cookie", fresh)).await?;
    if retry.status == 403 {
        return Err(ClientError::authentication_failed(
            "qBittorrent session could not be established",
        ));
    }
    Ok(retry)
}

fn parse_state(state: &str) -> DownloadState {
    match state {
        "downloading" | "stalledDL" | "metaDL" | "forcedDL" | "queuedDL" | "allocating" => {
            DownloadState::Downloading
        }
        "uploading" | "stalledUP" | "forcedUP" | "queuedUP" => DownloadState::Seeding,
        "pausedDL" | "pausedUP" | "stoppedDL" | "stoppedUP" => DownloadState::Paused,
        "error" | "missingFiles" => DownloadState::Error,
        // Unknown/transient states stay :checking rather than :error.
        _ => DownloadState::Checking,
    }
}

/// Whether the torrent is seeding and no share limit will ever stop it. The
/// `max_*` fields are the limits in effect, the global ones included, and `-1`
/// is "no limit". A limit an older qBittorrent does not report is unknown and
/// counts as set, except `max_inactive_seeding_time`, which came with 4.6. A
/// force-started torrent (`forcedUP`) was told to ignore limits, so it is left
/// to the user.
fn seeds_without_limit(torrent: &Value) -> bool {
    let unlimited = |key: &str| torrent.get(key).map(|v| v.as_f64() == Some(-1.0));
    matches!(
        torrent.get("state").and_then(Value::as_str),
        Some("uploading" | "stalledUP" | "queuedUP")
    ) && unlimited("max_ratio") == Some(true)
        && unlimited("max_seeding_time") == Some(true)
        && unlimited("max_inactive_seeding_time") != Some(false)
}

/// Whether a torrent is private, from its properties: the torrent list only
/// says so since 5.0, the properties since 4.5.1. `None` when unknown.
async fn is_private(config: &AdapterConfig, client_id: &str) -> Option<bool> {
    let request = http::request(Method::Get, endpoint(config, "/api/v2/torrents/properties"))
        .query("hash", client_id);
    let answer = match send_authed(config, request).await {
        Ok(reply) if (200..300).contains(&reply.status) => http::json_body(&reply),
        Ok(reply) => Err(http::status_error(
            &reply,
            "Failed to read torrent properties",
        )),
        Err(error) => Err(error),
    };
    match answer {
        Ok(body) => body.get("is_private").and_then(Value::as_bool),
        Err(error) => {
            tracing::warn!(client_id, %error, "Could not tell whether a torrent is private");
            None
        }
    }
}

fn parse_torrent_status(torrent: &Value) -> DownloadStatus {
    let save_path = torrent
        .get("save_path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let content_path = torrent
        .get("content_path")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .filter(|path| path.trim_end_matches('/') != save_path.trim_end_matches('/'))
        .map(|path| vec![path.to_owned()]);
    let category = torrent
        .get("category")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(|v| vec![v.to_owned()])
        .unwrap_or_default();
    let mut status = DownloadStatus::new(
        torrent
            .get("hash")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        torrent
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        parse_state(torrent.get("state").and_then(Value::as_str).unwrap_or("")),
    );
    status.progress = helpers::value_f64(torrent, "progress") * 100.0;
    status.download_speed = torrent.get("dlspeed").and_then(Value::as_i64).unwrap_or(0);
    status.upload_speed = torrent.get("upspeed").and_then(Value::as_i64).unwrap_or(0);
    status.downloaded = torrent
        .get("downloaded")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    status.uploaded = torrent.get("uploaded").and_then(Value::as_i64).unwrap_or(0);
    status.size = torrent.get("size").and_then(Value::as_i64).unwrap_or(0);
    status.eta = torrent
        .get("eta")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0);
    status.ratio = helpers::value_f64(torrent, "ratio");
    status.save_path = save_path;
    status.files = content_path;
    status.added_at = parse_timestamp_unix(torrent.get("added_on"));
    status.completed_at = parse_timestamp_unix(torrent.get("completion_on"));
    status.seeding_time = parse_non_negative_i64(torrent.get("seeding_time"));
    status.categories = category;
    status.seeds_without_limit = seeds_without_limit(torrent);
    status.private = torrent.get("private").and_then(Value::as_bool);
    status
}

fn list_query(opts: &ListOptions) -> Vec<(String, String)> {
    let mut query = Vec::new();
    if let Some(filter) = opts.filter.as_deref() {
        let mapped = match filter {
            "all" => None,
            "downloading" | "seeding" | "completed" | "paused" | "active" | "inactive" => {
                Some(filter)
            }
            _ => None,
        };
        if let Some(filter) = mapped {
            query.push(("filter".to_owned(), filter.to_owned()));
        }
    }
    if let Some(category) = &opts.category {
        query.push(("category".to_owned(), category.clone()));
    }
    if let Some(tag) = &opts.tag {
        query.push(("tag".to_owned(), tag.clone()));
    }
    query
}

fn add_request(config: &AdapterConfig, input: &TorrentInput, opts: &AddOptions) -> RawRequest {
    let url = endpoint(config, "/api/v2/torrents/add");
    let mut form_fields: Vec<(String, String)> = Vec::new();
    let mut add_field = |key: &str, value: Option<&str>| {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            form_fields.push((key.to_owned(), value.to_owned()));
        }
    };
    add_field("category", opts.category.as_deref());
    if !opts.tags.is_empty() {
        add_field("tags", Some(&opts.tags.join(",")));
    }
    add_field("savepath", opts.save_path.as_deref());
    if opts.paused {
        add_field("paused", Some("true"));
    }
    match input {
        TorrentInput::Magnet(magnet) => {
            let mut fields = vec![("urls".to_owned(), magnet.clone())];
            fields.extend(form_fields);
            let pairs: Vec<(&str, String)> = fields
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            RawRequest::method(Method::Post, url, http::TIMEOUT).raw_body(
                http::form_body(&pairs),
                Some("application/x-www-form-urlencoded"),
            )
        }
        TorrentInput::Url(link) => {
            let mut fields = vec![("urls".to_owned(), link.clone())];
            fields.extend(form_fields);
            let pairs: Vec<(&str, String)> = fields
                .iter()
                .map(|(k, v)| (k.as_str(), v.clone()))
                .collect();
            RawRequest::method(Method::Post, url, http::TIMEOUT).raw_body(
                http::form_body(&pairs),
                Some("application/x-www-form-urlencoded"),
            )
        }
        TorrentInput::File(bytes) => {
            let filename = sanitize_filename(opts.title.as_deref());
            let mut multipart = http::Multipart::new().file(
                "torrents",
                &filename,
                "application/x-bittorrent",
                bytes,
            );
            for (key, value) in form_fields {
                multipart = multipart.text(&key, &value);
            }
            let (body, content_type) = multipart.finish();
            RawRequest::method(Method::Post, url, http::TIMEOUT)
                .raw_body(body, Some(content_type.as_str()))
        }
    }
}

fn sanitize_filename(title: Option<&str>) -> String {
    let base: String = title
        .unwrap_or("file.torrent")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(200)
        .collect();
    if base.is_empty() {
        "file.torrent".to_owned()
    } else if base.ends_with(".torrent") {
        base
    } else {
        format!("{base}.torrent")
    }
}

async fn get_info(
    config: &AdapterConfig,
    query: Vec<(String, String)>,
) -> Result<Value, ClientError> {
    let mut request = http::request(Method::Get, endpoint(config, "/api/v2/torrents/info"));
    for (key, value) in query {
        request = request.query(key, value);
    }
    let reply = send_authed(config, request).await?;
    if !(200..300).contains(&reply.status) {
        return Err(http::status_error(&reply, "Failed to list torrents"));
    }
    http::json_body(&reply)
}

async fn save_path_of(config: &AdapterConfig, client_id: &str) -> Result<String, ClientError> {
    let info = get_info(config, vec![("hashes".to_owned(), client_id.to_owned())]).await?;
    let first = info
        .as_array()
        .and_then(|items| items.first())
        .ok_or_else(|| ClientError::not_found("Torrent not found"))?;
    first
        .get("save_path")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ClientError::parse_error("Torrent reported no save_path"))
}

/// The torrent's files under `save_path`; with `selected_only`, without those
/// that are not downloaded.
async fn torrent_files(
    config: &AdapterConfig,
    client_id: &str,
    save_path: &str,
    selected_only: bool,
) -> Result<Vec<String>, ClientError> {
    let request = http::request(Method::Get, endpoint(config, "/api/v2/torrents/files"))
        .query("hash", client_id);
    let reply = send_authed(config, request).await?;
    if !(200..300).contains(&reply.status) {
        return Err(http::status_error(&reply, "Failed to list torrent files"));
    }
    let body = http::json_body(&reply)?;
    let entries = body
        .as_array()
        .ok_or_else(|| ClientError::parse_error("Unexpected /torrents/files response body"))?;
    Ok(entries
        .iter()
        .filter(|entry| !selected_only || entry.get("priority").and_then(Value::as_i64) != Some(0))
        .filter_map(|entry| entry.get("name").and_then(Value::as_str))
        .filter(|name| !name.is_empty())
        .map(|name| {
            format!(
                "{}/{}",
                save_path.trim_end_matches('/'),
                name.trim_start_matches('/')
            )
        })
        .collect())
}

/// The files of a torrent that names no content path of its own: one without a
/// top folder reports the shared save path, which must not be taken for its
/// content. `None` when the client does not say (an unfinished magnet, a
/// failed request).
async fn own_files(
    config: &AdapterConfig,
    client_id: &str,
    save_path: &str,
) -> Option<Vec<String>> {
    match torrent_files(config, client_id, save_path, true).await {
        Ok(files) => (!files.is_empty()).then_some(files),
        Err(error) => {
            tracing::warn!(client_id, %error, "Could not list the files of a torrent without a folder");
            None
        }
    }
}

/// `QBittorrent.verify_torrent_present/3`: qBittorrent answers "Ok." even when
/// it silently drops bad input, so poll `/api/v2/torrents/info?hashes=<hash>`
/// (Elixir default 5 attempts, 250ms apart) and fail the add when the torrent
/// never lands. Attempts and interval come from `connection_settings`
/// (`post_add_poll_attempts`, `post_add_poll_interval_ms`), mirroring Elixir's
/// `config[:options]`.
async fn verify_torrent_present(config: &AdapterConfig, hash: &str) -> Result<(), ClientError> {
    let attempts = config
        .setting_u64("post_add_poll_attempts")
        .unwrap_or(DEFAULT_POST_ADD_POLL_ATTEMPTS);
    let interval_ms = config
        .setting_u64("post_add_poll_interval_ms")
        .unwrap_or(DEFAULT_POST_ADD_POLL_INTERVAL_MS);
    let mut attempts_left = attempts;
    loop {
        if attempts_left == 0 {
            tracing::debug!(
                hash,
                attempts,
                "qBittorrent did not report the added torrent"
            );
            return Err(ClientError::api_error(
                "Torrent not present in qBittorrent after add (may have been silently rejected)",
            ));
        }
        let present = match get_info(config, vec![("hashes".to_owned(), hash.to_owned())]).await {
            Ok(Value::Array(items)) => !items.is_empty(),
            Ok(_) => false,
            Err(error @ (ClientError::AuthenticationFailed(_) | ClientError::InvalidConfig(_))) => {
                return Err(error);
            }
            Err(_) => false,
        };
        if present {
            return Ok(());
        }
        if attempts_left > 1 {
            tokio::time::sleep(Duration::from_millis(interval_ms)).await;
        }
        attempts_left -= 1;
    }
}

async fn toggle(
    config: &AdapterConfig,
    client_id: &str,
    primary: &str,
    fallback: &str,
) -> Result<(), ClientError> {
    let body = http::form_body(&[("hashes", client_id.to_owned())]);
    let make = |path: &str| {
        RawRequest::method(Method::Post, endpoint(config, path), http::TIMEOUT)
            .raw_body(body.clone(), Some("application/x-www-form-urlencoded"))
    };
    let reply = send_authed(config, make(primary)).await?;
    if (200..300).contains(&reply.status) {
        return Ok(());
    }
    if reply.status == 404 {
        let retry = send_authed(config, make(fallback)).await?;
        if (200..300).contains(&retry.status) {
            return Ok(());
        }
        return Err(http::status_error(&retry, "Failed to toggle torrent"));
    }
    Err(http::status_error(&reply, "Failed to toggle torrent"))
}

#[async_trait]
impl DownloadClient for QBittorrent {
    fn supported_protocols(&self) -> &'static [Protocol] {
        &[Protocol::Torrent]
    }

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError> {
        let reply = send_authed(
            config,
            http::request(Method::Get, endpoint(config, "/api/v2/app/version")),
        )
        .await?;
        if reply.status != 200 {
            return Err(http::status_error(&reply, "Unexpected response status"));
        }
        Ok(
            ClientInfo::new(String::from_utf8_lossy(&reply.body).trim().to_owned())
                .with_api_version("2.x"),
        )
    }

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError> {
        let hash =
            torrent_hash::extract_with_net(input.clone(), true, &config.indexer_net()?).await?;
        let request = add_request(config, &input, opts);
        let reply = send_authed(config, request).await?;
        if !(200..300).contains(&reply.status) {
            return Err(ClientError::api_error(format!(
                "Failed to add torrent: HTTP {}",
                reply.status
            )));
        }
        let text = String::from_utf8_lossy(&reply.body);
        if text.trim().eq_ignore_ascii_case("fails.") {
            return Err(ClientError::api_error("Failed to add torrent"));
        }
        verify_torrent_present(config, &hash).await?;
        Ok(hash)
    }

    async fn default_save_path(
        &self,
        config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        let request = http::request(Method::Get, endpoint(config, "/api/v2/app/defaultSavePath"));
        let reply = send_authed(config, request).await?;
        if !(200..300).contains(&reply.status) {
            return Err(http::status_error(
                &reply,
                "Failed to read the default save path",
            ));
        }
        Ok(Some(String::from_utf8_lossy(&reply.body).trim().to_owned()))
    }

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError> {
        let body = get_info(config, vec![("hashes".to_owned(), client_id.to_owned())]).await?;
        match body.as_array().and_then(|items| items.first()) {
            Some(torrent) => {
                let mut status = parse_torrent_status(torrent);
                if status.files.is_none() && !status.save_path.is_empty() {
                    status.files = own_files(config, client_id, &status.save_path).await;
                }
                if status.seeds_without_limit && status.private.is_none() {
                    status.private = is_private(config, client_id).await;
                }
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
        let body = get_info(config, list_query(opts)).await?;
        let items = body
            .as_array()
            .ok_or_else(|| ClientError::parse_error("Unexpected response body"))?;
        let statuses: Vec<_> = items.iter().map(parse_torrent_status).collect();
        Ok(helpers::filter_statuses(statuses, opts.filter.as_deref()))
    }

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError> {
        let body = http::form_body(&[
            ("hashes", client_id.to_owned()),
            ("deleteFiles", opts.delete_files.to_string()),
        ]);
        let request = RawRequest::method(
            Method::Post,
            endpoint(config, "/api/v2/torrents/delete"),
            http::TIMEOUT,
        )
        .raw_body(body, Some("application/x-www-form-urlencoded"));
        let reply = send_authed(config, request).await?;
        match reply.status {
            status if (200..300).contains(&status) => Ok(()),
            404 => Err(ClientError::not_found("Torrent not found")),
            _ => Err(http::status_error(&reply, "Failed to remove torrent")),
        }
    }

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        toggle(
            config,
            client_id,
            "/api/v2/torrents/pause",
            "/api/v2/torrents/stop",
        )
        .await
    }

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError> {
        toggle(
            config,
            client_id,
            "/api/v2/torrents/resume",
            "/api/v2/torrents/start",
        )
        .await
    }

    async fn list_files(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<Vec<String>, ClientError> {
        let save_path = save_path_of(config, client_id).await?;
        torrent_files(config, client_id, &save_path, false).await
    }

    async fn selected_files(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<Vec<String>, ClientError> {
        let save_path = save_path_of(config, client_id).await?;
        torrent_files(config, client_id, &save_path, true).await
    }

    async fn set_share_limits(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        ratio: Option<f64>,
        seed_time: Option<i64>,
    ) -> Result<(), ClientError> {
        let ratio_limit = ratio.unwrap_or(-1.0);
        let time_limit = seed_time.map_or(-1, |seconds| (seconds + 59) / 60);
        let body = http::form_body(&[
            ("hashes", client_id.to_owned()),
            ("ratioLimit", format!("{ratio_limit}")),
            ("seedingTimeLimit", time_limit.to_string()),
            ("inactiveSeedingTimeLimit", "-2".to_owned()),
        ]);
        let request = RawRequest::method(
            Method::Post,
            endpoint(config, "/api/v2/torrents/setShareLimits"),
            http::TIMEOUT,
        )
        .raw_body(body, Some("application/x-www-form-urlencoded"));
        let reply = send_authed(config, request).await?;
        if (200..300).contains(&reply.status) {
            Ok(())
        } else {
            Err(http::status_error(&reply, "Failed to set share limits"))
        }
    }
}
