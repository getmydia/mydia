//! Which iroh relays this install uses (`Mydia.P2p.RelayList`).
//!
//! First match wins:
//!
//! 1. `remote_access.relay_urls` (`IROH_RELAY_URL`, YAML or the admin UI),
//!    used alone; the fetch is skipped.
//! 2. `p2p.relays` from `GET <metadata relay>/client-config` (3 s).
//! 3. The last successful fetch, cached as `relays.json` next to the keypair.
//! 4. [`DEFAULT_RELAY_URL`].
//!
//! iroh's own public relays sit underneath whatever this returns
//! (`mydia_p2p_core`'s relay map), so losing a mydia relay degrades rather
//! than breaks.

use std::path::Path;
use std::time::Duration;

use mydia_config::Config;
use mydia_net::Client;
use serde_json::Value;

use crate::settings::{relay_url_ok, relay_urls};

/// The relay compiled into this build, used when nothing else is available.
pub const DEFAULT_RELAY_URL: &str = "https://cae1-1.relay.mydia.dev";
/// The metadata relay when neither `METADATA_RELAY_URL` nor `RELAY_URL` is set.
pub const DEFAULT_METADATA_RELAY_URL: &str = "https://relay.mydia.dev";
/// The cache file's name, in the keypair's directory.
pub const CACHE_FILE: &str = "relays.json";

const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
const PATH: &str = "/client-config";

/// Which precedence level produced a relay list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelaySource {
    Override,
    Fetched,
    Cached,
    Default,
}

impl RelaySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Fetched => "fetched",
            Self::Cached => "cached",
            Self::Default => "default",
        }
    }
}

/// The metadata relay's base URL: `METADATA_RELAY_URL`, then `RELAY_URL`,
/// then [`DEFAULT_METADATA_RELAY_URL`], without a trailing slash.
pub fn metadata_relay_url(config: &Config) -> String {
    ["METADATA_RELAY_URL", "RELAY_URL"]
        .iter()
        .find_map(|name| {
            config
                .env_with_prefix(name)
                .get(*name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_METADATA_RELAY_URL.to_owned())
        .trim_end_matches('/')
        .to_owned()
}

/// The relay list. `cache_dir` holds `relays.json` (the keypair's
/// directory). `net` should be the direct client: Elixir never proxies this
/// fetch.
pub async fn resolve(config: &Config, net: &Client, cache_dir: &Path) -> Vec<String> {
    resolve_with_source(config, net, cache_dir).await.0
}

/// [`resolve`], plus which level answered, for the boot log.
pub async fn resolve_with_source(
    config: &Config,
    net: &Client,
    cache_dir: &Path,
) -> (Vec<String>, RelaySource) {
    let configured: Vec<String> = relay_urls(config)
        .unwrap_or_default()
        .into_iter()
        .filter(|u| relay_url_ok(u))
        .collect();
    if !configured.is_empty() {
        return (configured, RelaySource::Override);
    }
    let cache = cache_dir.join(CACHE_FILE);
    let fetched = fetch(net, &metadata_relay_url(config)).await;
    if !fetched.is_empty() {
        write_cache(&cache, &fetched).await;
        return (fetched, RelaySource::Fetched);
    }
    let cached = read_cache(&cache).await;
    if !cached.is_empty() {
        return (cached, RelaySource::Cached);
    }
    (vec![DEFAULT_RELAY_URL.to_owned()], RelaySource::Default)
}

async fn fetch(net: &Client, base_url: &str) -> Vec<String> {
    match net
        .get_json(&format!("{base_url}{PATH}"), FETCH_TIMEOUT)
        .await
    {
        Ok(body) => valid_urls(body.pointer("/p2p/relays")),
        Err(error) => {
            tracing::warn!("Relay list fetch failed: {error}, falling back");
            Vec::new()
        }
    }
}

/// The `https` URLs of a JSON list; anything else is dropped.
fn valid_urls(list: Option<&Value>) -> Vec<String> {
    list.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|u| relay_url_ok(u))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

async fn read_cache(path: &Path) -> Vec<String> {
    let Ok(contents) = tokio::fs::read(path).await else {
        return Vec::new();
    };
    valid_urls(serde_json::from_slice::<Value>(&contents).ok().as_ref())
}

/// A cache that cannot be written costs the next offline boot, nothing more.
async fn write_cache(path: &Path, urls: &[String]) {
    let written = async {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        tokio::fs::write(path, serde_json::to_vec(urls)?).await
    };
    if let Err(error) = written.await {
        tracing::warn!(
            "Could not cache the relay list at {}: {error}",
            path.display()
        );
    }
}
