//! Download client adapter trait, registry and shared helpers.

pub mod blackhole;
pub mod debrid;
pub mod helpers;
mod http;
pub mod nzbget;
pub mod qbittorrent;
pub mod rqbit;
pub mod rtorrent;
pub mod sabnzbd;
pub mod torrent_hash;
pub mod transmission;

use async_trait::async_trait;
use mydia_core::error::{Classify, ErrorKind};
use serde_json::Value;

use crate::model::{
    AddOptions, ClientInfo, ClientType, DownloadStatus, ListOptions, Protocol, RemoveOptions,
    TorrentFile, TorrentInput, TorrentListing,
};

/// Error returned by download client adapters, mirroring
/// `Mydia.Downloads.Client.Error`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("{0}")]
    ConnectionFailed(String),
    #[error("{0}")]
    AuthenticationFailed(String),
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    InvalidTorrent(String),
    #[error("{0}")]
    DuplicateTorrent(String),
    /// A magnet's file list could not be found in time while the client was
    /// answering: nobody is sharing the torrent.
    #[error("{0}")]
    NoMetadata(String),
    /// The torrent's files are already on disk and the client does not own
    /// them.
    #[error("{0}")]
    FileExists(String),
    #[error("{0}")]
    InsufficientSpace(String),
    #[error("{0}")]
    InvalidConfig(String),
    #[error("{0}")]
    ApiError(String),
    /// The client answered but can take nothing at the moment, whatever the
    /// release: a request, slot or quota limit, or a disk it cannot write to.
    #[error("{0}")]
    Limited(String),
    #[error("{0}")]
    NetworkError(String),
    #[error("{0}")]
    ParseError(String),
    #[error("{0}")]
    Unsupported(String),
}

impl ClientError {
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::InvalidConfig(message.into())
    }

    pub fn invalid_torrent(message: impl Into<String>) -> Self {
        Self::InvalidTorrent(message.into())
    }

    pub fn api_error(message: impl Into<String>) -> Self {
        Self::ApiError(message.into())
    }

    pub fn limited(message: impl Into<String>) -> Self {
        Self::Limited(message.into())
    }

    pub fn authentication_failed(message: impl Into<String>) -> Self {
        Self::AuthenticationFailed(message.into())
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::ParseError(message.into())
    }

    pub fn connection_failed(message: impl Into<String>) -> Self {
        Self::ConnectionFailed(message.into())
    }

    pub fn network_error(message: impl Into<String>) -> Self {
        Self::NetworkError(message.into())
    }

    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::Unsupported(message.into())
    }

    #[must_use]
    pub const fn is_not_found(&self) -> bool {
        matches!(self, Self::NotFound(_))
    }

    #[must_use]
    pub fn message(&self) -> String {
        self.to_string()
    }

    /// `Client.Error.message/1`: the message behind its type ("Timeout: ...").
    #[must_use]
    pub fn labelled(&self) -> String {
        let label = match self {
            Self::ConnectionFailed(_) => "Connection failed",
            Self::AuthenticationFailed(_) => "Authentication failed",
            Self::Timeout(_) => "Timeout",
            Self::NotFound(_) => "Not found",
            Self::InvalidTorrent(_) => "Invalid torrent",
            Self::DuplicateTorrent(_) => "Duplicate torrent",
            Self::NoMetadata(_) => "No metadata",
            Self::FileExists(_) => "File exists",
            Self::InsufficientSpace(_) => "Insufficient space",
            Self::InvalidConfig(_) => "Invalid config",
            Self::ApiError(_) | Self::Limited(_) => "Api error",
            Self::NetworkError(_) => "Network error",
            Self::ParseError(_) => "Parse error",
            Self::Unsupported(_) => "Unsupported",
        };
        format!("{label}: {self}")
    }
}

impl Classify for ClientError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound(_) => ErrorKind::NotFound,
            Self::InvalidTorrent(_) | Self::InvalidConfig(_) => ErrorKind::Invalid,
            Self::DuplicateTorrent(_) | Self::FileExists(_) | Self::InsufficientSpace(_) => {
                ErrorKind::Conflict
            }
            Self::AuthenticationFailed(_)
            | Self::NoMetadata(_)
            | Self::ConnectionFailed(_)
            | Self::Timeout(_)
            | Self::NetworkError(_)
            | Self::ApiError(_)
            | Self::Limited(_) => ErrorKind::Unavailable,
            Self::ParseError(_) | Self::Unsupported(_) => ErrorKind::Internal,
        }
    }
}

/// Connection details handed to an adapter (Elixir's `config_to_map/1`).
#[derive(Debug, Clone)]
pub struct AdapterConfig {
    pub client_type: ClientType,
    pub host: Option<String>,
    pub port: Option<i32>,
    pub use_ssl: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub api_key: Option<String>,
    pub url_base: Option<String>,
    pub connection_settings: Value,
    pub categories: Value,
    pub priority_profile: Value,
    pub download_directory: Option<String>,
    pub incomplete_grace_minutes: Option<i32>,
    /// The indexers egress client, attached by the download service for
    /// indexer-side fetches (Elixir `Mydia.Net.Egress` `:indexers`).
    pub indexer_client: Option<mydia_net::Client>,
    /// The `other` egress client, attached for debrid clients: a provider is
    /// an internet service, so its API and file downloads follow the
    /// outbound proxy, unlike a client on the local network.
    pub other_client: Option<mydia_net::Client>,
    /// The managed built-in client, which refuses calls while it cannot work.
    pub built_in: Option<crate::built_in::BuiltIn>,
}

impl AdapterConfig {
    /// Refuses a call to the managed built-in client while it cannot work
    /// (`BuiltIn.guard/3`). A config marked managed without its handle is
    /// refused too, so a lost handle never bypasses the VPN check.
    ///
    /// # Errors
    ///
    /// [`ClientError::ConnectionFailed`] with the reason.
    pub fn guard_managed(&self) -> Result<(), ClientError> {
        if let Some(built_in) = &self.built_in {
            return built_in.guard();
        }
        if self.setting_bool("managed") {
            return Err(ClientError::connection_failed(
                crate::built_in::status::BlockReason::EngineStarting.describe(),
            ));
        }
        Ok(())
    }

    /// The client to fetch an indexer URL with: the indexers egress category
    /// client the download service attached (`Downloads::adapter_config`).
    /// Without one the fetch is refused rather than sent direct, so an
    /// unattached config can never bypass the indexers proxy or VPN gate
    /// (Elixir's `Egress.get(:indexers, ..)` always applies it).
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidConfig`] when no indexers client was attached.
    pub fn indexer_net(&self) -> Result<mydia_net::Client, ClientError> {
        self.indexer_client.clone().ok_or_else(|| {
            ClientError::invalid_config(
                "no indexers egress client attached to this adapter config; refusing a direct fetch",
            )
        })
    }

    /// The client for a debrid provider's API and file downloads. Without one
    /// the request is refused rather than sent direct, as in
    /// [`indexer_net`](Self::indexer_net).
    ///
    /// # Errors
    ///
    /// [`ClientError::InvalidConfig`] when no `other` client was attached.
    pub fn other_net(&self) -> Result<mydia_net::Client, ClientError> {
        self.other_client.clone().ok_or_else(|| {
            ClientError::invalid_config(
                "no egress client attached to this adapter config; refusing a direct request",
            )
        })
    }

    /// A string under `connection_settings`.
    #[must_use]
    pub fn setting_str(&self, key: &str) -> Option<&str> {
        self.connection_settings
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
    }

    #[must_use]
    pub fn setting_bool(&self, key: &str) -> bool {
        match self.connection_settings.get(key) {
            Some(Value::Bool(v)) => *v,
            Some(Value::String(v)) => v == "true",
            _ => false,
        }
    }

    /// A non-negative integer under `connection_settings` (a JSON number or a
    /// numeric string).
    #[must_use]
    pub fn setting_u64(&self, key: &str) -> Option<u64> {
        match self.connection_settings.get(key)? {
            Value::Number(number) => number.as_u64(),
            Value::String(text) => text.trim().parse().ok(),
            _ => None,
        }
    }

    #[must_use]
    pub fn api_key(&self) -> Option<&str> {
        self.api_key
            .as_deref()
            .filter(|v| !v.is_empty())
            .or_else(|| self.setting_str("api_key"))
    }

    /// `scheme://host[:port]`, without a trailing slash.
    #[must_use]
    pub fn base_url(&self) -> String {
        let scheme = if self.use_ssl { "https" } else { "http" };
        let host = self.host.as_deref().unwrap_or("localhost");
        match self.port {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        }
    }

    /// `connection_settings["base_url"]` when set, else a provider default.
    /// Used by debrid providers so tests can point them at a local fake
    /// server.
    #[must_use]
    pub fn provider_base_url(&self, default: &str) -> String {
        self.setting_str("base_url")
            .unwrap_or(default)
            .trim_end_matches('/')
            .to_owned()
    }
}

/// The download client adapter interface (`Mydia.Downloads.Client`).
#[async_trait]
pub trait DownloadClient: Send + Sync {
    fn supported_protocols(&self) -> &'static [Protocol];

    async fn test_connection(&self, config: &AdapterConfig) -> Result<ClientInfo, ClientError>;

    async fn add_torrent(
        &self,
        config: &AdapterConfig,
        input: TorrentInput,
        opts: &AddOptions,
    ) -> Result<String, ClientError>;

    async fn get_status(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<DownloadStatus, ClientError>;

    async fn list_torrents(
        &self,
        config: &AdapterConfig,
        opts: &ListOptions,
    ) -> Result<Vec<DownloadStatus>, ClientError>;

    async fn remove_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
        opts: RemoveOptions,
    ) -> Result<(), ClientError>;

    async fn pause_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError>;

    async fn resume_torrent(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<(), ClientError>;

    /// The absolute folder the client saves downloads in by default, as the
    /// client sees it; `None` when its API does not say.
    async fn default_save_path(
        &self,
        _config: &AdapterConfig,
    ) -> Result<Option<String>, ClientError> {
        Ok(None)
    }

    async fn list_files(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<Vec<String>, ClientError> {
        Err(ClientError::unsupported("listing files is not supported"))
    }

    /// [`Self::list_files`] without the files that are not downloaded, for the
    /// clients whose list has them.
    async fn selected_files(
        &self,
        config: &AdapterConfig,
        client_id: &str,
    ) -> Result<Vec<String>, ClientError> {
        self.list_files(config, client_id).await
    }

    /// Lists a torrent's files without adding it, so the caller can pick
    /// wanted files and then add with `only_files`/`initial_peers`
    /// (`Client.list_torrent_files/2`).
    async fn list_torrent_files(
        &self,
        _config: &AdapterConfig,
        _input: TorrentInput,
    ) -> Result<TorrentListing, ClientError> {
        Err(ClientError::unsupported(
            "listing torrent files before add is not supported",
        ))
    }

    async fn set_share_limits(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
        _ratio: Option<f64>,
        _seed_time: Option<i64>,
    ) -> Result<(), ClientError> {
        Err(ClientError::unsupported(
            "per-torrent share limits are not supported",
        ))
    }

    /// An added torrent's files with their selection and progress
    /// (`Client.torrent_files/2`); empty while a magnet has no metadata.
    async fn torrent_files(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
    ) -> Result<Vec<TorrentFile>, ClientError> {
        Err(ClientError::unsupported("file selection is not supported"))
    }

    async fn set_file_selection(
        &self,
        _config: &AdapterConfig,
        _client_id: &str,
        _indexes: &[u32],
    ) -> Result<(), ClientError> {
        Err(ClientError::unsupported("file selection is not supported"))
    }
}

static QBITTORRENT: qbittorrent::QBittorrent = qbittorrent::QBittorrent;
static TRANSMISSION: transmission::Transmission = transmission::Transmission;
static RQBIT: rqbit::Rqbit = rqbit::Rqbit;
static RTORRENT: rtorrent::Rtorrent = rtorrent::Rtorrent;
static BLACKHOLE: blackhole::Blackhole = blackhole::Blackhole;
static SABNZBD: sabnzbd::Sabnzbd = sabnzbd::Sabnzbd;
static NZBGET: nzbget::Nzbget = nzbget::Nzbget;
static DEBRID: debrid::Debrid = debrid::Debrid;

/// The adapter registered for `client_type`.
#[must_use]
pub fn adapter_for(client_type: ClientType) -> &'static dyn DownloadClient {
    match client_type {
        ClientType::Qbittorrent => &QBITTORRENT,
        ClientType::Transmission => &TRANSMISSION,
        ClientType::Rqbit => &RQBIT,
        ClientType::Rtorrent => &RTORRENT,
        ClientType::Blackhole => &BLACKHOLE,
        ClientType::Sabnzbd => &SABNZBD,
        ClientType::Nzbget => &NZBGET,
        ClientType::Debrid => &DEBRID,
    }
}

/// Whether the adapter can enumerate/select files (rqbit only for now).
#[must_use]
pub fn supports_file_selection(client_type: ClientType) -> bool {
    matches!(client_type, ClientType::Rqbit)
}
