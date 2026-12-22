//! External import list providers (`TMDB` and `CustomURL`).

pub mod custom_url;
pub mod tmdb;

use mydia_config::Config;
use mydia_net::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

/// One media item returned by an import list provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProviderItem {
    pub tmdb_id: i32,
    pub title: String,
    pub year: Option<i32>,
    pub poster_path: Option<String>,
    pub media_type: String,
}

/// Fetches items from the provider matching `list_type`.
pub async fn fetch_items(
    net: &Client,
    config: &Config,
    list_type: &str,
    media_type: &str,
    list_config: Option<&Value>,
) -> Result<Vec<ProviderItem>, String> {
    if tmdb::supports(list_type) {
        tmdb::fetch_items(net, config, list_type, media_type, list_config).await
    } else if custom_url::supports(list_type) {
        custom_url::fetch_items(net, config, media_type, list_config).await
    } else {
        Err(format!("Unsupported import list type: {list_type}"))
    }
}
