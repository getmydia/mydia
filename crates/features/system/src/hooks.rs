//! Hooks `system` calls "up" the dependency graph. A slice that depends on
//! `system` implements one and registers it in `Services`
//! (`services.insert::<dyn Trait>(Arc)`).

use async_trait::async_trait;

/// This server's remote access instance ID, the one its pairing QR codes
/// carry. Implemented by `remote_access`; without one (or before remote
/// access has been enabled once) `serverCompatibility.instanceId` is null.
#[async_trait]
pub trait InstanceIdentity: Send + Sync {
    async fn instance_id(&self) -> Option<String>;
}
