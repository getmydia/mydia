//! Device tokens issued to players: the access token a paired or signed-in
//! device holds (`device_id` claim), and the media token
//! (`Mydia.RemoteAccess.MediaToken`) that authenticates stream and download
//! URLs. Verification ports `MydiaWeb.Plugs.MediaAuth` and
//! `MediaToken.verify_token/1`.

use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal};
use mydia_http::media_auth::MediaAuthFailure;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::Accounts;
use crate::authn::AccountsAuthenticator;
use crate::crypto::jwt::{ACCESS, ACCESS_TTL, Issuer, JwtError};
use crate::hooks::DeviceStatus;

/// The `typ` of a media token.
pub const MEDIA_ACCESS: &str = "media_access";
/// `@default_ttl {24, :hours}`.
pub const MEDIA_TTL: TimeDelta = TimeDelta::hours(24);
/// `@all_permissions`, the default grant.
pub const ALL_PERMISSIONS: [&str; 3] = ["stream", "download", "thumbnails"];

impl Accounts {
    #[expect(
        clippy::expect_used,
        reason = "only the Accounts in Services signs tokens; it always has the issuer"
    )]
    fn issuer(&self) -> &Issuer {
        self.issuer
            .as_deref()
            .expect("token issuing needs the Accounts registered in Services")
    }

    /// A 30-day access token for `user_id`, with the `device_id` claim when
    /// the caller is a paired device (`AuthResolver.issue_login_token/2`,
    /// `Pairing`). Returns the token and its expiry.
    ///
    /// # Panics
    ///
    /// On an `Accounts` built with [`Accounts::new`]: take the one
    /// registered in `Services`, which signs with `server.guardian_secret_key`.
    pub fn issue_access_token(
        &self,
        user_id: Uuid,
        device_id: Option<Uuid>,
    ) -> (String, DateTime<Utc>) {
        let mut extra = Map::new();
        if let Some(device_id) = device_id {
            extra.insert(
                "device_id".to_owned(),
                Value::from(device_id.hyphenated().to_string()),
            );
        }
        self.issuer()
            .issue_typed(ACCESS, user_id, extra, ACCESS_TTL, self.clock.now())
    }

    /// A 24-hour media token for a device of `user_id`
    /// (`MediaToken.create_token/2`): `sub` is the device, with `user_id`
    /// and `permissions` claims. Returns the token and its expiry.
    ///
    /// # Panics
    ///
    /// As [`Accounts::issue_access_token`].
    pub fn issue_media_token(
        &self,
        device_id: Uuid,
        user_id: Uuid,
        permissions: &[&str],
    ) -> (String, DateTime<Utc>) {
        let mut extra = Map::new();
        extra.insert(
            "user_id".to_owned(),
            Value::from(user_id.hyphenated().to_string()),
        );
        extra.insert("permissions".to_owned(), Value::from(permissions.to_vec()));
        self.issuer()
            .issue_typed(MEDIA_ACCESS, device_id, extra, MEDIA_TTL, self.clock.now())
    }
}

impl AccountsAuthenticator {
    /// `MediaAuth.authenticate_with_media_token/3`, in Elixir's order:
    /// remote access must be on (before the token is read), then the token
    /// must verify, then the user's device must exist (401 `Invalid
    /// device`, also when the user is gone) and not be revoked (403), then
    /// it must carry `permission`. A valid request touches the
    /// device.
    pub(crate) async fn verify_media_token(
        &self,
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        let devices = self
            .devices()
            .filter(|d| d.remote_access_enabled())
            .ok_or(MediaAuthFailure::RemoteAccessDisabled)?;
        let claims = self
            .issuer()
            .verify_typed(token, MEDIA_ACCESS, self.accounts().clock.now())
            .map_err(|e| match e {
                JwtError::Expired => MediaAuthFailure::Expired,
                JwtError::Invalid => MediaAuthFailure::Invalid,
            })?;
        let device_id = Uuid::parse_str(&claims.sub).map_err(|_| MediaAuthFailure::Invalid)?;
        let user_id = claims
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or(MediaAuthFailure::Invalid)?;
        match devices.device_status(device_id, user_id).await {
            Ok(DeviceStatus::Active) => {}
            Ok(DeviceStatus::Revoked) => return Err(MediaAuthFailure::DeviceRevoked),
            Ok(DeviceStatus::NotFound) => return Err(MediaAuthFailure::InvalidDevice),
            Err(error) => {
                tracing::error!(%error, "could not check a media token's device");
                return Err(MediaAuthFailure::Internal);
            }
        }
        // A device's user cannot be missing (`remote_devices.user_id` is
        // `ON DELETE CASCADE`); if it is, the device is as good as gone.
        let principal = self
            .principal(user_id, AuthMethod::MediaToken)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not load a media token's user");
                MediaAuthFailure::Internal
            })?
            .ok_or(MediaAuthFailure::InvalidDevice)?;
        let granted = claims
            .permissions
            .iter()
            .flatten()
            .any(|p| p == permission.as_str());
        if !granted {
            return Err(MediaAuthFailure::InsufficientPermissions);
        }
        devices.touch(device_id).await;
        Ok(principal.with_device(Some(device_id)))
    }
}
