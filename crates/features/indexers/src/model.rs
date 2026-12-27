//! Normalized search result and tracker term types
//! (`Mydia.Indexers.SearchResult`, `Mydia.Indexers.Structs.TrackerTerms`).

use std::collections::HashMap;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use mydia_quality::ParsedQuality;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use utoipa::ToSchema;
use uuid::Uuid;

/// One tracker's terms for a release.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct TrackerTerms {
    pub private: Option<bool>,
    pub minimum_ratio: Option<f64>,
    pub minimum_seed_time: Option<i64>,
    pub download_volume_factor: Option<f64>,
    pub upload_volume_factor: Option<f64>,
}

impl TrackerTerms {
    /// `TrackerTerms.from_torznab/1`.
    pub fn from_torznab(attrs: &HashMap<String, String>) -> Option<Self> {
        let get = |name: &str| {
            attrs
                .get(name)
                .map(String::as_str)
                .filter(|v| !v.trim().is_empty())
        };
        let terms = Self {
            private: None,
            minimum_ratio: get("minimumratio").and_then(parse_float),
            minimum_seed_time: get("minimumseedtime").and_then(parse_seconds),
            download_volume_factor: get("downloadvolumefactor").and_then(parse_float),
            upload_volume_factor: get("uploadvolumefactor").and_then(parse_float),
        };
        terms.nil_if_empty()
    }

    pub fn nil_if_empty(self) -> Option<Self> {
        if self.is_empty() { None } else { Some(self) }
    }

    pub fn is_empty(&self) -> bool {
        self.private.is_none()
            && self.minimum_ratio.is_none()
            && self.minimum_seed_time.is_none()
            && self.download_volume_factor.is_none()
            && self.upload_volume_factor.is_none()
    }

    pub fn to_map(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        map.insert(
            "private".to_owned(),
            self.private
                .map_or(serde_json::Value::Null, serde_json::Value::Bool),
        );
        let mut put = |key: &str, value: Option<f64>| {
            map.insert(
                key.to_owned(),
                value.map_or(serde_json::Value::Null, serde_json::Value::from),
            );
        };
        put("minimum_ratio", self.minimum_ratio);
        put(
            "minimum_seed_time",
            self.minimum_seed_time.map(|v| v as f64),
        );
        put("download_volume_factor", self.download_volume_factor);
        put("upload_volume_factor", self.upload_volume_factor);
        map
    }

    pub fn from_map(map: &serde_json::Value) -> Option<Self> {
        let obj = map.as_object()?;
        let get = |key: &str| obj.get(key).and_then(|v| (!v.is_null()).then_some(v));
        let terms = Self {
            private: get("private").and_then(serde_json::Value::as_bool),
            minimum_ratio: get("minimum_ratio").and_then(parse_float_value),
            minimum_seed_time: get("minimum_seed_time").and_then(parse_seconds_value),
            download_volume_factor: get("download_volume_factor").and_then(parse_float_value),
            upload_volume_factor: get("upload_volume_factor").and_then(parse_float_value),
        };
        terms.nil_if_empty()
    }
}

pub fn parse_float(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    let parsed: f64 = trimmed.parse().ok()?;
    (parsed >= 0.0).then_some(parsed)
}

pub fn parse_seconds(text: &str) -> Option<i64> {
    parse_float(text).map(|v| v as i64)
}

fn parse_float_value(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(n) => n.as_f64().filter(|v| *v >= 0.0),
        serde_json::Value::String(s) => parse_float(s),
        _ => None,
    }
}

fn parse_seconds_value(value: &serde_json::Value) -> Option<i64> {
    parse_float_value(value).map(|v| v as i64)
}

/// One tracker's copy of a merged release (`SearchResult.Source`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SearchResultSource {
    pub indexer: String,
    pub info_url: Option<String>,
}

/// Extra release metadata (`Mydia.Indexers.Structs.SearchResultMetadata`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SearchResultMetadata {
    /// Whether this is a season pack (`SearchResultMetadata.season_pack/3`).
    pub season_pack: Option<bool>,
    pub season_number: Option<i32>,
    pub episode_count: Option<i64>,
    pub episode_ids: Option<Vec<Uuid>>,
    /// The download link a Cardigann row had when the built-in engine handed
    /// out its info-hash magnet; the parity comparator reads it.
    pub source_download_url: Option<String>,
}

/// Normalized release from any indexer adapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchResult)]
pub struct SearchResult {
    pub title: String,
    pub size: i64,
    pub seeders: Option<i64>,
    pub leechers: Option<i64>,
    pub download_url: String,
    pub info_url: Option<String>,
    pub indexer: String,
    #[serde(default)]
    pub sources: Vec<SearchResultSource>,
    pub category: Option<i32>,
    pub published_at: Option<DateTime<Utc>>,
    pub quality: Option<ParsedQuality>,
    pub metadata: Option<SearchResultMetadata>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    pub imdb_id: Option<String>,
    pub download_protocol: Option<String>,
    pub usenet_date: Option<DateTime<Utc>>,
    pub nzb_completion: Option<f64>,
    pub nzb_grabs: Option<i64>,
    pub guid: Option<String>,
    pub terms: Option<TrackerTerms>,
}

/// What the id [`SearchResult::withhold_links`] puts in place of a link
/// starts with.
const WITHHELD_LINK: &str = "release:";

impl SearchResult {
    pub fn new(
        title: impl Into<String>,
        size: i64,
        seeders: Option<i64>,
        leechers: Option<i64>,
        download_url: impl Into<String>,
        indexer: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            size,
            seeders,
            leechers,
            download_url: download_url.into(),
            info_url: None,
            indexer: indexer.into(),
            sources: Vec::new(),
            category: None,
            published_at: None,
            quality: None,
            metadata: None,
            tmdb_id: None,
            tvdb_id: None,
            imdb_id: None,
            download_protocol: None,
            usenet_date: None,
            nzb_completion: None,
            nzb_grabs: None,
            guid: None,
            terms: None,
        }
    }

    /// The id that stands for a withheld `download_url`, as clients tell
    /// results apart by it. It names a magnet's info hash, by which a result
    /// sent back as already known is merged with the same torrent found again
    /// elsewhere. A result sent back has the id it was given.
    pub(crate) fn withheld_id(&self) -> String {
        if self.download_url.starts_with(WITHHELD_LINK) {
            return self.download_url.clone();
        }
        let digest = Sha256::digest(&self.download_url);
        let mut id = digest[..16]
            .iter()
            .fold(WITHHELD_LINK.to_owned(), |mut id, b| {
                let _ = write!(id, "{b:02x}");
                id
            });
        if let Some(hash) = crate::ranking::extract_hash(&self.download_url) {
            let _ = write!(id, ":urn:btih:{hash}");
        }
        id
    }

    /// Removes every link of the release: they carry the indexer's API key or
    /// passkey, which only a caller who may grab it needs. `download_url`
    /// becomes its [`Self::withheld_id`].
    pub(crate) fn withhold_links(&mut self) {
        self.download_url = self.withheld_id();
        self.info_url = None;
        self.guid = None;
        for source in &mut self.sources {
            source.info_url = None;
        }
        if let Some(metadata) = &mut self.metadata {
            metadata.source_download_url = None;
        }
    }

    #[must_use]
    pub fn with_quality(mut self, title: &str) -> Self {
        self.quality = Some(mydia_quality::parse_release_quality(title));
        self
    }

    /// `SearchResult.sources/1`.
    pub fn sources(&self) -> Vec<SearchResultSource> {
        if self.sources.is_empty() {
            vec![SearchResultSource {
                indexer: self.indexer.clone(),
                info_url: self.info_url.clone(),
            }]
        } else {
            self.sources.clone()
        }
    }
}

/// `SearchResult.usable_info_url/1`.
pub fn usable_info_url(info_url: Option<&str>) -> Option<String> {
    let trimmed = info_url?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none_or(str::is_empty) {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    let path = parsed.path().to_ascii_lowercase();
    const SEGMENTS: &[&str] = &[
        "rss",
        "download",
        "dl",
        "passkey",
        "rsskey",
        "torrent_pass",
        "authkey",
    ];
    if path
        .split(['/', '.'])
        .any(|segment| SEGMENTS.contains(&segment))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// A Prowlarr indexer paused after failures (`Structs.PausedIndexer`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerPausedIndexer)]
pub struct PausedIndexer {
    pub id: i64,
    pub name: String,
    pub disabled_till: DateTime<Utc>,
}

/// One paused indexer's retest outcome
/// (`Indexers.retest_paused_prowlarr_indexers/1` `outcomes` entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerPausedIndexerOutcome)]
pub struct PausedIndexerOutcome {
    pub indexer: PausedIndexer,
    /// `ok` or `error`.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl PausedIndexerOutcome {
    pub fn ok(indexer: PausedIndexer) -> Self {
        Self {
            indexer,
            status: "ok".to_owned(),
            error: None,
        }
    }

    pub fn error(indexer: PausedIndexer, message: impl Into<String>) -> Self {
        Self {
            indexer,
            status: "error".to_owned(),
            error: Some(message.into()),
        }
    }
}

/// Result of `Indexers.retest_paused_prowlarr_indexers/1`: each paused
/// indexer's test outcome and what Prowlarr still reports as paused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerPausedIndexerRetest)]
pub struct PausedIndexerRetest {
    pub outcomes: Vec<PausedIndexerOutcome>,
    pub paused: Vec<PausedIndexer>,
}

/// A Prowlarr indexer listing entry (`Adapter.Prowlarr.list_indexers/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerProwlarrIndexer)]
pub struct ProwlarrIndexer {
    pub id: i64,
    pub name: String,
    pub enabled: bool,
    pub protocol: String,
}

/// Per-indexer error in a fan-out search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = IndexerSearchError)]
pub struct IndexerSearchError {
    pub indexer: String,
    pub error: String,
    pub error_type: String,
}

/// The manual-search target context passed to the downloads slice's hooks
/// (`Mydia.Downloads.blocking_downloads/2`,
/// `Mydia.Downloads.prior_attempts_for_results/3`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManualSearchContext {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    /// `movie` or `tv_show` of `media_item_id`; a whole-show context dedupes
    /// by release URL rather than blocking by target.
    pub media_kind: Option<String>,
}

/// One download that would block a manual grab
/// (`Mydia.Downloads.blocking_downloads/2`), database fields only.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct BlockingDownload {
    pub id: Uuid,
    pub title: String,
    pub indexer: Option<String>,
    pub download_url: Option<String>,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub download_client: Option<String>,
    pub download_client_id: Option<String>,
    /// `grabbing`, `downloading` or `completed` (awaiting import).
    pub status: String,
    pub metadata: serde_json::Value,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A release already tried for this target (`Mydia.Downloads.PriorAttempt`):
/// a failed download or an active release-blacklist row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PriorAttempt {
    /// `failed` or `blacklisted`.
    pub kind: String,
    pub reason: Option<String>,
    pub at: DateTime<Utc>,
}

/// Input to the manual-grab hook (`DownloadGrab::initiate_manual`): the
/// release plus the target context the operator chose in the manual search
/// dialog.
#[derive(Debug, Clone)]
pub struct ManualGrabInput {
    pub result: SearchResult,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    pub library_path_id: Option<Uuid>,
    pub client_name: Option<String>,
    pub category: Option<String>,
    pub actor_type: Option<String>,
    pub actor_id: Option<String>,
    pub file_choice: Option<FileChoice>,
}

/// The files the operator chose from a listed torrent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct FileChoice {
    /// The id `POST /api/v1/indexers/grab/files` answered with.
    pub preview_id: Uuid,
    /// The indexes of the files to download; at least one importable video.
    pub indexes: Vec<u32>,
}

/// One file of a listed torrent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PreviewFile {
    pub index: u32,
    /// Relative to the torrent's folder.
    pub path: String,
    pub size: i64,
    /// Whether Mydia would download it on its own.
    pub included: bool,
    /// Whether it is a video the import would take; a choice needs one.
    pub importable: bool,
}

/// A torrent's files and Mydia's picks, listed before a manual grab
/// (`Mydia.Downloads.Queue.FilePreview`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ManualFilePreview {
    /// Names this listing in the grab's `file_choice`.
    pub id: Uuid,
    pub files: Vec<PreviewFile>,
}

/// The optimistic download a manual grab created, without live client polling
/// or its background task's client assignment.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct GrabDownload {
    pub id: Uuid,
    pub title: String,
    pub indexer: Option<String>,
    pub download_url: Option<String>,
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub library_path_id: Option<Uuid>,
    pub download_client: Option<String>,
    pub download_client_id: Option<String>,
    pub metadata: serde_json::Value,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The target a manual grab used, echoed back with the created download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ManualGrabTarget {
    pub media_item_id: Option<Uuid>,
    pub episode_id: Option<Uuid>,
    pub season_number: Option<i32>,
    /// True when the release was filed as a season pack.
    pub season_pack: bool,
    pub library_path_id: Option<Uuid>,
    pub client_name: Option<String>,
    pub category: Option<String>,
}

/// Result of a manual grab: the created download and its target.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ManualGrabOutcome {
    pub download: GrabDownload,
    pub target: ManualGrabTarget,
}
