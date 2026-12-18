//! Hooks `accounts` calls "up" the dependency graph. A slice that depends on
//! `accounts` implements one and registers it in `Services`
//! (`services.insert::<dyn Trait>(Arc)`); `accounts` looks it up when it
//! starts.

use async_trait::async_trait;
use uuid::Uuid;

/// A device as a media token sees it (`MediaToken.resource_from_claims/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    /// No device with that id belongs to that user (never paired, deleted,
    /// or gone with its user).
    NotFound,
    /// The device exists but `revoked_at` is set.
    Revoked,
    /// The device exists and is not revoked.
    Active,
}

/// The paired devices (`remote_devices`), implemented by `remote_access`.
///
/// With no directory registered, sign-in issues access tokens without a
/// `device_id`, every media token is refused as remote access disabled, and
/// device tokens never verify.
#[async_trait]
pub trait DeviceDirectory: Send + Sync {
    /// Finds or creates the device a player signs in from
    /// (`RemoteAccess.find_or_create_login_device/1`) and returns its id.
    /// The error is a message for the log.
    async fn login_device(
        &self,
        user_id: Uuid,
        client_device_id: Option<&str>,
        name: Option<&str>,
        platform: Option<&str>,
    ) -> Result<Uuid, String>;

    /// True when the device exists and is not revoked (`revoked_at IS NULL`).
    async fn device_active(&self, device_id: Uuid) -> Result<bool, String>;

    /// The device `device_id` of `user_id` (Elixir matches both columns), as
    /// a media token sees it.
    async fn device_status(&self, device_id: Uuid, user_id: Uuid) -> Result<DeviceStatus, String>;

    /// The `(device, user)` of a non-revoked device whose device token this
    /// is, or `None`.
    async fn verify_device_token(&self, token: &str) -> Result<Option<(Uuid, Uuid)>, String>;

    /// Records that the device was seen. Called on every media-token
    /// request, so it must be cheap (throttled by the implementation) and
    /// never fail the request.
    async fn touch(&self, device_id: Uuid);

    /// Whether remote access is enabled, read per call.
    fn remote_access_enabled(&self) -> bool;
}

/// Plugin-owned per-user data that `accounts` resets or sweeps when a user's
/// access changes or the user is deleted (`plugins` implements and registers
/// this in `Services`).
///
/// Elixir calls these directly from `Mydia.Accounts` (`Shelves.reset_for_user/1`
/// after a restriction change, `Connections.sweep_kv/1` after a user delete).
/// The cleanup is collected before the delete (the account-link rows cascade
/// with the user) and swept only once the delete succeeds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserPluginCleanup {
    /// `(instance_id, account_link_id)` pairs whose reserved KV prefixes are
    /// swept.
    pub links: Vec<(Uuid, Uuid)>,
}

#[async_trait]
pub trait PluginUserData: Send + Sync {
    /// Drops the user's stored plugin shelves (`Shelves.reset_for_user/1`).
    async fn reset_shelves(&self, user_id: Uuid);

    /// Collects what to sweep before a user row is deleted.
    async fn prepare_user_deletion(&self, user_id: Uuid) -> UserPluginCleanup;

    /// Sweeps the collected plugin data after a successful user delete.
    async fn sweep_user_cleanup(&self, cleanup: UserPluginCleanup);
}
