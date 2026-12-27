//! The player's sign-in and token refreshes (`AuthResolver`,
//! `RemoteAccessResolver.refresh_*`): the same password check, rate-limit
//! buckets and second factor as `POST /session`, but the result is a
//! device-scoped access token. A child of `authn` for its limiter and issuer.

use std::net::IpAddr;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{
    ARGON2_PERMITS, AccountsAuthenticator, KEY_MAX, KEY_WINDOW, LOGIN_IP_MAX, LOGIN_USERNAME_MAX,
    LOGIN_WINDOW, PENDING_TTL, username_bucket,
};
use crate::AccountsError;
use crate::crypto::jwt::{ACCESS_TTL, JwtError};
use crate::crypto::totp::{self, Code};
use crate::entities::users;
use crate::hooks::DeviceStatus;
use crate::media_token::{ALL_PERMISSIONS, MEDIA_ACCESS};
use crate::users::verify_password;

/// `typ` of the challenge `login` hands out when a second factor is due.
pub(crate) const TOTP_CHALLENGE: &str = "totp_challenge";

const PASSKEY_ONLY: &str =
    "This account signs in with a passkey. Add TOTP on your profile to sign in from the player.";

/// The device a player signs in from (`LoginInput`).
#[derive(Debug, Clone)]
pub(crate) struct LoginDevice {
    pub client_device_id: String,
    pub name: String,
    pub platform: String,
}

/// A step of the player's sign-in that succeeded.
pub(crate) enum PlayerSignIn {
    Token {
        user: Box<users::Model>,
        token: String,
        expires_in: i64,
    },
    /// A second factor is due: the challenge `verifyTotp` redeems.
    TotpRequired { challenge: String },
}

impl std::fmt::Debug for PlayerSignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Token { .. } => "PlayerSignIn::Token(<redacted>)",
            Self::TotpRequired { .. } => "PlayerSignIn::TotpRequired(<redacted>)",
        })
    }
}

/// A refreshed access token.
#[derive(Debug)]
pub(crate) struct RefreshedAccess {
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

/// A refreshed media token.
#[derive(Debug)]
pub(crate) struct RefreshedMedia {
    pub token: String,
    pub expires_at: DateTime<Utc>,
    pub permissions: Vec<String>,
}

/// Why a player auth step failed; `Display` is the GraphQL error text.
#[derive(Debug, thiserror::Error)]
pub(crate) enum PlayerAuthError {
    #[error("Local authentication is disabled")]
    LocalDisabled,
    #[error("Too many login attempts. Please try again later.")]
    RateLimited,
    #[error("Invalid username or password")]
    InvalidCredentials,
    #[error("{PASSKEY_ONLY}")]
    PasskeyOnly,
    #[error("Sign-in expired, please try again")]
    SignInExpired,
    #[error("Invalid code")]
    InvalidCode,
    #[error("Failed to register this device")]
    DeviceRegistration,
    #[error("Too many refresh attempts, try again later")]
    RefreshRateLimited,
    #[error("Invalid or revoked device token")]
    InvalidDeviceToken,
    #[error("Failed to refresh access token")]
    RefreshFailed,
    #[error("Token has expired")]
    TokenExpired,
    #[error("Invalid token")]
    InvalidToken,
    #[error("Device not found")]
    DeviceNotFound,
    #[error("Device has been revoked")]
    DeviceRevoked,
    #[error("Failed to refresh token: :invalid_claims")]
    InvalidClaims,
    #[error("Internal server error")]
    Internal,
}

impl From<AccountsError> for PlayerAuthError {
    fn from(error: AccountsError) -> Self {
        tracing::error!(%error, "player sign-in failed");
        Self::Internal
    }
}

/// `login_ip:<ip>`; callers with no address (p2p) share `unknown`, as
/// Elixir's `Map.get(context, :remote_ip, "unknown")`.
fn caller_bucket(ip: Option<IpAddr>) -> String {
    ip.map_or_else(
        || "login_ip:unknown".to_owned(),
        |ip| format!("login_ip:{ip}"),
    )
}

impl AccountsAuthenticator {
    /// `AuthResolver.login/3`: a username or email and password (username
    /// first, then email; the web session login accepts only a username). A
    /// correct password signs in (device row and token) unless TOTP is on,
    /// which answers with a challenge; passkey-only accounts are refused.
    pub(crate) async fn player_login(
        &self,
        ip: Option<IpAddr>,
        login: &str,
        password: &str,
        device: LoginDevice,
    ) -> Result<PlayerSignIn, PlayerAuthError> {
        if !self.local_enabled() {
            return Err(PlayerAuthError::LocalDisabled);
        }
        let (ip_key, user_key) = (caller_bucket(ip), username_bucket(login));
        if !self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(PlayerAuthError::RateLimited);
        }
        let user = self.accounts.find_login_user(login).await?;
        let hash = user.as_ref().and_then(|u| u.password_hash.clone());
        let verified = verify_password(password.to_owned(), hash).await;
        let user = match user {
            Some(user) if verified => user,
            // The attempt was already counted.
            _ => return Err(PlayerAuthError::InvalidCredentials),
        };
        if user.totp_enabled_at.is_some() {
            // A correct password records nothing (the code step has the
            // whole budget).
            self.limiter.release(&ip_key, LOGIN_WINDOW);
            self.limiter.release(&user_key, LOGIN_WINDOW);
            return Ok(PlayerSignIn::TotpRequired {
                challenge: self.totp_challenge(&user, login, &device),
            });
        }
        if self.accounts.passkey_count(user.id.0).await? > 0 {
            self.limiter.release(&ip_key, LOGIN_WINDOW);
            self.limiter.release(&user_key, LOGIN_WINDOW);
            return Err(PlayerAuthError::PasskeyOnly);
        }
        self.finish_player_login(user, &ip_key, &user_key, &device)
            .await
    }

    /// `AuthResolver.verify_totp/3`: redeems a challenge with a TOTP or
    /// recovery code.
    pub(crate) async fn player_verify_totp(
        &self,
        ip: Option<IpAddr>,
        challenge: &str,
        code: &str,
    ) -> Result<PlayerSignIn, PlayerAuthError> {
        if !self.local_enabled() {
            return Err(PlayerAuthError::LocalDisabled);
        }
        let claims = self
            .issuer
            .verify_typed(challenge, TOTP_CHALLENGE, self.now())
            .map_err(|_: JwtError| PlayerAuthError::SignInExpired)?;
        let user = match Uuid::parse_str(&claims.sub) {
            Ok(id) => self.accounts.user_row(id).await?,
            Err(_) => None,
        };
        let user = user
            .filter(|u| u.totp_enabled_at.is_some())
            .ok_or(PlayerAuthError::SignInExpired)?;
        let text = |key: &str| {
            claims
                .extra
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let login_name = text("login_name");
        let device = LoginDevice {
            client_device_id: text("device_id"),
            name: text("device_name"),
            platform: text("platform"),
        };

        // Reserved before the code is checked, so parallel guesses all count.
        let (ip_key, user_key) = (caller_bucket(ip), username_bucket(&login_name));
        if !self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(PlayerAuthError::RateLimited);
        }
        let accepted = match totp::normalize(code) {
            Code::Recovery(code) => self.accounts.redeem_recovery_code(user.id.0, code).await?,
            Code::Totp(code) => self.check_totp(&user, &code).await?,
            Code::Invalid => false,
        };
        if !accepted {
            return Err(PlayerAuthError::InvalidCode);
        }
        self.finish_player_login(user, &ip_key, &user_key, &device)
            .await
    }

    /// The challenge: the user, the name as typed (its rate-limit bucket)
    /// and the device fields, signed for 300 s. Its format is ours.
    fn totp_challenge(&self, user: &users::Model, login: &str, device: &LoginDevice) -> String {
        let mut extra = Map::new();
        for (key, value) in [
            ("login_name", login),
            ("device_id", &device.client_device_id),
            ("device_name", &device.name),
            ("platform", &device.platform),
        ] {
            extra.insert(key.to_owned(), Value::from(value));
        }
        self.issuer
            .issue_typed(TOTP_CHALLENGE, user.id.0, extra, PENDING_TTL, self.now())
            .0
    }

    async fn finish_player_login(
        &self,
        user: users::Model,
        ip_key: &str,
        user_key: &str,
        device: &LoginDevice,
    ) -> Result<PlayerSignIn, PlayerAuthError> {
        self.limiter.reset(ip_key);
        self.limiter.reset(user_key);
        self.accounts.record_login(user.id.0).await?;
        // With no `DeviceDirectory` the token has no `device_id`.
        let device_id = match self.devices() {
            Some(devices) => Some(
                devices
                    .login_device(
                        user.id.0,
                        Some(&device.client_device_id),
                        Some(&device.name),
                        Some(&device.platform),
                    )
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "could not register the player's device");
                        PlayerAuthError::DeviceRegistration
                    })?,
            ),
            None => None,
        };
        let (token, expires_at) = self.accounts.issue_access_token(user.id.0, device_id);
        Ok(PlayerSignIn::Token {
            user: Box::new(user),
            token,
            expires_in: (expires_at - self.now())
                .num_seconds()
                .max(0)
                .min(ACCESS_TTL.num_seconds()),
        })
    }

    /// `RemoteAccessResolver.refresh_access_token/3`: a device token for a
    /// fresh access token. Failures count against the caller's bucket
    /// (`ApiKeyRateLimiter` limits); successes never do.
    pub(crate) async fn refresh_access_token(
        &self,
        ip: Option<IpAddr>,
        device_token: &str,
    ) -> Result<RefreshedAccess, PlayerAuthError> {
        let bucket = ip.map_or_else(
            || "refresh_access_token:p2p".to_owned(),
            |ip| format!("refresh_access_token:{ip}"),
        );
        if !self.limiter.check(&bucket, KEY_MAX, KEY_WINDOW) {
            return Err(PlayerAuthError::RefreshRateLimited);
        }
        // Each check runs Argon2 (64 MiB) for every paired device, for a
        // caller nobody knows yet: bounded with the API keys' checks, and the
        // bucket is read again after the wait, so a burst sent before its
        // first failure was counted does not get past the limit.
        let Ok(permit) = ARGON2_PERMITS.acquire().await else {
            return Err(PlayerAuthError::RefreshFailed);
        };
        if !self.limiter.check(&bucket, KEY_MAX, KEY_WINDOW) {
            return Err(PlayerAuthError::RefreshRateLimited);
        }
        // In its own task: a caller that goes away cannot stop the hashing,
        // so it must not free the permit or skip the failure either.
        let (devices, limiter) = (self.devices().cloned(), self.limiter.clone());
        let token = device_token.to_owned();
        let check = tokio::spawn(async move {
            let _permit = permit;
            let verified = match devices {
                Some(devices) => devices.verify_device_token(&token).await,
                None => Ok(None),
            };
            if !matches!(verified, Ok(Some(_))) {
                limiter.record_failure(&bucket, KEY_WINDOW);
            }
            verified
        });
        match check.await.unwrap_or_else(|e| Err(e.to_string())) {
            Ok(Some((device_id, user_id))) => {
                let (token, expires_at) =
                    self.accounts.issue_access_token(user_id, Some(device_id));
                if let Some(devices) = self.devices() {
                    devices.touch(device_id).await;
                }
                Ok(RefreshedAccess { token, expires_at })
            }
            Ok(None) => Err(PlayerAuthError::InvalidDeviceToken),
            Err(error) => {
                tracing::warn!(%error, "failed to refresh an access token");
                Err(PlayerAuthError::RefreshFailed)
            }
        }
    }

    /// `MediaToken.refresh_token/1`: a new token with the old one's
    /// permissions, if its device still exists and is not revoked.
    pub(crate) async fn refresh_media_token(
        &self,
        token: &str,
    ) -> Result<RefreshedMedia, PlayerAuthError> {
        let claims = self
            .issuer
            .verify_typed(token, MEDIA_ACCESS, self.now())
            .map_err(|e| match e {
                JwtError::Expired => PlayerAuthError::TokenExpired,
                JwtError::Invalid => PlayerAuthError::InvalidToken,
            })?;
        let device_id = Uuid::parse_str(&claims.sub).map_err(|_| PlayerAuthError::InvalidToken)?;
        let user_id = claims
            .user_id
            .as_deref()
            .ok_or(PlayerAuthError::InvalidClaims)?;
        let user_id = Uuid::parse_str(user_id).map_err(|_| PlayerAuthError::DeviceNotFound)?;
        let devices = self.devices().ok_or(PlayerAuthError::DeviceNotFound)?;
        match devices.device_status(device_id, user_id).await {
            Ok(DeviceStatus::Active) => {}
            Ok(DeviceStatus::Revoked) => return Err(PlayerAuthError::DeviceRevoked),
            Ok(DeviceStatus::NotFound) => return Err(PlayerAuthError::DeviceNotFound),
            Err(error) => {
                tracing::error!(%error, "could not check a media token's device");
                return Err(PlayerAuthError::Internal);
            }
        }
        let permissions = claims
            .permissions
            .unwrap_or_else(|| ALL_PERMISSIONS.map(str::to_owned).to_vec());
        let granted: Vec<&str> = permissions.iter().map(String::as_str).collect();
        let (token, expires_at) = self
            .accounts
            .issue_media_token(device_id, user_id, &granted);
        Ok(RefreshedMedia {
            token,
            expires_at,
            permissions,
        })
    }
}
