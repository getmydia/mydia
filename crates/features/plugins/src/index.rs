//! Plugin index/source catalogs and package integrity
//! (`Mydia.Plugins.Index`, `Entry`, `BrowseResult`, `CatalogItem`,
//! `Source`, `SourcePreview`).

use std::time::Duration;

use mydia_config::Config;
use mydia_events::EventBus;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::configs::{self, ConfigRecord, InstallState, Origin};
use crate::error::{PluginError, PluginErrorType};
use crate::manifest::Manifest;
use crate::net_gate::{self, AuditMode, Endpoint, GateOptions};
use crate::runtime_config::PluginSettings;
use crate::signature::{self, PublicKey};

/// Package response cap (`@package_max_bytes`, 32 MiB).
const PACKAGE_MAX_BYTES: usize = 33_554_432;
const CATALOG_TIMEOUT_MS: u64 = 5_000;
const PACKAGE_TIMEOUT_MS: u64 = 30_000;

/// A catalog to fetch and the key it must be signed with. `id` is the
/// `plugin_sources` row id, or `None` for the official index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub id: Option<Uuid>,
    pub url: String,
    pub name: String,
    pub public_key: PublicKey,
    pub official: bool,
}

/// One plugin listing in a catalog.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub slug: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub author: Option<String>,
    pub package_url: String,
    pub integrity: String,
    pub manifest: Manifest,
    pub source_url: Option<String>,
    pub source_id: Option<Uuid>,
    pub source_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogOrigin {
    Official,
    Source(Uuid),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CatalogItem {
    pub entry: Entry,
    pub state: InstallState,
    pub installed_version: Option<String>,
    pub installed_from: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowseResult {
    pub catalog: Vec<CatalogItem>,
    pub status: &'static str,
    pub error: Option<String>,
    pub source_count: usize,
    pub failed_count: usize,
}

impl Default for BrowseResult {
    fn default() -> Self {
        Self {
            catalog: Vec::new(),
            status: "empty",
            error: None,
            source_count: 0,
            failed_count: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SourcePreview {
    pub url: String,
    pub name: String,
    pub public_key: String,
    pub fingerprint: String,
    pub plugin_count: usize,
}

/// Network options for catalog/package fetches. `allow_private` is a test
/// seam only (never reachable from a guest).
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub allow_private: bool,
    pub max_bytes: Option<usize>,
    pub timeout_ms: Option<u64>,
}

impl From<&PluginSettings> for NetworkDefaults {
    fn from(settings: &PluginSettings) -> Self {
        Self {
            allow_private: false,
            max_bytes: None,
            timeout_ms: Some(settings.page_http_timeout_ms.max(1) as u64),
        }
    }
}

/// Resolved network defaults from the runtime config.
#[derive(Debug, Clone, Default)]
pub struct NetworkDefaults {
    pub allow_private: bool,
    pub max_bytes: Option<usize>,
    pub timeout_ms: Option<u64>,
}

fn effective_opts(opts: &FetchOptions, defaults: Option<&NetworkDefaults>) -> FetchOptions {
    let mut out = opts.clone();
    if let Some(defaults) = defaults {
        out.allow_private |= defaults.allow_private;
        if out.max_bytes.is_none() {
            out.max_bytes = defaults.max_bytes;
        }
        if out.timeout_ms.is_none() {
            out.timeout_ms = defaults.timeout_ms;
        }
    }
    out
}

/// The official index as a source (`Index.official_source/0`). The key is
/// compiled in unless `index_public_key` overrides it.
pub fn official_source(settings: &PluginSettings) -> Option<Source> {
    let url = settings.index_url.trim();
    if url.is_empty() {
        return None;
    }
    let key_text = settings
        .index_public_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(signature::OFFICIAL_PUBLIC_KEY);
    let key = signature::parse_public_key(key_text).ok()?;
    Some(Source {
        id: None,
        url: url.to_owned(),
        name: "Mydia".to_owned(),
        public_key: key,
        official: true,
    })
}

/// The official index first, then enabled `plugin_sources` rows.
pub fn sources(settings: &PluginSettings, rows: &[crate::sources::SourceRecord]) -> Vec<Source> {
    let mut out: Vec<Source> = official_source(settings).into_iter().collect();
    for row in rows.iter().filter(|r| r.enabled) {
        if let Ok(key) = signature::parse_public_key(&row.public_key) {
            let name = row
                .name
                .clone()
                .filter(|n| !n.is_empty())
                .or_else(|| {
                    url::Url::parse(&row.url)
                        .ok()
                        .and_then(|u| u.host_str().map(str::to_owned))
                })
                .unwrap_or_else(|| row.url.clone());
            out.push(Source {
                id: Some(row.id),
                url: row.url.clone(),
                name,
                public_key: key,
                official: false,
            });
        }
    }
    out
}

/// Fetches a catalog, verifies its minisign signature against the source's
/// pinned key, and parses it into entries.
pub async fn fetch_catalog(
    source: &Source,
    opts: &FetchOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<Vec<Entry>, PluginError> {
    require_https(&source.url, opts.allow_private)?;
    let body = gate_get(&source.url, opts, events, config).await?;
    let json = decode_json(&body, "catalog")?;
    same_embedded_key(&json, &source.public_key)?;
    let minisig = gate_get(&format!("{}.minisig", source.url), opts, events, config).await?;
    let minisig = String::from_utf8(minisig).map_err(|_| {
        PluginError::new(
            PluginErrorType::InvalidConfig,
            "catalog signature is not UTF-8",
        )
    })?;
    signature::verify(&body, &minisig, &source.public_key)?;
    Ok(parse_entries(&json, source))
}

/// Fetches the catalog at `url` and verifies it against the key it embeds.
pub async fn preview_source(
    url: &str,
    opts: &FetchOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<SourcePreview, PluginError> {
    let url = url.trim();
    require_https(url, opts.allow_private)?;
    let body = gate_get(url, opts, events, config).await?;
    let json = decode_json(&body, "catalog")?;
    let key = embedded_key(&json)?;
    let minisig = gate_get(&format!("{url}.minisig"), opts, events, config).await?;
    let minisig = String::from_utf8(minisig).map_err(|_| {
        PluginError::new(
            PluginErrorType::InvalidConfig,
            "catalog signature is not UTF-8",
        )
    })?;
    signature::verify(&body, &minisig, &key)?;
    let name = json
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            url::Url::parse(url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
        })
        .unwrap_or_else(|| url.to_owned());
    let source = Source {
        id: None,
        url: url.to_owned(),
        name: name.clone(),
        public_key: key.clone(),
        official: false,
    };
    let entries = parse_entries(&json, &source);
    Ok(SourcePreview {
        url: url.to_owned(),
        name,
        public_key: key.encoded.clone(),
        fingerprint: signature::fingerprint(&key),
        plugin_count: entries.len(),
    })
}

/// Fetches `entry`'s package and verifies its SHA-256 integrity hash.
pub async fn fetch_package(
    entry: &Entry,
    opts: &FetchOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<(Vec<u8>, String), PluginError> {
    require_https(&entry.package_url, opts.allow_private)?;
    let mut package_opts = opts.clone();
    if package_opts.max_bytes.is_none() {
        package_opts.max_bytes = Some(PACKAGE_MAX_BYTES);
    }
    let wasm = gate_get(&entry.package_url, &package_opts, events, config).await?;
    verify_integrity(&wasm, &entry.integrity)
}

/// Verifies `bytes` against `declared` (bare hex or `sha256:...`).
pub fn verify_integrity(bytes: &[u8], declared: &str) -> Result<(Vec<u8>, String), PluginError> {
    let actual = sha256_hex(bytes);
    let expected = normalize_hash(declared);
    if actual == expected {
        Ok((bytes.to_vec(), actual))
    } else {
        Err(PluginError::new(
            PluginErrorType::IntegrityMismatch,
            format!("package hash {actual} does not match declared {expected}"),
        ))
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn normalize_hash(declared: &str) -> String {
    declared
        .trim()
        .strip_prefix("sha256:")
        .unwrap_or(declared.trim())
        .to_ascii_lowercase()
}

/// Which origin a catalog entry belongs to.
pub fn entry_origin(entry: &Entry) -> CatalogOrigin {
    match entry.source_id {
        None => CatalogOrigin::Official,
        Some(id) => CatalogOrigin::Source(id),
    }
}

/// `Index.browse/2` over already-fetched source results: classify each entry
/// against installed configs.
pub fn classify_catalog(
    entries: &[Entry],
    installed: &[ConfigRecord],
    settings: &PluginSettings,
    source_name: &dyn Fn(Uuid) -> Option<String>,
) -> Vec<CatalogItem> {
    let by_slug: std::collections::HashMap<&str, &ConfigRecord> =
        installed.iter().map(|c| (c.slug.as_str(), c)).collect();
    entries
        .iter()
        .map(|entry| {
            let installed = by_slug.get(entry.slug.as_str()).copied();
            let (state, installed_version, installed_from) = match installed {
                None => (InstallState::NotInstalled, None, None),
                Some(config) => {
                    let origin = Origin::of(config, &settings.index_url);
                    match origin {
                        Origin::Bundled => (InstallState::Bundled, config.version.clone(), None),
                        Origin::Sideloaded => (InstallState::Replace, config.version.clone(), None),
                        origin => {
                            let same_origin = match (&origin, entry_origin(entry)) {
                                (Origin::Official, CatalogOrigin::Official) => true,
                                (Origin::Source(a), CatalogOrigin::Source(b)) => *a == b,
                                _ => false,
                            };
                            if !same_origin {
                                let from = match &origin {
                                    Origin::Source(id) => source_name(*id),
                                    other => Some(origin_name(other).to_owned()),
                                };
                                (InstallState::OtherSource, config.version.clone(), from)
                            } else if entry.version == config.version.clone().unwrap_or_default() {
                                (InstallState::Installed, config.version.clone(), None)
                            } else if configs::version_newer(
                                &entry.version,
                                config.version.as_deref(),
                            ) {
                                (InstallState::Update, config.version.clone(), None)
                            } else {
                                (InstallState::Replace, config.version.clone(), None)
                            }
                        }
                    }
                }
            };
            CatalogItem {
                entry: entry.clone(),
                state,
                installed_version,
                installed_from,
            }
        })
        .collect()
}

pub fn origin_name(origin: &Origin) -> &'static str {
    match origin {
        Origin::Bundled => "Mydia (bundled)",
        Origin::Sideloaded => "a sideloaded file",
        Origin::Official => "the Mydia plugin index",
        Origin::Removed => "a removed source",
        Origin::Unknown => "an unknown source",
        Origin::Source(_) => "a plugin source",
    }
}

/// Converts a source's `plugin_sources` row into a [`Source`].
pub fn source_name_for(rows: &[crate::sources::SourceRecord], id: Uuid) -> Option<String> {
    rows.iter()
        .find(|r| r.id == id)
        .map(|r| r.name.clone().unwrap_or_else(|| r.url.clone()))
}

fn decode_json(body: &[u8], what: &str) -> Result<Value, PluginError> {
    let value: Value = serde_json::from_slice(body).map_err(|_| {
        PluginError::new(
            PluginErrorType::InvalidConfig,
            format!("{what} is not valid JSON"),
        )
    })?;
    if !value.is_object() {
        return Err(PluginError::new(
            PluginErrorType::InvalidConfig,
            format!("{what} is not a JSON object"),
        ));
    }
    Ok(value)
}

fn embedded_key(json: &Value) -> Result<PublicKey, PluginError> {
    let text = json
        .get("public_key")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            PluginError::new(
                PluginErrorType::SignatureInvalid,
                "catalog does not publish a signing key",
            )
        })?;
    signature::parse_public_key(text).map_err(|_| {
        PluginError::new(
            PluginErrorType::SignatureInvalid,
            "catalog public_key is not a minisign key",
        )
    })
}

fn same_embedded_key(json: &Value, pinned: &PublicKey) -> Result<(), PluginError> {
    if let Ok(embedded) = embedded_key(json)
        && (embedded.key_id != pinned.key_id || embedded.key != pinned.key)
    {
        return Err(PluginError::new(
            PluginErrorType::KeyChanged,
            format!(
                "signing key changed (catalog now names key {})",
                signature::fingerprint(&embedded)
            ),
        ));
    }
    Ok(())
}

/// Parses catalog entries, dropping ones with an invalid embedded manifest.
pub fn parse_entries(json: &Value, source: &Source) -> Vec<Entry> {
    let Some(plugins) = json.get("plugins").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for raw in plugins {
        match parse_entry(raw, source) {
            Ok(entry) => out.push(entry),
            Err(error) => {
                tracing::warn!(
                    url = %source.url,
                    error = %error,
                    "dropping invalid catalog entry"
                );
            }
        }
    }
    out
}

fn parse_entry(raw: &Value, source: &Source) -> Result<Entry, PluginError> {
    let map = raw.as_object().ok_or_else(|| {
        PluginError::new(
            PluginErrorType::InvalidConfig,
            "catalog entry must be an object",
        )
    })?;
    let package_url = required_string(map.get("package_url"), "package_url")?;
    let integrity = required_string(map.get("integrity"), "integrity")?;
    let manifest_value = map
        .get("manifest")
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    let manifest = Manifest::parse(&manifest_value)?;
    Ok(Entry {
        slug: manifest.slug.clone(),
        name: manifest.name.clone(),
        version: manifest.version.clone(),
        description: manifest.description.clone(),
        author: manifest.author.clone(),
        package_url,
        integrity,
        manifest,
        source_url: Some(source.url.clone()),
        source_id: source.id,
        source_name: Some(source.name.clone()),
    })
}

fn required_string(value: Option<&Value>, key: &str) -> Result<String, PluginError> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            PluginError::new(
                PluginErrorType::InvalidConfig,
                format!("catalog entry missing {key}"),
            )
        })
}

fn require_https(url: &str, allow_private: bool) -> Result<(), PluginError> {
    if allow_private {
        return Ok(());
    }
    match url::Url::parse(url.trim()) {
        Ok(parsed) if parsed.scheme() == "https" => Ok(()),
        _ => Err(PluginError::new(
            PluginErrorType::InvalidConfig,
            format!("source URL must be https: {url}"),
        )),
    }
}

async fn gate_get(
    url: &str,
    opts: &FetchOptions,
    events: Option<&EventBus>,
    config: &Config,
) -> Result<Vec<u8>, PluginError> {
    let host = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .unwrap_or_default();
    let gate_opts = GateOptions {
        allowed_hosts: vec![host],
        approved_endpoints: Vec::<Endpoint>::new(),
        slug: Some("plugin-index".to_owned()),
        method: "GET".to_owned(),
        headers: vec![("accept".to_owned(), "application/json".to_owned())],
        body: None,
        max_bytes: opts.max_bytes.unwrap_or(1_048_576),
        timeout_ms: opts.timeout_ms.unwrap_or(CATALOG_TIMEOUT_MS),
        allow_private: opts.allow_private,
        audit: AuditMode::Full,
    };
    let response = net_gate::request(url, &gate_opts, events, config).await?;
    if (200..300).contains(&response.status) {
        Ok(response.body)
    } else {
        Err(PluginError::new(
            PluginErrorType::NetworkError,
            format!("source returned HTTP {}", response.status),
        ))
    }
}

/// Keep `Duration` import for future timeout tuning.
pub fn package_timeout() -> Duration {
    Duration::from_millis(PACKAGE_TIMEOUT_MS)
}

/// Applies network defaults to fetch options (re-exported for tests).
pub fn effective(opts: &FetchOptions, defaults: Option<&NetworkDefaults>) -> FetchOptions {
    effective_opts(opts, defaults)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use serde_json::json;

    #[test]
    fn integrity_verification_matches_prefixed_and_bare_hashes() {
        let bytes = b"package-bytes";
        let hash = sha256_hex(bytes);
        assert_eq!(verify_integrity(bytes, &hash).unwrap().1, hash);
        assert_eq!(
            verify_integrity(bytes, &format!("sha256:{hash}"))
                .unwrap()
                .1,
            hash
        );
        let err = verify_integrity(bytes, "deadbeef").unwrap_err();
        assert_eq!(err.kind, PluginErrorType::IntegrityMismatch);
    }

    #[test]
    fn parse_entries_drops_invalid_manifest_and_keeps_valid() {
        let source = Source {
            id: None,
            url: "https://index.test/index.json".into(),
            name: "Test".into(),
            public_key: signature::parse_public_key(signature::OFFICIAL_PUBLIC_KEY).unwrap(),
            official: true,
        };
        let json = json!({
            "plugins": [
                {
                    "package_url": "https://index.test/a.wasm",
                    "integrity": "sha256:abc",
                    "manifest": {
                        "slug": "a", "name": "A", "version": "1.0.0",
                        "capabilities": {"events:subscribe": ["media_item.added"]}
                    }
                },
                {
                    "package_url": "https://index.test/b.wasm",
                    "integrity": "sha256:def",
                    "manifest": {"slug": "b"}
                }
            ]
        });
        let entries = parse_entries(&json, &source);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].slug, "a");
        assert_eq!(entries[0].source_id, None);
    }

    #[test]
    fn official_source_uses_compiled_key_and_override() {
        let settings = PluginSettings::default();
        let official = official_source(&settings).unwrap();
        assert_eq!(official.name, "Mydia");
        assert_eq!(official.public_key.encoded, signature::OFFICIAL_PUBLIC_KEY);
        assert!(
            official_source(&PluginSettings {
                index_url: String::new(),
                ..settings.clone()
            })
            .is_none()
        );
        let override_settings = PluginSettings {
            index_public_key: Some(signature::OFFICIAL_PUBLIC_KEY.to_owned()),
            ..settings
        };
        assert!(official_source(&override_settings).is_some());
    }

    #[test]
    fn classify_installed_update_and_other_source() {
        let settings = PluginSettings::default();
        let source_id = Uuid::new_v4();
        let entry = Entry {
            slug: "p".into(),
            name: "P".into(),
            version: "2.0.0".into(),
            description: None,
            author: None,
            package_url: "https://x.test/p.wasm".into(),
            integrity: "sha256:a".into(),
            manifest: Manifest::parse(&json!({
                "slug": "p", "name": "P", "version": "2.0.0",
                "capabilities": {"events:subscribe": ["media_item.added"]}
            }))
            .unwrap(),
            source_url: Some("https://src.test/index.json".into()),
            source_id: Some(source_id),
            source_name: Some("Src".into()),
        };
        let config = ConfigRecord {
            id: Uuid::new_v4(),
            slug: "p".into(),
            name: "P".into(),
            version: Some("1.0.0".into()),
            enabled: true,
            priority: 1,
            settings: Default::default(),
            granted_capabilities: Default::default(),
            role_ceilings: Default::default(),
            source_url: Some("https://src.test/index.json".into()),
            plugin_source_id: Some(source_id),
            integrity_hash: None,
            manifest: None,
            wasm_module: None,
            last_scheduled_at: None,
            consecutive_schedule_failures: 0,
            updated_by_id: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let items = classify_catalog(std::slice::from_ref(&entry), &[config], &settings, &|_| {
            Some("Src".into())
        });
        assert_eq!(items[0].state, InstallState::Update);
        assert_eq!(items[0].installed_version.as_deref(), Some("1.0.0"));

        let other = ConfigRecord {
            source_url: Some("file:///tmp/p.wasm".into()),
            plugin_source_id: None,
            ..items_config(&items)
        };
        let items = classify_catalog(&[entry], &[other], &settings, &|_| None);
        assert_eq!(items[0].state, InstallState::Replace);
    }

    fn items_config(_items: &[CatalogItem]) -> ConfigRecord {
        ConfigRecord {
            id: Uuid::new_v4(),
            slug: "p".into(),
            name: "P".into(),
            version: Some("1.0.0".into()),
            enabled: true,
            priority: 1,
            settings: Default::default(),
            granted_capabilities: Default::default(),
            role_ceilings: Default::default(),
            source_url: Some("file:///tmp/p.wasm".into()),
            plugin_source_id: None,
            integrity_hash: None,
            manifest: None,
            wasm_module: None,
            last_scheduled_at: None,
            consecutive_schedule_failures: 0,
            updated_by_id: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }
}
