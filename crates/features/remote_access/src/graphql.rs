//! The player GraphQL fields this slice owns, merged by the server into
//! `RootQueryType` and `RootMutationType` (conventions: `mydia_graphql`):
//! the remote access status, the caller's devices, revoking one, a device
//! recording its node id, and claim codes (`DeviceResolver`,
//! `RemoteAccessResolver`).

use async_graphql::{Context, ID, Object, Result, SimpleObject};
use mydia_graphql::errors::message_with;
use mydia_graphql::{CtxExt as _, GqlDateTime, RequireAuth};
use uuid::Uuid;

use crate::claims::Claims;
use crate::config::RemoteAccess;
use crate::devices::{DeviceError, DeviceInfo, Devices};

/// Remote access / P2P connection status
#[derive(SimpleObject)]
#[graphql(name = "RemoteAccessStatus")]
pub struct RemoteAccessStatusObject {
    /// Whether remote access is enabled and running
    enabled: bool,
    /// The node's endpoint address for sharing
    endpoint_addr: Option<String>,
    /// Number of connected peers
    connected_peers: i32,
}

/// A remote device paired to a user account
#[derive(SimpleObject)]
pub struct RemoteDevice {
    /// Device ID
    id: ID,
    /// Human-readable device name
    device_name: String,
    /// Platform (ios, android, web)
    platform: String,
    /// Last time device was active
    last_seen_at: Option<GqlDateTime>,
    /// Whether the device was active within the last 15 minutes
    online: bool,
    /// Whether device has been revoked
    is_revoked: bool,
    /// When device was paired
    created_at: GqlDateTime,
    /// The device's iroh node ID, or null if it has never reported one. Present so a controller can dial it directly.
    node_id: Option<String>,
}

impl From<DeviceInfo> for RemoteDevice {
    fn from(d: DeviceInfo) -> Self {
        Self {
            id: ID(d.id.to_string()),
            is_revoked: d.is_revoked(),
            device_name: d.device_name,
            platform: d.platform,
            last_seen_at: d.last_seen_at.map(GqlDateTime::secs),
            online: d.online,
            created_at: GqlDateTime::secs(d.created_at),
            node_id: d.node_id,
        }
    }
}

/// Result of revoking a device
#[derive(SimpleObject)]
pub struct RevokeDeviceResult {
    /// Whether the revoke operation succeeded
    success: bool,
    /// The revoked device
    device: Option<RemoteDevice>,
}

/// A pairing claim code for device pairing
#[derive(SimpleObject)]
pub struct ClaimCode {
    /// The claim code (e.g., 'K7RPM2XW')
    code: String,
    /// When the code expires
    expires_at: GqlDateTime,
    /// Whether typing the code works. False means only QR pairing does. Named for the relay, which was once the only way.
    relay_registered: bool,
}

fn device_error(error: DeviceError) -> async_graphql::Error {
    match error {
        DeviceError::InvalidNodeId { details } => message_with("Invalid node ID", details),
        DeviceError::Db(error) => {
            tracing::error!(%error, "device query failed");
            async_graphql::Error::new("Internal server error")
        }
        other => async_graphql::Error::new(other.to_string()),
    }
}

/// Root query fields owned by `remote_access`.
#[derive(Default)]
pub struct RemoteAccessQuery;

#[Object]
impl RemoteAccessQuery {
    /// Get remote access / P2P connection status
    #[graphql(name = "remoteAccessStatus", guard = "RequireAuth")]
    #[expect(clippy::unused_async, reason = "async-graphql resolvers must be async")]
    async fn remote_access_status(
        &self,
        ctx: &Context<'_>,
    ) -> Result<Option<RemoteAccessStatusObject>> {
        let status = ctx
            .gql()
            .state
            .services
            .get::<RemoteAccess>()
            .map(|remote| remote.status())
            .unwrap_or_default();
        Ok(Some(RemoteAccessStatusObject {
            enabled: status.enabled,
            endpoint_addr: status.endpoint_addr,
            connected_peers: i32::try_from(status.connected_peers).unwrap_or(i32::MAX),
        }))
    }

    /// List all devices for the current user
    #[graphql(name = "devices", guard = "RequireAuth")]
    async fn devices(&self, ctx: &Context<'_>) -> Result<Option<Vec<Option<RemoteDevice>>>> {
        let user = ctx.user()?.user_id;
        let devices = Devices::from_state(&ctx.gql().state)
            .list(user)
            .await
            .map_err(device_error)?;
        Ok(Some(devices.into_iter().map(|d| Some(d.into())).collect()))
    }
}

/// Root mutation fields owned by `remote_access`.
#[derive(Default)]
pub struct RemoteAccessMutation;

#[Object]
impl RemoteAccessMutation {
    /// Generate a pairing claim code for device pairing (requires authentication)
    #[graphql(name = "generateClaimCode", guard = "RequireAuth")]
    async fn generate_claim_code(&self, ctx: &Context<'_>) -> Result<Option<ClaimCode>> {
        let user = ctx.user()?.user_id;
        let claims = Claims::from_state(&ctx.gql().state)
            .ok_or_else(|| async_graphql::Error::new("Failed to generate claim code"))?;
        match claims.generate(user).await {
            Ok(claim) => Ok(Some(ClaimCode {
                code: claim.code,
                expires_at: GqlDateTime::secs(claim.expires_at),
                relay_registered: claim.typed_code,
            })),
            Err(error) => {
                tracing::warn!(%error, "could not generate a claim code");
                Err(async_graphql::Error::new("Failed to generate claim code"))
            }
        }
    }

    /// Revoke a device
    #[graphql(name = "revokeDevice", guard = "RequireAuth")]
    async fn revoke_device(&self, ctx: &Context<'_>, id: ID) -> Result<Option<RevokeDeviceResult>> {
        let user = ctx.user()?;
        // An id that is not a UUID names no device.
        let id = Uuid::parse_str(&id).map_err(|_| device_error(DeviceError::NotFound))?;
        let device = Devices::from_state(&ctx.gql().state)
            .revoke(user, id)
            .await
            .map_err(device_error)?;
        Ok(Some(RevokeDeviceResult {
            success: true,
            device: Some(device.into()),
        }))
    }

    /// Record the calling device's iroh node ID so other devices can reach it
    #[graphql(name = "registerDeviceNode", guard = "RequireAuth")]
    async fn register_device_node(
        &self,
        ctx: &Context<'_>,
        node_id: String,
    ) -> Result<Option<RemoteDevice>> {
        let user = ctx.user()?;
        let device = Devices::from_state(&ctx.gql().state)
            .register_node(user, &node_id)
            .await
            .map_err(device_error)?;
        Ok(Some(device.into()))
    }
}
