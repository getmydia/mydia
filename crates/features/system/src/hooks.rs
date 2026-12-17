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
