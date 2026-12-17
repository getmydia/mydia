//! Indexer adapter abstraction and dispatch
//! (`Mydia.Indexers.Adapter`, `Registry`).

pub mod cardigann;
pub mod jackett;
pub mod newznab;
pub mod prowlarr;
mod xml;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::configs::IndexerConfigRecord;
use crate::error::IndexerError;
use crate::model::{PausedIndexer, ProwlarrIndexer, SearchResult};

/// Resolved connection details shared by the HTTP adapters
/// (`Indexers.indexer_config_to_adapter_config/1`).
#[derive(Debug, Clone)]
pub struct AdapterConfig {
    pub kind: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub use_ssl: bool,
    pub api_key: Option<String>,
    pub base_path: String,
    pub api_path: String,
    pub indexer_ids: Vec<String>,
    pub categories: Vec<i32>,
    pub timeout_ms: u64,
}

/// The HTTP receive timeout a search uses when none is configured
/// (`Indexers.default_search_timeout_ms/0`).
pub const DEFAULT_SEARCH_TIMEOUT_MS: u64 = 100_000;
const CONNECT_TIMEOUT_MS: u64 = 10_000;

impl AdapterConfig {
    /// Builds adapter config from a stored indexer configuration.
    pub fn from_record(record: &IndexerConfigRecord) -> Result<Self, IndexerError> {
        let resolved = record.resolved();
        let base_url = resolved
            .base_url
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .ok_or_else(|| IndexerError::InvalidConfig("Missing base_url".to_owned()))?;
        let normalized = crate::configs::normalize_url(base_url);
        let parsed = url::Url::parse(&normalized)
            .map_err(|_| IndexerError::InvalidConfig("Invalid base_url".to_owned()))?;
        let host = parsed
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| IndexerError::InvalidConfig("Invalid base_url".to_owned()))?
            .to_owned();
        let use_ssl = parsed.scheme() == "https";
        let port = parsed
            .port_or_known_default()
            .unwrap_or(if use_ssl { 443 } else { 80 });
        let base_path = parsed.path().trim_end_matches('/').to_owned();
        let categories = resolved
            .categories
            .iter()
            .filter_map(|c| c.trim().parse::<i32>().ok())
            .collect();
        Ok(Self {
            kind: resolved.kind.clone(),
            name: resolved.name.clone(),
            host,
            port,
            use_ssl,
            api_key: resolved.api_key.clone(),
            base_path,
            api_path: resolved.api_path(),
            indexer_ids: resolved.indexer_ids.clone(),
            categories,
            timeout_ms: resolved
                .timeout_ms
                .and_then(|v| u64::try_from(v).ok())
                .unwrap_or(DEFAULT_SEARCH_TIMEOUT_MS),
        })
    }

    pub fn scheme(&self) -> &'static str {
        if self.use_ssl { "https" } else { "http" }
    }

    pub fn base_url(&self) -> String {
        format!("{}://{}:{}", self.scheme(), self.host, self.port)
    }

    pub fn url(&self, path: &str) -> String {
        format!(
            "{}{}{}",
            self.base_url(),
            self.base_path.trim_end_matches('/'),
            path
        )
    }

    pub fn search_timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }

    pub fn connect_timeout(&self) -> Duration {
        Duration::from_millis(CONNECT_TIMEOUT_MS)
    }
}

/// Search options passed to an adapter (`Adapter.search/3` opts).
#[derive(Debug, Clone, Default)]
pub struct SearchOptions {
    pub categories: Vec<i32>,
    pub limit: Option<i64>,
    pub min_seeders: Option<i64>,
    pub min_size: Option<i64>,
    pub max_size: Option<i64>,
    pub season: Option<i32>,
    pub episode: Option<i32>,
    pub imdb_id: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    /// A user's manual search; Cardigann keeps releases Prowlarr's validity
    /// rule would drop (see `AdapterSupport.drop_invalid_releases/3`).
    pub interactive: bool,
}

/// Capability map (`Adapter.get_capabilities/2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerCapabilities)]
pub struct Capabilities {
    pub searching: SearchCapabilities,
    pub categories: Vec<CapabilitiesCategory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchCapabilities)]
pub struct SearchCapabilities {
    pub search: SearchMode,
    pub tv_search: SearchMode,
    pub movie_search: SearchMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchMode)]
pub struct SearchMode {
    pub available: bool,
    pub supported_params: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerCapabilitiesCategory)]
pub struct CapabilitiesCategory {
    pub id: i32,
    pub name: String,
}

/// Connection test result (`Adapter.test_connection/1` info map).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerConnectionInfo)]
pub struct ConnectionInfo {
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub r#type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indexer_id: Option<String>,
}

impl ConnectionInfo {
    pub fn simple(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
            app_name: None,
            r#type: None,
            language: None,
            indexer_id: None,
        }
    }
}

/// Run a connection test for a stored config.
pub async fn test_connection(
    net: &mydia_net::Client,
    config: &AdapterConfig,
) -> Result<ConnectionInfo, IndexerError> {
    match config.kind.as_str() {
        "prowlarr" => prowlarr::test_connection(net, config).await,
        "jackett" => jackett::test_connection(net, config).await,
        "newznab" => newznab::test_connection(net, config).await,
        "public" => newznab::test_connection(net, config).await,
        other => Err(IndexerError::InvalidConfig(format!(
            "Unknown indexer type: {other}"
        ))),
    }
}

/// Capabilities for a stored config.
pub async fn get_capabilities(
    net: &mydia_net::Client,
    config: &AdapterConfig,
) -> Result<Capabilities, IndexerError> {
    match config.kind.as_str() {
        "prowlarr" => prowlarr::get_capabilities(net, config),
        "jackett" => jackett::get_capabilities(net, config).await,
        "newznab" => newznab::get_capabilities(net, config).await,
        "public" => newznab::get_capabilities(net, config).await,
        other => Err(IndexerError::InvalidConfig(format!(
            "Unknown indexer type: {other}"
        ))),
    }
}

/// Search one indexer.
pub async fn search(
    net: &mydia_net::Client,
    config: &AdapterConfig,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchResult>, IndexerError> {
    match config.kind.as_str() {
        "prowlarr" => prowlarr::search(net, config, query, opts).await,
        "jackett" => jackett::search(net, config, query, opts).await,
        "newznab" => newznab::search(net, config, query, opts).await,
        "public" => newznab::search(net, config, query, opts).await,
        other => Err(IndexerError::InvalidConfig(format!(
            "Unknown indexer type: {other}"
        ))),
    }
}

/// List Prowlarr's indexers.
pub async fn list_prowlarr_indexers(
    net: &mydia_net::Client,
    config: &AdapterConfig,
) -> Result<Vec<ProwlarrIndexer>, IndexerError> {
    prowlarr::list_indexers(net, config).await
}

/// List Prowlarr's paused indexers in scope.
pub async fn list_paused_indexers(
    net: &mydia_net::Client,
    config: &AdapterConfig,
) -> Result<Vec<PausedIndexer>, IndexerError> {
    prowlarr::list_paused_indexers(net, config).await
}

/// Ask Prowlarr to test one of its indexers (`Adapter.Prowlarr.retest_indexer/2`).
pub async fn retest_prowlarr_indexer(
    net: &mydia_net::Client,
    config: &AdapterConfig,
    prowlarr_id: i64,
) -> Result<(), IndexerError> {
    prowlarr::retest_indexer(net, config, prowlarr_id).await
}
