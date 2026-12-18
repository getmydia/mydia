//! Hooks `system` calls "up" the dependency graph. A slice that depends on
//! `system` implements one and registers it in `Services`
//! (`services.insert::<dyn Trait>(Arc)`).

use async_trait::async_trait;
use uuid::Uuid;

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

#[async_trait]
pub trait VpnHealthSource: Send + Sync {
    async fn observations(&self) -> Result<VpnObservations, String>;
}
