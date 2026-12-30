//! Hooks `system` calls "up" the dependency graph. A slice that depends on
//! `system` implements one and registers it in `Services`
//! (`services.insert::<dyn Trait>(Arc)`).

use std::collections::BTreeMap;

use async_trait::async_trait;
use mydia_jobs::JobHistogram;
use uuid::Uuid;

use crate::health::Observation;

/// This server's remote access instance ID, the one its pairing QR codes
/// carry. Implemented by `remote_access`; without one (or before remote
/// access has been enabled once) `serverCompatibility.instanceId` is null.
#[async_trait]
pub trait InstanceIdentity: Send + Sync {
    async fn instance_id(&self) -> Option<String>;
}

/// Persists a newly generated `update_check.install_id` in `config_settings`.
/// Implemented by `settings`; without one the update-check job falls back to
/// `error_tracker_meta` for local storage.
#[async_trait]
pub trait InstallIdStore: Send + Sync {
    async fn store_install_id(&self, id: &str) -> Result<(), String>;
}

/// Reads and records a user's last-seen changelog version. Implemented by
/// `accounts`; without one the changelog endpoint relies on `?since=`.
#[async_trait]
pub trait ChangelogSeen: Send + Sync {
    async fn last_seen(&self, user_id: Uuid) -> Result<Option<String>, String>;
    async fn mark_seen(&self, user_id: Uuid, version: &str) -> Result<(), String>;
}

/// Cached health statuses of the configured download clients, for the fatal
/// health-alert watcher (`ClientHealth.status_map/0`). Implemented by
/// `downloads`.
#[async_trait]
pub trait DownloadClientHealthSource: Send + Sync {
    /// One status per configured client: `healthy`, `unhealthy`, `unknown`
    /// or `disabled`.
    async fn statuses(&self) -> Result<Vec<String>, String>;
}

/// Cached health statuses of the configured indexers and enabled Cardigann
/// definitions (`Indexers.Health.status_map/0` merged with
/// `CardigannSummary.status_map/0`). Implemented by `indexers`.
#[async_trait]
pub trait IndexerHealthSource: Send + Sync {
    async fn statuses(&self) -> Result<Vec<String>, String>;
}

/// How a local library root answered the directory probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryRootState {
    /// The path does not exist or is not a directory.
    Missing,
    /// The probe did not answer within five seconds (a hung mount).
    Timeout,
}

/// One library root that failed its directory probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRootObservation {
    /// The library path's id, or its path when it has none.
    pub key: String,
    pub path: String,
    pub state: LibraryRootState,
}

/// Local library roots that are missing or not responding
/// (`Observations.missing_roots/2`). Implemented by `library`.
#[async_trait]
pub trait LibraryRootHealthSource: Send + Sync {
    async fn failing_roots(&self) -> Result<Vec<LibraryRootObservation>, String>;
}

/// One condition the built-in VPN reports to the fatal health-alert watcher
/// (`Observations.vpn_down/2`, `Observations.vpn_config_moved/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnObservation {
    pub title: String,
    pub detail: String,
    pub fix_path: String,
    /// A capability the container lacks stays missing until it is
    /// recreated, so these skip the 10-minute grace.
    pub immediate: bool,
}

/// The built-in VPN's current fatal conditions (`Mydia.Vpn.Status` and
/// `Mydia.Vpn.Config` warnings, as `Observations` reads them). Implemented by
/// `vpn`; `None` means the condition is clear.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VpnObservations {
    /// `vpn_down`: the tunnel or a leak check is not working.
    pub down: Option<VpnObservation>,
    /// `vpn_config_moved`: VPN keys left in their old place in the YAML file.
    pub config_moved: Option<VpnObservation>,
}

/// Why the HTTPS certificate `ACME_DOMAIN` asks for is missing or not being
/// renewed. Implemented by `remote_access`; `None` means all is well, or
/// nothing was asked for.
#[async_trait]
pub trait CertificateHealthSource: Send + Sync {
    async fn observation(&self) -> Result<Option<Observation>, String>;
}

#[async_trait]
pub trait VpnHealthSource: Send + Sync {
    async fn observations(&self) -> Result<VpnObservations, String>;
}

/// What the built-in torrent client reports to the fatal health-alert
/// watcher (`Observations.built_in_blocked/2`, `built_in_low_disk/1`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuiltInObservations {
    /// `built_in_blocked`: downloads are stopped.
    pub blocked: Option<Observation>,
    /// `built_in_low_disk`: downloads are paused.
    pub low_disk: Option<Observation>,
    /// The VPN is what blocks the client, so `blocked` already names the
    /// cause and `vpn_down` would be noise.
    pub blocked_by_vpn: bool,
    /// No other enabled download client exists, so a blocked built-in client
    /// also silences `all_download_clients_down`.
    pub only_client: bool,
}

/// The built-in torrent client's fatal conditions. Implemented by
/// `downloads`; the default value means every condition is clear.
#[async_trait]
pub trait BuiltInHealthSource: Send + Sync {
    async fn observations(&self) -> Result<BuiltInObservations, String>;
}

/// The library gauges of `GET /metrics` (`Mydia.Metrics.Measurements.library/0`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryMetrics {
    pub movies: u64,
    pub tv_shows: u64,
    /// Episodes by state (`downloaded`, `missing`, `upcoming`, `tba`) and
    /// whether they are monitored. A combination with none may be absent.
    pub episodes: BTreeMap<(String, bool), u64>,
    /// Files not in the trash, extras included.
    pub media_files: u64,
    pub size_bytes: u64,
}

/// Counts of the whole library, whoever may see it. Implemented by `library`.
#[async_trait]
pub trait LibraryMetricsSource: Send + Sync {
    async fn library_metrics(&self) -> Result<LibraryMetrics, String>;
}

/// Downloads by derived state (`Downloads.count_by_state/0`). Imported ones
/// count nowhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadCounts {
    pub active: u64,
    pub failed: u64,
    pub awaiting_import: u64,
}

/// The download gauges of `GET /metrics`. Implemented by `downloads`.
#[async_trait]
pub trait DownloadMetricsSource: Send + Sync {
    async fn download_counts(&self) -> Result<DownloadCounts, String>;
    /// The configured name of every client whose cached health is known, and
    /// whether its last check passed. Never contacts a client.
    async fn clients_up(&self) -> Result<BTreeMap<String, bool>, String>;
}

/// Running playback sessions (`Streaming.session_counts/0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StreamingSessionCounts {
    pub hls_copy: u64,
    pub hls_transcode: u64,
    pub direct: u64,
    pub remux: u64,
}

/// The session gauges of `GET /metrics`. Implemented by `streaming`.
#[async_trait]
pub trait StreamingMetricsSource: Send + Sync {
    async fn session_counts(&self) -> StreamingSessionCounts;
}

/// Which indexer calls a series counts (`Tags.indexer_search/1`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct IndexerCallLabels {
    /// `builtin` or `prowlarr` for a library indexer, else `none`.
    pub engine: String,
    pub indexer_name: String,
    /// `search` or `health`.
    pub kind: String,
}

/// The indexer calls recorded since the server started.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexerCallMetrics {
    /// Calls by labels and outcome (`ok`, `timeout`, `deadline`, ...).
    pub totals: BTreeMap<(IndexerCallLabels, String), u64>,
    pub durations: BTreeMap<IndexerCallLabels, JobHistogram>,
}

/// The indexer series of `GET /metrics`. Implemented by `indexers`.
pub trait IndexerMetricsSource: Send + Sync {
    fn indexer_calls(&self) -> IndexerCallMetrics;
}
