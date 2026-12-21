//! Subtitle provider adapters (`Mydia.Subtitles.Provider` and its
//! implementations), the built-in registry (`ProviderRegistry`) and the
//! shared vocabulary: search parameters, results and errors.
//!
//! Every adapter talks through `mydia-net`; base URLs come from
//! [`Endpoints`] so tests can point them at local servers.

pub mod archive;
pub mod gestdown;
pub mod opensubtitles;
pub mod relay;
mod retry;
pub mod subdl;

use std::fmt;
use std::sync::Arc;

use mydia_config::Config;
use mydia_net::{Client, NetError};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;

use crate::provider_configs::ProviderConfig;

/// A provider type (`SubtitleProviderConfig.@provider_types`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = SubtitleProviderType)]
pub enum ProviderType {
    Relay,
    Opensubtitles,
    Gestdown,
    Subdl,
}

impl ProviderType {
    pub const ALL: [ProviderType; 4] = [
        ProviderType::Relay,
        ProviderType::Opensubtitles,
        ProviderType::Gestdown,
        ProviderType::Subdl,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProviderType::Relay => "relay",
            ProviderType::Opensubtitles => "opensubtitles",
            ProviderType::Gestdown => "gestdown",
            ProviderType::Subdl => "subdl",
        }
    }

    pub fn parse(text: &str) -> Option<ProviderType> {
        Self::ALL.into_iter().find(|t| t.as_str() == text)
    }

    /// The built-in declaration (`ProviderRegistry.builtin/1`).
    pub fn builtin(self) -> &'static Builtin {
        match self {
            ProviderType::Relay => &BUILTINS[0],
            ProviderType::Opensubtitles => &BUILTINS[1],
            ProviderType::Gestdown => &BUILTINS[2],
            ProviderType::Subdl => &BUILTINS[3],
        }
    }

    /// `capabilities/0` of the type's adapter.
    pub fn capabilities(self) -> Capabilities {
        use MediaKind::{Episode, Movie};
        use SearchKey::{FileHash, ImdbId, Query, TmdbId, TvdbId};
        match self {
            ProviderType::Relay | ProviderType::Subdl => Capabilities {
                media_types: &[Movie, Episode],
                search_keys: &[ImdbId, TmdbId, Query],
            },
            ProviderType::Opensubtitles => Capabilities {
                media_types: &[Movie, Episode],
                search_keys: &[FileHash, ImdbId, TmdbId, Query],
            },
            ProviderType::Gestdown => Capabilities {
                media_types: &[Episode],
                search_keys: &[TvdbId],
            },
        }
    }
}

impl fmt::Display for ProviderType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One entry of `ProviderRegistry.@builtins`.
#[derive(Debug)]
pub struct Builtin {
    pub kind: ProviderType,
    pub name: &'static str,
    pub default_enabled: bool,
    pub default_priority: i32,
    pub requires_credentials: bool,
}

/// `ProviderRegistry.@builtins`, in Elixir's order.
pub static BUILTINS: [Builtin; 4] = [
    Builtin {
        kind: ProviderType::Relay,
        name: "Mydia Relay",
        default_enabled: true,
        default_priority: 30,
        requires_credentials: false,
    },
    Builtin {
        kind: ProviderType::Opensubtitles,
        name: "OpenSubtitles",
        default_enabled: false,
        default_priority: 10,
        requires_credentials: true,
    },
    Builtin {
        kind: ProviderType::Gestdown,
        name: "Gestdown",
        default_enabled: true,
        default_priority: 20,
        requires_credentials: false,
    },
    Builtin {
        kind: ProviderType::Subdl,
        name: "SubDL",
        default_enabled: false,
        default_priority: 10,
        requires_credentials: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Movie,
    Episode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchKey {
    FileHash,
    ImdbId,
    TmdbId,
    TvdbId,
    Query,
}

/// What an adapter can answer (`capabilities/0`).
#[derive(Debug, Clone, Copy)]
pub struct Capabilities {
    pub media_types: &'static [MediaKind],
    pub search_keys: &'static [SearchKey],
}

/// Search criteria (`Provider.search_params`). Serialized as the relay's
/// search body: only the keys that are set.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SearchParams {
    /// Comma-separated ISO 639-1 codes.
    pub languages: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_hash: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imdb_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmdb_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tvdb_id: Option<i64>,
    /// `movie` or `episode`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub episode_number: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

impl SearchParams {
    /// The search keys this search carries (`present_search_keys/1`).
    pub fn present_keys(&self) -> Vec<SearchKey> {
        let set = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
        let mut keys = Vec::new();
        if set(&self.file_hash) {
            keys.push(SearchKey::FileHash);
        }
        if set(&self.imdb_id) {
            keys.push(SearchKey::ImdbId);
        }
        if self.tmdb_id.is_some() {
            keys.push(SearchKey::TmdbId);
        }
        if self.tvdb_id.is_some() {
            keys.push(SearchKey::TvdbId);
        }
        if set(&self.query) {
            keys.push(SearchKey::Query);
        }
        keys
    }

    /// `ProviderChain.eligible?/2`.
    pub fn eligible(&self, caps: Capabilities) -> bool {
        let media_ok = match self.media_type.as_deref() {
            Some("movie") => caps.media_types.contains(&MediaKind::Movie),
            Some("episode") => caps.media_types.contains(&MediaKind::Episode),
            _ => true,
        };
        let keys = self.present_keys();
        let keys_ok = keys.is_empty() || caps.search_keys.iter().any(|k| keys.contains(k));
        media_ok && keys_ok
    }
}

/// A provider's file id: an integer or a string, as the wire had it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FileId {
    Int(i64),
    Text(String),
}

impl FileId {
    /// From a JSON value; `None` for anything but a number or a string.
    pub fn from_json(value: Option<&serde_json::Value>) -> Option<FileId> {
        match value? {
            serde_json::Value::Number(n) => n.as_i64().map(FileId::Int),
            serde_json::Value::String(s) => Some(FileId::Text(s.clone())),
            _ => None,
        }
    }
}

impl fmt::Display for FileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileId::Int(n) => write!(f, "{n}"),
            FileId::Text(s) => f.write_str(s),
        }
    }
}

/// One subtitle a provider offers (`Provider.SearchResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchResult {
    pub file_id: FileId,
    pub language: String,
    pub format: Option<String>,
    pub subtitle_hash: String,
    pub file_name: Option<String>,
    pub rating: Option<f64>,
    pub download_count: Option<i64>,
    pub hearing_impaired: bool,
    pub moviehash_match: bool,
    /// The upstream a proxying provider reached; blank is `None`.
    pub origin: Option<String>,
}

/// `SearchResult.blank_to_nil/1`.
pub(crate) fn blank_to_none(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// `synthesize_subtitle_hash/2`: sha256 of `"<file_id>-<language>"`, hex.
pub(crate) fn synthesize_hash(file_id: &FileId, language: &str) -> String {
    let digest = Sha256::digest(format!("{file_id}-{language}").as_bytes());
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Why a provider call failed: Elixir's shared error vocabulary.
#[derive(Debug, Clone, PartialEq)]
pub enum ProviderError {
    QuotaExceeded,
    RateLimited,
    InvalidCredentials,
    AuthenticationFailed,
    Timeout,
    /// The provider panicked or its task died.
    Crashed,
    /// The VPN egress refused to carry the request.
    VpnUnavailable,
    Transport(String),
    MetadataRelayNotConfigured,
    ServiceUnavailable,
    NotFound,
    InsufficientSearchCriteria,
    Http(u16),
    /// Any other failure, `inspect`-style text.
    Other(String),
}

impl ProviderError {
    /// A transport failure from `mydia-net`.
    pub(crate) fn transport(err: NetError) -> ProviderError {
        match err {
            NetError::ProxyUnavailable => ProviderError::VpnUnavailable,
            other => ProviderError::Transport(other.to_string()),
        }
    }

    /// `ProviderChain.describe/1`: what the status list shows.
    pub fn describe(&self) -> String {
        match self {
            Self::QuotaExceeded => "Daily quota exhausted".into(),
            Self::RateLimited => "Rate limited, try again shortly".into(),
            Self::InvalidCredentials => "Credentials rejected".into(),
            Self::Timeout => "The provider did not respond in time".into(),
            Self::Crashed => "The provider failed unexpectedly".into(),
            Self::VpnUnavailable => VPN_UNAVAILABLE.into(),
            Self::Transport(_) => "Could not reach the provider".into(),
            Self::MetadataRelayNotConfigured => {
                "Subtitle search is not configured. Set a metadata relay URL or add a provider."
                    .into()
            }
            Self::ServiceUnavailable => "The subtitle provider is unavailable. A self-hosted relay needs OpenSubtitles credentials.".into(),
            other => format!("Search failed: {}", other.inspect()),
        }
    }

    /// Elixir's `inspect/1` of the reason, for `Search failed: ...`.
    pub fn inspect(&self) -> String {
        match self {
            Self::AuthenticationFailed => ":authentication_failed".into(),
            Self::NotFound => ":not_found".into(),
            Self::InsufficientSearchCriteria => ":insufficient_search_criteria".into(),
            Self::Http(status) => format!("{{:http_error, {status}}}"),
            Self::Other(text) => text.clone(),
            Self::QuotaExceeded => ":quota_exceeded".into(),
            Self::RateLimited => ":rate_limited".into(),
            Self::InvalidCredentials => ":invalid_credentials".into(),
            Self::Timeout => ":timeout".into(),
            Self::Crashed => "{:crashed, _}".into(),
            Self::VpnUnavailable => "{:transport, :vpn_unavailable}".into(),
            Self::Transport(t) => format!("{{:transport, {t:?}}}"),
            Self::MetadataRelayNotConfigured => ":metadata_relay_not_configured".into(),
            Self::ServiceUnavailable => ":service_unavailable".into(),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.inspect())
    }
}

/// `Mydia.Net.Proxy.VpnUnavailableError`'s message.
/// (`mydia-net` refuses only for the VPN target without a VPN).
pub const VPN_UNAVAILABLE: &str = "Proxy target is the built-in VPN but the VPN is not configured";

/// Base URLs of the upstreams. Tests register their own in `Services`.
#[derive(Debug, Clone)]
pub struct Endpoints {
    pub opensubtitles: String,
    pub gestdown: String,
    pub subdl: String,
    pub subdl_download: String,
    /// The metadata relay; `None` resolves it from the configuration.
    pub relay: Option<String>,
    /// Seconds slept before a provider retry are multiplied by this (1.0 in
    /// production; tests set 0).
    pub backoff_scale: f64,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            opensubtitles: "https://api.opensubtitles.com".into(),
            gestdown: "https://api.gestdown.info".into(),
            subdl: "https://api.subdl.com".into(),
            subdl_download: "https://dl.subdl.com".into(),
            relay: None,
            backoff_scale: 1.0,
        }
    }
}

/// What an adapter call gets: the HTTP client, base URLs and configuration.
#[derive(Clone)]
pub struct ProviderCtx {
    pub client: Client,
    pub endpoints: Arc<Endpoints>,
    pub config: Arc<Config>,
}

impl ProviderCtx {
    /// The metadata relay base URL (`MetadataRelay.base_url/0`):
    /// `METADATA_RELAY_URL`, then `SUBTITLE_RELAY_URL`, then the shared
    /// default; an endpoint override wins.
    pub fn relay_url(&self) -> String {
        if let Some(url) = &self.endpoints.relay {
            return url.trim_end_matches('/').to_owned();
        }
        ["METADATA_RELAY_URL", "SUBTITLE_RELAY_URL"]
            .iter()
            .find_map(|name| {
                self.config
                    .env_with_prefix(name)
                    .get(*name)
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
            })
            .unwrap_or_else(|| "https://relay.mydia.dev".to_owned())
            .trim_end_matches('/')
            .to_owned()
    }
}

/// `adapter.search/2` for the config's type.
pub async fn search(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    params: &SearchParams,
) -> Result<Vec<SearchResult>, ProviderError> {
    match config.kind {
        ProviderType::Relay => relay::search(ctx, params).await,
        ProviderType::Opensubtitles => opensubtitles::search(ctx, config, params).await,
        ProviderType::Gestdown => gestdown::search(ctx, params).await,
        ProviderType::Subdl => subdl::search(ctx, config, params).await,
    }
}

/// `adapter.download/2` for the config's type: the subtitle's bytes.
pub async fn download(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    file_id: &FileId,
) -> Result<Vec<u8>, ProviderError> {
    match config.kind {
        ProviderType::Relay => relay::download(ctx, file_id).await,
        ProviderType::Opensubtitles => opensubtitles::download(ctx, config, file_id).await,
        ProviderType::Gestdown => gestdown::download(ctx, file_id).await,
        ProviderType::Subdl => subdl::download(ctx, file_id).await,
    }
}

/// `adapter.validate_config/1`: local checks only, no request.
pub fn validate_config(config: &ProviderConfig) -> Result<(), String> {
    let present = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.is_empty());
    match config.kind {
        ProviderType::Opensubtitles
            if !(present(&config.api_key)
                && present(&config.username)
                && present(&config.password)) =>
        {
            Err("OpenSubtitles requires an API key, a username and a password".into())
        }
        ProviderType::Subdl if !present(&config.api_key) => Err("SubDL requires an API key".into()),
        _ => Ok(()),
    }
}
