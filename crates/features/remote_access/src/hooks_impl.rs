//! The hooks this slice registers for slices below it: `accounts`'
//! [`DeviceDirectory`] over `remote_devices`, and `system`'s
//! [`InstanceIdentity`] (the config row's `instance_id`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::crypto::api_key;
use mydia_accounts::hooks::{DeviceDirectory, DeviceStatus};
use mydia_core::clock::Clock;
use mydia_db::Db;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_system::hooks::InstanceIdentity;
use rand::RngCore as _;
use sea_orm::sea_query::{Condition, Expr};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set, SqlErr,
};
use uuid::Uuid;

use crate::config::RemoteAccess;
use crate::entities::remote_devices;

/// Liveness is written at most once per device per window
/// (`@touch_throttle_seconds`).
pub const TOUCH_THROTTLE: TimeDelta = TimeDelta::seconds(300);

/// A device seen within this long counts as online: three throttle windows
/// (`@online_window_seconds`).
pub const ONLINE_WINDOW: TimeDelta = TimeDelta::seconds(900);

/// Whether a device last seen at `last_seen_at` is online at `now`
/// (`RemoteAccess.online?/2`). A device never seen is offline.
pub fn online(last_seen_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    last_seen_at.is_some_and(|seen| seen > now - ONLINE_WINDOW)
}

/// [`DeviceDirectory`] over `remote_devices`.
pub struct Directory {
    db: Db,
    clock: Arc<dyn Clock>,
    remote: Arc<RemoteAccess>,
    /// When each device last claimed a liveness write (`LivenessThrottle`):
    /// only one request per window reaches the database.
    touched: Mutex<HashMap<Uuid, DateTime<Utc>>>,
}

impl Directory {
    pub fn new(db: Db, clock: Arc<dyn Clock>, remote: Arc<RemoteAccess>) -> Self {
        Self {
            db,
            clock,
            remote,
            touched: Mutex::new(HashMap::new()),
        }
    }

    /// True, and a new window starts, when `device_id` has not claimed a
    /// write within the throttle window.
    fn claim(&self, device_id: Uuid, now: DateTime<Utc>) -> bool {
        let mut touched = self.touched.lock().unwrap_or_else(PoisonError::into_inner);
        match touched.get(&device_id) {
            Some(at) if now - *at < TOUCH_THROTTLE => false,
            _ => {
                touched.insert(device_id, now);
                true
            }
        }
    }

    async fn by_client_id(
        &self,
        user_id: Uuid,
        client_device_id: &str,
    ) -> Result<Option<remote_devices::Model>, sea_orm::DbErr> {
        remote_devices::Entity::find()
            .filter(remote_devices::Column::UserId.eq(DbUuid(user_id)))
            .filter(remote_devices::Column::ClientDeviceId.eq(client_device_id))
            .one(self.db.conn())
            .await
    }
}

/// `login_changeset/2`'s checks on one field: present, and within `max`
/// characters.
fn required<'a>(field: &str, value: Option<&'a str>, max: usize) -> Result<&'a str, String> {
    match value {
        None | Some("") => Err(format!("{field} can't be blank")),
        Some(v) if v.chars().count() > max => {
            Err(format!("{field} should be at most {max} character(s)"))
        }
        Some(v) => Ok(v),
    }
}

/// A device token nobody will ever hold (`generate_login_device_token/0`):
/// 32 random bytes, unpadded base64.
fn unusable_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    STANDARD_NO_PAD.encode(bytes)
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("hashing task failed: {e}"))
}

#[async_trait]
impl DeviceDirectory for Directory {
    /// `find_or_create_login_device/1`: the user's row for this
    /// `client_device_id`, else a new one whose token hash nobody holds the
    /// preimage of. A concurrent first login that loses the insert race
    /// returns the winner's row. A revoked row is not reused (Elixir reuses
    /// it, and serves its tokens): it gives up its `client_device_id` and
    /// stays revoked, so a new sign-in works while every token issued to the
    /// revoked device stays refused.
    async fn login_device(
        &self,
        user_id: Uuid,
        client_device_id: Option<&str>,
        name: Option<&str>,
        platform: Option<&str>,
    ) -> Result<Uuid, String> {
        let client_device_id = required("client_device_id", client_device_id, 255)?;
        let name = required("device_name", name, 100)?;
        let platform = required("platform", platform, 50)?;
        if let Some(device) = self
            .by_client_id(user_id, client_device_id)
            .await
            .map_err(|e| e.to_string())?
        {
            if device.revoked_at.is_none() {
                return Ok(device.id.0);
            }
            remote_devices::Entity::update_many()
                .col_expr(
                    remote_devices::Column::ClientDeviceId,
                    Expr::value(None::<String>),
                )
                .filter(remote_devices::Column::Id.eq(device.id))
                .exec(self.db.conn())
                .await
                .map_err(|e| e.to_string())?;
        }
        let token = unusable_token();
        let token_hash = blocking(move || api_key::hash(&token)).await?;
        let now = UtcSeconds::new(self.clock.now());
        let id = Uuid::new_v4();
        let inserted = remote_devices::ActiveModel {
            id: Set(DbUuid(id)),
            device_name: Set(name.to_owned()),
            platform: Set(platform.to_owned()),
            token_hash: Set(token_hash),
            last_seen_at: Set(None),
            revoked_at: Set(None),
            user_id: Set(DbUuid(user_id)),
            inserted_at: Set(now),
            updated_at: Set(now),
            node_id: Set(None),
            client_device_id: Set(Some(client_device_id.to_owned())),
        }
        .insert(self.db.conn())
        .await;
        match inserted {
            Ok(device) => Ok(device.id.0),
            Err(error) if matches!(error.sql_err(), Some(SqlErr::UniqueConstraintViolation(_))) => {
                self.by_client_id(user_id, client_device_id)
                    .await
                    .map_err(|e| e.to_string())?
                    .map(|d| d.id.0)
                    .ok_or_else(|| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        }
    }

    async fn device_active(&self, device_id: Uuid) -> Result<bool, String> {
        let device = remote_devices::Entity::find_by_id(DbUuid(device_id))
            .one(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        Ok(device.is_some_and(|d| d.revoked_at.is_none()))
    }

    async fn device_status(&self, device_id: Uuid, user_id: Uuid) -> Result<DeviceStatus, String> {
        let device = remote_devices::Entity::find_by_id(DbUuid(device_id))
            .filter(remote_devices::Column::UserId.eq(DbUuid(user_id)))
            .one(self.db.conn())
            .await
            .map_err(|e| e.to_string())?;
        Ok(match device {
            None => DeviceStatus::NotFound,
            Some(d) if d.revoked_at.is_some() => DeviceStatus::Revoked,
            Some(_) => DeviceStatus::Active,
        })
    }

    /// `verify_device_token/1`: Argon2 against every non-revoked paired
    /// device. A value that is no device token, and the rows of password
    /// sign-ins (whose token nobody holds), cost no hashing.
    async fn verify_device_token(&self, token: &str) -> Result<Option<(Uuid, Uuid)>, String> {
        if !STANDARD_NO_PAD.decode(token).is_ok_and(|t| t.len() == 32) {
            return Ok(None);
        }
        let devices: Vec<(Uuid, Uuid, String)> = remote_devices::Entity::find()
            .filter(remote_devices::Column::RevokedAt.is_null())
            .filter(remote_devices::Column::ClientDeviceId.is_null())
            .all(self.db.conn())
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|d| (d.id.0, d.user_id.0, d.token_hash))
            .collect();
        let token = token.to_owned();
        blocking(move || {
            devices
                .into_iter()
                .find(|(_, _, hash)| api_key::verify(&token, hash))
                .map(|(id, user, _)| (id, user))
        })
        .await
    }

    /// `touch_device_from_claims/1`: at most one write per device per
    /// window, gated in memory first, then one conditional `UPDATE` that
    /// skips a row seen within the window. A failed write is logged.
    async fn touch(&self, device_id: Uuid) {
        let now = self.clock.now();
        if !self.claim(device_id, now) {
            return;
        }
        let now = UtcSeconds::new(now);
        let threshold = UtcSeconds::new(now.get() - TOUCH_THROTTLE);
        let written = remote_devices::Entity::update_many()
            .col_expr(remote_devices::Column::LastSeenAt, Expr::value(now))
            .col_expr(remote_devices::Column::UpdatedAt, Expr::value(now))
            .filter(remote_devices::Column::Id.eq(DbUuid(device_id)))
            .filter(
                Condition::any()
                    .add(remote_devices::Column::LastSeenAt.is_null())
                    .add(remote_devices::Column::LastSeenAt.lt(threshold)),
            )
            .exec(self.db.conn())
            .await;
        if let Err(error) = written {
            tracing::debug!("Device liveness write skipped: {error}");
        }
    }

    fn remote_access_enabled(&self) -> bool {
        self.remote.enabled()
    }
}

/// [`InstanceIdentity`] from the config row, without creating one.
pub struct Identity(pub Arc<RemoteAccess>);

#[async_trait]
impl InstanceIdentity for Identity {
    async fn instance_id(&self) -> Option<String> {
        match self.0.existing_config().await {
            Ok(config) => config.map(|c| c.instance_id),
            Err(error) => {
                tracing::warn!("Could not read the remote access config: {error}");
                None
            }
        }
    }
}
