//! Hooks `accounts` calls "up" the dependency graph. A slice that depends on
//! `accounts` implements one and registers it in `Services`
//! (`services.insert::<dyn Trait>(Arc)`); `accounts` looks it up when it
//! starts.

use async_trait::async_trait;
use uuid::Uuid;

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
