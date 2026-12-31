//! Shared domain types for the `downloads` slice.

use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::built_in::BuiltIn;
use crate::seeding_goal::SeedingGoalView;

/// The download client types Elixir supports (`DownloadClientConfig.@client_types`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClientType {
    Qbittorrent,
    Transmission,
    Rqbit,
    Rtorrent,
    Blackhole,
    Sabnzbd,
    Nzbget,
    Debrid,
}

impl ClientType {
    pub const ALL: [Self; 8] = [
        Self::Qbittorrent,
        Self::Transmission,
        Self::Rqbit,
        Self::Rtorrent,
        Self::Blackhole,
        Self::Sabnzbd,
        Self::Nzbget,
        Self::Debrid,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Qbittorrent => "qbittorrent",
            Self::Transmission => "transmission",
            Self::Rqbit => "rqbit",
            Self::Rtorrent => "rtorrent",
            Self::Blackhole => "blackhole",
            Self::Sabnzbd => "sabnzbd",
            Self::Nzbget => "nzbget",
            Self::Debrid => "debrid",
        }
    }

    /// Types whose torrents carry a category/label Mydia can read back.
    #[must_use]
    pub const fn category_capable(self) -> bool {
        matches!(self, Self::Qbittorrent | Self::Transmission)
    }

    /// Clients that never seed, so import may consume their source.
    #[must_use]
    pub const fn non_seeding(self) -> bool {
        matches!(self, Self::Sabnzbd | Self::Nzbget | Self::Debrid)
    }

    /// Torrent clients that stop a torrent at its seeding limit
    /// (`ClientRemoval.@seed_aware`).
    #[must_use]
    pub const fn seed_aware(self) -> bool {
        matches!(
            self,
            Self::Qbittorrent | Self::Transmission | Self::Rtorrent
        )
    }

    /// Torrent clients Mydia can watch seeding, so a removal can wait for it.
    #[must_use]
    pub const fn seeding_guard(self) -> bool {
        self.seed_aware() || matches!(self, Self::Rqbit)
    }

    /// Clients that write one folder per job (Usenet).
    #[must_use]
    pub const fn job_folder(self) -> bool {
        matches!(self, Self::Sabnzbd | Self::Nzbget)
    }
}

impl fmt::Display for ClientType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ClientType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "qbittorrent" => Ok(Self::Qbittorrent),
            "transmission" => Ok(Self::Transmission),
            "rqbit" => Ok(Self::Rqbit),
            "rtorrent" => Ok(Self::Rtorrent),
            "blackhole" => Ok(Self::Blackhole),
            "sabnzbd" => Ok(Self::Sabnzbd),
            "nzbget" => Ok(Self::Nzbget),
            "debrid" => Ok(Self::Debrid),
            other => Err(format!(
                "type must be one of: qbittorrent, transmission, rqbit, rtorrent, blackhole, sabnzbd, nzbget, debrid (got {other:?})"
            )),
        }
    }
}

/// What a download client adapter accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Torrent,
    Nzb,
}

/// Torrent/NZB input handed to an adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TorrentInput {
    Magnet(String),
    File(Vec<u8>),
    Url(String),
}

impl TorrentInput {
    pub fn is_nzb(&self) -> bool {
        match self {
            Self::File(bytes) => {
                let head = &bytes[..bytes.len().min(1024)];
                head.starts_with(b"<?xml") || head.windows(4).any(|w| w == b"<nzb")
            }
            _ => false,
        }
    }
}

/// Options for adding a torrent/NZB to a client.
#[derive(Debug, Clone, Default)]
pub struct AddOptions {
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub save_path: Option<String>,
    pub paused: bool,
    pub title: Option<String>,
    pub priority: Option<String>,
    pub only_files: Option<Vec<u32>>,
    pub initial_peers: Option<Vec<String>>,
}

/// One file of a torrent's listing before add (`Client.torrent_listing/0`):
/// the index `only_files` takes, the relative path and its length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentFileEntry {
    pub index: u32,
    pub path: String,
    pub length: i64,
}

/// One file of an added torrent (`Structs.TorrentFile`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TorrentFile {
    pub index: u32,
    /// Relative to the torrent's folder.
    pub path: String,
    pub size: i64,
    /// Whether the client downloads it.
    pub included: bool,
    pub downloaded: i64,
}

/// A torrent's files and peers, listed without adding it
/// (`Client.torrent_listing/0`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TorrentListing {
    pub files: Vec<TorrentFileEntry>,
    pub peers: Vec<String>,
}

/// Options for listing torrents from a client.
#[derive(Debug, Clone, Default)]
pub struct ListOptions {
    pub filter: Option<String>,
    pub category: Option<String>,
    pub tag: Option<String>,
    /// Client ids tracked by Mydia (debrid providers only know the jobs we
    /// submitted).
    pub tracked_ids: Vec<String>,
}

/// Options for removing a torrent/NZB from a client.
#[derive(Debug, Clone, Copy, Default)]
pub struct RemoveOptions {
    pub delete_files: bool,
}

/// Client version information (`Structs.ClientInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ClientInfo {
    pub version: String,
    pub api_version: Option<String>,
    pub rpc_version: Option<String>,
}

impl ClientInfo {
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            api_version: None,
            rpc_version: None,
        }
    }

    #[must_use]
    pub fn with_api_version(mut self, value: impl Into<String>) -> Self {
        self.api_version = Some(value.into());
        self
    }
}

/// Normalised download state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DownloadState {
    Downloading,
    Seeding,
    Paused,
    Checking,
    Queued,
    Error,
    Completed,
    Unknown,
}

impl DownloadState {
    /// The Elixir `EnrichedDownload.status` string.
    #[must_use]
    pub const fn status_str(self) -> &'static str {
        match self {
            Self::Downloading => "downloading",
            Self::Seeding => "seeding",
            Self::Paused => "paused",
            Self::Checking => "checking",
            Self::Queued => "queued",
            Self::Error => "failed",
            Self::Completed => "completed",
            Self::Unknown => "unknown",
        }
    }
}

/// Per-file progress reported by rqbit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FileProgress {
    pub index: u32,
    pub path: String,
    pub length: i64,
    pub have: i64,
}

/// A download client's view of one torrent/NZB (`Structs.DownloadStatus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DownloadStatus {
    pub id: String,
    pub name: String,
    pub state: DownloadState,
    /// Percent, `0.0..=100.0`.
    pub progress: f64,
    pub download_speed: i64,
    pub upload_speed: i64,
    pub downloaded: i64,
    pub uploaded: i64,
    pub size: i64,
    pub eta: Option<i64>,
    pub ratio: f64,
    pub save_path: String,
    pub added_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub seeding_time: Option<i64>,
    pub failure_category: Option<String>,
    pub failure_detail: Option<String>,
    pub files: Option<Vec<String>>,
    pub file_progress: Option<Vec<FileProgress>>,
    pub uploaded_session_only: bool,
    pub observed_at: Option<DateTime<Utc>>,
    pub categories: Vec<String>,
    /// The torrent is seeding and the client has no limit that would ever stop
    /// it. Set by `get_status` of qBittorrent and Transmission; rTorrent does
    /// not say whether its ratio handling is on, and rqbit has no limits.
    #[serde(default)]
    pub seeds_without_limit: bool,
    /// Whether the torrent is private, when the client says.
    #[serde(default)]
    pub private: Option<bool>,
}

impl DownloadStatus {
    pub fn new(id: impl Into<String>, name: impl Into<String>, state: DownloadState) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            state,
            progress: 0.0,
            download_speed: 0,
            upload_speed: 0,
            downloaded: 0,
            uploaded: 0,
            size: 0,
            eta: None,
            ratio: 0.0,
            save_path: String::new(),
            added_at: None,
            completed_at: None,
            seeding_time: None,
            failure_category: None,
            failure_detail: None,
            files: None,
            file_progress: None,
            uploaded_session_only: false,
            observed_at: None,
            categories: Vec::new(),
            seeds_without_limit: false,
            private: None,
        }
    }
}

/// Health status values (Elixir `Health.health_status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    Healthy,
    Unhealthy,
    Unknown,
    Disabled,
}

/// Cached/on-demand health result of one integration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct HealthResult {
    pub status: HealthStatus,
    pub checked_at: Option<DateTime<Utc>>,
    pub details: Value,
    pub error: Option<String>,
}

impl HealthResult {
    pub fn healthy(info: &ClientInfo) -> Self {
        Self {
            status: HealthStatus::Healthy,
            checked_at: Some(Utc::now()),
            details: serde_json::to_value(info).unwrap_or(Value::Null),
            error: None,
        }
    }

    pub fn unhealthy(message: impl Into<String>) -> Self {
        Self {
            status: HealthStatus::Unhealthy,
            checked_at: Some(Utc::now()),
            details: Value::Object(serde_json::Map::default()),
            error: Some(message.into()),
        }
    }

    pub fn unknown() -> Self {
        Self {
            status: HealthStatus::Unknown,
            checked_at: None,
            details: Value::Object(serde_json::Map::default()),
            error: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            status: HealthStatus::Disabled,
            checked_at: None,
            details: Value::Object(serde_json::Map::default()),
            error: None,
        }
    }
}

/// A client configuration as stored in `download_client_configs` or declared
/// by the environment (`DOWNLOAD_CLIENT_<N>_*`).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientConfig {
    pub id: String,
    pub name: String,
    pub client_type: ClientType,
    pub enabled: bool,
    pub priority: i32,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub use_ssl: bool,
    pub url_base: Option<String>,
    pub web_ui_url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
    pub category: Option<String>,
    pub categories: Value,
    pub priority_profile: Value,
    pub incomplete_grace_minutes: i32,
    pub download_directory: Option<String>,
    pub connection_settings: Value,
    pub remove_completed: bool,
    pub external_torrents: String,
    pub updated_by_id: Option<Uuid>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    /// Environment/YAML declarations are read-only through the API.
    pub runtime: bool,
    /// Set on the managed built-in client: every adapter call asks it first
    /// whether the client may be used now.
    pub built_in: Option<BuiltIn>,
}

impl ClientConfig {
    /// Whether Remove After Import deletes an imported torrent, files included,
    /// once it is stopped.
    #[must_use]
    pub const fn removes_stopped(&self) -> bool {
        self.remove_completed && self.client_type.seed_aware()
    }

    pub fn adapter_config(&self) -> crate::clients::AdapterConfig {
        crate::clients::AdapterConfig {
            client_type: self.client_type,
            host: self.host.clone(),
            port: self.port,
            use_ssl: self.use_ssl,
            username: self.username.clone(),
            password: self.password.clone(),
            api_key: self.api_key.clone(),
            url_base: self.url_base.clone(),
            connection_settings: self.connection_settings.clone(),
            categories: self.categories.clone(),
            priority_profile: self.priority_profile.clone(),
            download_directory: self.download_directory.clone(),
            incomplete_grace_minutes: Some(self.incomplete_grace_minutes),
            indexer_client: None,
            other_client: None,
            built_in: self.built_in.clone(),
        }
    }

    /// Logs that the client's downloads could not be listed. The built-in
    /// client refuses every call until the VPN is up, so while that is still
    /// starting it is nothing to warn about.
    pub(crate) fn log_failed_listing(&self, error: &crate::clients::ClientError) {
        if self.refused_by_starting_vpn(error) {
            tracing::debug!(
                client = %self.name,
                %error,
                "Download client is waiting for the VPN to start"
            );
        } else {
            tracing::warn!(
                client = %self.name,
                %error,
                "Failed to list downloads from client"
            );
        }
    }

    /// Whether `error` is the built-in client's own refusal
    /// ([`BuiltIn::guard`]) because of a VPN still starting. The VPN's state
    /// alone does not tell: a call it let through can fail for another reason
    /// just before the VPN restarts.
    fn refused_by_starting_vpn(&self, error: &crate::clients::ClientError) -> bool {
        self.built_in.as_ref().is_some_and(|built_in| {
            built_in.vpn_status().starting()
                && built_in
                    .vpn_blocking_reason()
                    .is_some_and(|reason| reason.describe() == error.message())
        })
    }

    /// Whether this is the managed built-in torrent client
    /// (`BuiltIn.managed?/1`).
    #[must_use]
    pub fn is_managed(&self) -> bool {
        self.connection_settings
            .get("managed")
            .and_then(Value::as_bool)
            == Some(true)
    }

    /// The browser address for this client's own web UI, or `None` when the
    /// type has none or the client is the managed built-in one.
    #[must_use]
    pub fn web_ui_url(&self) -> Option<String> {
        if self.is_managed() {
            return None;
        }
        if let Some(url) = self.web_ui_url.as_deref()
            && valid_web_ui_url(url)
        {
            return Some(url.to_owned());
        }
        self.derived_web_ui_url()
    }

    fn derived_web_ui_url(&self) -> Option<String> {
        let host = self.host.as_deref().filter(|h| !h.is_empty())?;
        let (default_base, suffix) = match self.client_type {
            ClientType::Qbittorrent => ("/", ""),
            ClientType::Transmission => ("/transmission/", "web/"),
            ClientType::Rqbit => ("/", "web/"),
            ClientType::Sabnzbd => ("/", ""),
            ClientType::Nzbget => ("/", ""),
            ClientType::Rtorrent | ClientType::Blackhole | ClientType::Debrid => return None,
        };
        let scheme = if self.use_ssl { "https" } else { "http" };
        let authority = match self.port {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let base = self.url_base.as_deref().unwrap_or(default_base);
        Some(format!(
            "{scheme}://{authority}{}{suffix}",
            normalize_base(base)
        ))
    }
}

pub fn normalize_base(base: &str) -> String {
    if base.is_empty() {
        return "/".to_owned();
    }
    let base = if base.starts_with('/') {
        base.to_owned()
    } else {
        format!("/{base}")
    };
    if base.ends_with('/') {
        base
    } else {
        format!("{base}/")
    }
}

/// `DownloadClientConfig.valid_web_ui_url?/1`: an absolute http(s) URL with a host.
#[must_use]
pub fn valid_web_ui_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| {
        matches!(parsed.scheme(), "http" | "https")
            && parsed.host_str().is_some_and(|host| !host.is_empty())
    })
}

/// Request body for creating/updating a download client configuration.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct ClientConfigInput {
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub client_type: Option<String>,
    pub enabled: Option<bool>,
    pub priority: Option<i32>,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub use_ssl: Option<bool>,
    pub url_base: Option<String>,
    pub web_ui_url: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
    pub category: Option<String>,
    pub categories: Option<Value>,
    pub priority_profile: Option<Value>,
    pub incomplete_grace_minutes: Option<i32>,
    pub download_directory: Option<String>,
    pub connection_settings: Option<Value>,
    pub remove_completed: Option<bool>,
    pub external_torrents: Option<String>,
}

/// A client as the list endpoint reports it (matching Elixir's
/// `DownloadClientController.index/2` shape plus the full admin fields in
/// `ClientView` for editing).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ClientSummary {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: ClientType,
    pub enabled: bool,
    pub priority: i32,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub use_ssl: bool,
    pub health: HealthResult,
    /// Downloads still waiting on this client (`count_downloads_for_client/1`).
    pub pending_download_count: u64,
    /// Declared by the environment, so read-only.
    pub runtime: bool,
    /// The legacy single category.
    pub category: Option<String>,
    /// Per-content-type categories (`movie`, `tv`, `music`).
    pub categories: Value,
    /// How torrents already in the client are treated (`auto`, `adopt`, ...).
    pub external_torrents: String,
    /// A blackhole client's watch folder.
    pub watch_folder: Option<String>,
    /// A debrid client's provider slug.
    pub provider: Option<String>,
    /// Whether the client pulls completed torrents from a seedbox over SFTP.
    pub remote_fetch_enabled: bool,
    /// The browser address of the client's own web UI (`DownloadClientConfig.web_ui_url/1`).
    pub web_ui_url: Option<String>,
}

impl ClientSummary {
    #[must_use]
    pub fn new(config: &ClientConfig, health: HealthResult, pending_download_count: u64) -> Self {
        let setting = |key: &str| {
            config
                .connection_settings
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        // `enabled` is stored as whatever the form submitted: the boolean or the string "true".
        let remote_fetch_enabled = config
            .connection_settings
            .get("remote_fetch")
            .and_then(|v| v.get("enabled"))
            .is_some_and(|v| *v == Value::Bool(true) || v.as_str() == Some("true"));
        Self {
            id: config.id.clone(),
            name: config.name.clone(),
            client_type: config.client_type,
            enabled: config.enabled,
            priority: config.priority,
            host: config.host.clone(),
            port: config.port,
            use_ssl: config.use_ssl,
            health,
            pending_download_count,
            runtime: config.runtime,
            category: config.category.clone(),
            categories: config.categories.clone(),
            external_torrents: config.external_torrents.clone(),
            watch_folder: setting("watch_folder"),
            provider: setting("provider"),
            remote_fetch_enabled,
            web_ui_url: config.web_ui_url(),
        }
    }
}

/// A full client configuration view (admin only; secrets are never returned
/// raw, only whether one is set).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ClientView {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub client_type: ClientType,
    pub enabled: bool,
    pub priority: i32,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub use_ssl: bool,
    pub url_base: Option<String>,
    pub web_ui_url: Option<String>,
    pub username: Option<String>,
    pub has_password: bool,
    pub has_api_key: bool,
    pub category: Option<String>,
    pub categories: Value,
    pub priority_profile: Value,
    pub incomplete_grace_minutes: i32,
    pub download_directory: Option<String>,
    pub connection_settings: Value,
    pub remove_completed: bool,
    pub external_torrents: String,
    pub runtime: bool,
    pub updated_at: Option<DateTime<Utc>>,
    pub health: HealthResult,
}

impl ClientView {
    pub fn new(config: &ClientConfig, health: HealthResult) -> Self {
        Self {
            id: config.id.clone(),
            name: config.name.clone(),
            client_type: config.client_type,
            enabled: config.enabled,
            priority: config.priority,
            host: config.host.clone(),
            port: config.port,
            use_ssl: config.use_ssl,
            url_base: config.url_base.clone(),
            web_ui_url: config.web_ui_url(),
            username: config.username.clone(),
            has_password: config.password.as_deref().is_some_and(|v| !v.is_empty()),
            has_api_key: config.api_key.as_deref().is_some_and(|v| !v.is_empty()),
            category: config.category.clone(),
            categories: config.categories.clone(),
            priority_profile: config.priority_profile.clone(),
            incomplete_grace_minutes: config.incomplete_grace_minutes,
            download_directory: config.download_directory.clone(),
            connection_settings: config.connection_settings.clone(),
            remove_completed: config.remove_completed,
            external_torrents: config.external_torrents.clone(),
            runtime: config.runtime,
            updated_at: config.updated_at,
            health,
        }
    }
}

/// Path-mapping CRUD request.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct PathMappingInput {
    pub remote_prefix: Option<String>,
    pub local_prefix: Option<String>,
}

/// A configured remote→local path rewrite.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PathMappingView {
    pub id: String,
    pub remote_prefix: String,
    pub local_prefix: String,
    pub runtime: bool,
    pub updated_by_id: Option<Uuid>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
}

/// A release-blacklist row.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ReleaseBlacklistView {
    pub id: Uuid,
    pub indexer: String,
    pub guid: String,
    /// `guid` with credentials stripped (`Helpers.redact_url/1`), what the admin page shows.
    pub redacted_guid: String,
    pub title: String,
    pub failure_reason: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub inserted_at: Option<DateTime<Utc>>,
    pub info_hash: Option<String>,
    pub fallback_guid: Option<String>,
}

/// Request body for adding a blacklist row manually.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ReleaseBlacklistInput {
    pub indexer: String,
    pub guid: String,
    pub title: String,
    pub failure_reason: String,
    pub expires_at: Option<DateTime<Utc>>,
    pub ttl_days: Option<i64>,
    pub info_hash: Option<String>,
    pub fallback_guid: Option<String>,
}

/// Stored path-mapping suggestion on a failed download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PathMappingSuggestion {
    pub remote_prefix: String,
    pub local_prefix: String,
}

/// A tracked download enriched with live client status (`Structs.EnrichedDownload`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DownloadView {
    pub id: Uuid,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub title: String,
    pub indexer: Option<String>,
    pub download_url: Option<String>,
    pub download_client: Option<String>,
    pub download_client_id: Option<String>,
    pub metadata: Value,
    pub match_status: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub status: String,
    pub progress: f64,
    pub download_speed: i64,
    pub upload_speed: i64,
    pub eta: Option<i64>,
    pub size: i64,
    pub downloaded: i64,
    pub uploaded: i64,
    pub ratio: f64,
    pub live_uploaded: Option<i64>,
    pub live_uploaded_at: Option<DateTime<Utc>>,
    pub uploaded_session_only: bool,
    pub seeding_time: Option<i64>,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    pub save_path: Option<String>,
    pub files: Option<Vec<String>>,
    pub file_progress: Option<Vec<FileProgress>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub client_completed_at: Option<DateTime<Utc>>,
    pub error_message: Option<String>,
    pub client_failure_category: Option<String>,
    pub client_error_detail: Option<String>,
    pub db_completed_at: Option<DateTime<Utc>>,
    pub imported_at: Option<DateTime<Utc>>,
    /// `DownloadsLive.Rows.annotate_rematch_eligibility/1`: `Some(true)` when
    /// an imported row resolves to exactly one non-trashed imported file, so
    /// it can be re-matched as a unit; `None` while not imported.
    pub rematch_eligible: Option<bool>,
    pub import_retry_count: Option<i32>,
    pub import_last_error: Option<String>,
    pub import_failure_reason: Option<String>,
    pub import_reported_path: Option<String>,
    pub import_next_retry_at: Option<DateTime<Utc>>,
    pub import_failed_at: Option<DateTime<Utc>>,
    pub content_checked_at: Option<DateTime<Utc>>,
    pub path_mapping_suggestion: Option<PathMappingSuggestion>,
    pub path_mapping_affected_count: Option<i64>,
    pub last_progress_at: Option<DateTime<Utc>>,
    pub last_known_bytes: Option<i64>,
    pub last_observed_at: Option<DateTime<Utc>>,
    pub stalled_since: Option<DateTime<Utc>>,
    /// When the download monitor gives up on a stalled download, removes it
    /// and searches again. Set by the API layer on stalled rows only.
    pub stall_deadline_at: Option<DateTime<Utc>>,
    /// The title used up its automatic rejections, so the monitor leaves the
    /// stalled download alone (`DownloadsLive.Rows.annotate_auto_reject_cap/1`).
    pub auto_reject_capped: bool,
    pub in_client: Option<bool>,
    pub client_config_state: Option<String>,
    pub adoptable_client: Option<String>,
    pub removal_requested_at: Option<DateTime<Utc>>,
    pub removal_kind: Option<String>,
    pub removal_delete_files: bool,
    pub removal_error: Option<String>,
    pub status_as_of: Option<DateTime<Utc>>,
    /// The library title the row belongs to (the show for an episode), when
    /// the caller may see it. Set by the API layer from the library's public
    /// lookups (`ListView.display_title/1`).
    pub media_title: Option<String>,
    /// `movie` or `tv_show` of the library item behind `media_title`.
    pub media_type: Option<String>,
    /// The library item the title links to: the download's own item, else
    /// its episode's show (`ListView.media_item_id/1`).
    pub library_item_id: Option<Uuid>,
    pub episode_season: Option<i32>,
    pub episode_number: Option<i32>,
    pub episode_title: Option<String>,
    /// Progress toward the tracker's terms and the operator's seeding
    /// target, when either applies.
    pub seeding_goal: Option<SeedingGoalView>,
    /// Whether an imported torrent still uploads. `None` before the import,
    /// for clients that do not seed and once the torrent left its client.
    pub imported_seeding: Option<ImportedSeeding>,
}

/// The seeding of an imported torrent that is still in its client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct ImportedSeeding {
    /// Stopped in the client: it can be resumed, but uploads nothing.
    pub paused: bool,
    /// False when Remove After Import would take a stopped torrent, files
    /// included, so pausing it would delete it.
    pub can_pause: bool,
}

/// Parameters for removing a download asynchronously (`Removal.request/3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RemovalKind {
    Cancel,
    Clear,
    Reject,
}

impl RemovalKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Clear => "clear",
            Self::Reject => "reject",
        }
    }

    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "cancel" => Ok(Self::Cancel),
            "clear" => Ok(Self::Clear),
            "reject" => Ok(Self::Reject),
            other => Err(format!(
                "removal kind must be one of: cancel, clear, reject (got {other:?})"
            )),
        }
    }
}

/// What `POST /downloads/{id}/retry` should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetryKind {
    /// Clear import failure fields and enqueue `Mydia.Jobs.MediaImport`.
    Import,
    /// Delete the row and grab the same release again.
    Regrab,
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use mydia_vpn::status::{StatusSnapshot, VpnState};

    use super::*;
    use crate::built_in::Runtime;
    use crate::built_in::config::{BuiltInConfig, OtherClients, Section, SystemProbe};
    use crate::built_in::engine::Credentials;
    use crate::clients::ClientError;

    #[test]
    fn only_the_refusal_of_a_starting_vpn_is_expected() {
        let status = StatusSnapshot {
            vpn: VpnState::Connecting,
            expected_up_by: Some(Instant::now() + Duration::from_mins(1)),
            ..StatusSnapshot::default()
        };
        let built_in =
            BuiltIn::new(mydia_events::EventBus::new(1)).with_vpn_status(move || status.clone());
        let mut config = BuiltInConfig::from_section(
            &Section::default(),
            &HashMap::new(),
            OtherClients::NONE,
            None,
            &SystemProbe {
                rqbit_path: "rqbit".to_owned(),
            },
        );
        config.tunnel = Some("tun0".to_owned());
        built_in.put_runtime(Some(Runtime {
            credentials: Credentials {
                username: "mydia".to_owned(),
                password: "secret".to_owned(),
            },
            config: std::sync::Arc::new(config),
        }));
        let client = built_in.client_config().unwrap();

        assert!(client.refused_by_starting_vpn(&built_in.guard().unwrap_err()));
        assert!(!client.refused_by_starting_vpn(&ClientError::api_error("HTTP 500")));
    }
}
