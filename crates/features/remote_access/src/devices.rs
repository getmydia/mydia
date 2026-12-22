//! A user's paired devices (`RemoteAccess` device functions,
//! `DeviceResolver`, `DevicesLive`): listing, revoking, deleting, clearing
//! the inactive ones, and a device recording its iroh node id.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_core::auth::Principal;
use mydia_core::clock::Clock;
use mydia_core::error::{Classify, ErrorKind};
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::remote_devices;
use crate::hooks_impl::online;

/// A device as the devices list and GraphQL `RemoteDevice` show it
/// (`format_device/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: Uuid,
    pub device_name: String,
    pub platform: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Seen within the last 15 minutes ([`online`]).
    pub online: bool,
    pub revoked_at: Option<DateTime<Utc>>,
    /// When it was paired (`inserted_at`).
    pub created_at: DateTime<Utc>,
    pub node_id: Option<String>,
}

impl DeviceInfo {
    fn from_model(m: remote_devices::Model, now: DateTime<Utc>) -> Self {
        let last_seen_at = m.last_seen_at.map(UtcSeconds::get);
        Self {
            id: m.id.0,
            device_name: m.device_name,
            platform: m.platform,
            last_seen_at,
            online: online(last_seen_at, now),
            revoked_at: m.revoked_at.map(UtcSeconds::get),
            created_at: m.inserted_at.get(),
            node_id: m.node_id,
        }
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }
}

/// Why a device action was refused. The GraphQL messages are Elixir's
/// atoms (`not_found`, `forbidden`, `unauthorized`).
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("not_found")]
    NotFound,
    /// Another user's device.
    #[error("forbidden")]
    Forbidden,
    /// No device in the caller's token, or a revoked device.
    #[error("unauthorized")]
    Unauthorized,
    /// `node_id_changeset/2` refused the node id: `details` is
    /// `{"node_id": [message]}`.
    #[error("Invalid node ID")]
    InvalidNodeId { details: Value },
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}

impl Classify for DeviceError {
    fn kind(&self) -> ErrorKind {
        match self {
            Self::NotFound => ErrorKind::NotFound,
            Self::Forbidden => ErrorKind::Forbidden,
            Self::Unauthorized => ErrorKind::Unauthorized,
            Self::InvalidNodeId { .. } => ErrorKind::Invalid,
            Self::Db(_) => ErrorKind::Internal,
        }
    }
}

/// `node_id_changeset/2`: required, 32 to 128 characters.
fn check_node_id(node_id: &str) -> Result<(), DeviceError> {
    let len = node_id.chars().count();
    let message = if node_id.trim().is_empty() {
        "can't be blank".to_owned()
    } else if len < 32 {
        "should be at least 32 character(s)".to_owned()
    } else if len > 128 {
        "should be at most 128 character(s)".to_owned()
    } else {
        return Ok(());
    };
    Err(DeviceError::InvalidNodeId {
        details: json!({ "node_id": [message] }),
    })
}

/// The devices service.
pub struct Devices {
    db: Db,
    clock: Arc<dyn Clock>,
}

impl Devices {
    pub fn new(db: Db, clock: Arc<dyn Clock>) -> Self {
        Self { db, clock }
    }

    pub fn from_state(state: &AppState) -> Self {
        Self::new(state.db.clone(), state.clock.clone())
    }

    /// Every device of `user_id`, revoked ones included, newest pairing
    /// first (`list_devices/1`).
    pub async fn list(&self, user_id: Uuid) -> Result<Vec<DeviceInfo>, DeviceError> {
        let now = self.clock.now();
        Ok(remote_devices::Entity::find()
            .filter(remote_devices::Column::UserId.eq(DbUuid(user_id)))
            .order_by_desc(remote_devices::Column::InsertedAt)
            .order_by_desc(remote_devices::Column::Id)
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|m| DeviceInfo::from_model(m, now))
            .collect())
    }

    /// The caller's own device `id`: [`DeviceError::NotFound`] when there is
    /// none, [`DeviceError::Forbidden`] when it is someone else's.
    async fn owned(&self, p: &Principal, id: Uuid) -> Result<remote_devices::Model, DeviceError> {
        let device = remote_devices::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(DeviceError::NotFound)?;
        if device.user_id.0 == p.user_id {
            Ok(device)
        } else {
            Err(DeviceError::Forbidden)
        }
    }

    /// Revokes the caller's device `id` (`revoke_device/1`): sets
    /// `revoked_at`, which refuses its media tokens and device token from
    /// then on.
    pub async fn revoke(&self, p: &Principal, id: Uuid) -> Result<DeviceInfo, DeviceError> {
        let device = self.owned(p, id).await?;
        let now = self.clock.now();
        let updated = remote_devices::ActiveModel {
            id: Set(device.id),
            revoked_at: Set(Some(UtcSeconds::new(now))),
            updated_at: Set(UtcSeconds::new(now)),
            ..Default::default()
        }
        .update(self.db.conn())
        .await?;
        Ok(DeviceInfo::from_model(updated, now))
    }

    /// Deletes the caller's device `id` (`delete_device/1`).
    pub async fn delete(&self, p: &Principal, id: Uuid) -> Result<(), DeviceError> {
        let device = self.owned(p, id).await?;
        remote_devices::Entity::delete_by_id(device.id)
            .exec(self.db.conn())
            .await?;
        Ok(())
    }

    /// Deletes every device of `user_id` that is offline or revoked
    /// (`DevicesLive`'s `submit_clear_inactive`). Returns how many.
    pub async fn clear_inactive(&self, user_id: Uuid) -> Result<u64, DeviceError> {
        let inactive: Vec<DbUuid> = self
            .list(user_id)
            .await?
            .into_iter()
            .filter(|d| !d.online || d.is_revoked())
            .map(|d| DbUuid(d.id))
            .collect();
        if inactive.is_empty() {
            return Ok(0);
        }
        let deleted = remote_devices::Entity::delete_many()
            .filter(remote_devices::Column::UserId.eq(DbUuid(user_id)))
            .filter(remote_devices::Column::Id.is_in(inactive))
            .exec(self.db.conn())
            .await?;
        Ok(deleted.rows_affected)
    }

    /// Records the iroh node id the caller's device is reachable at
    /// (`register_device_node/3`). The device is the one in the caller's
    /// token, never an argument, so one device cannot rewrite another's
    /// address. No device in the token, or a revoked one, is
    /// [`DeviceError::Unauthorized`].
    pub async fn register_node(
        &self,
        p: &Principal,
        node_id: &str,
    ) -> Result<DeviceInfo, DeviceError> {
        let device_id = p.device_id.ok_or(DeviceError::Unauthorized)?;
        let device = self.owned(p, device_id).await?;
        if device.revoked_at.is_some() {
            return Err(DeviceError::Unauthorized);
        }
        check_node_id(node_id)?;
        let now = self.clock.now();
        let updated = remote_devices::ActiveModel {
            id: Set(device.id),
            node_id: Set(Some(node_id.to_owned())),
            updated_at: Set(UtcSeconds::new(now)),
            ..Default::default()
        }
        .update(self.db.conn())
        .await?;
        Ok(DeviceInfo::from_model(updated, now))
    }
}
