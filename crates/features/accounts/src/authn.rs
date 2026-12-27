//! Authentication: the kernel [`Authenticator`] (session cookie, bearer JWT,
//! API key, calendar feed token, media token in `media_token.rs`) and the sign-in flow (password, then an
//! optional second factor). Ports `MydiaWeb.SessionController`'s logic,
//! `Mydia.Accounts` (login rate limits, `verify_second_factor`,
//! `verify_api_key`), `MydiaWeb.Plugs.ApiAuth` and Guardian's
//! `resource_from_claims`.
//!
//! Rate limits are in-memory fixed windows ([`RateLimiter`]) counting
//! failures, with Elixir's buckets and limits:
//!
//! - password sign-in: `login_ip:<ip>` 50 and `login_username:<name>` 10 per
//!   900 s, IP checked first; a success resets both;
//! - second factor: the same two buckets, reserved (counted) before the code
//!   is checked (`reserve_second_factor_attempt/2`), keyed on the account's
//!   username;
//! - API keys: `api_key_ip:<ip>` 10 per 3600 s;
//! - calendar feed tokens: `calendar_feed_ip:<ip>` 10 per 3600 s.

use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, ServerConfig};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::error::{Classify, ErrorKind};
use mydia_core::time_zone;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::ProvideCtx;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials, LibraryKey};
use mydia_http::media_auth::MediaAuthFailure;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::crypto::jwt::{Issuer, JwtError};
use crate::crypto::limiter::RateLimiter;
use crate::crypto::totp::{self, Code};
use crate::crypto::{api_key, password};
use crate::entities::{api_keys, user_recovery_codes, users};
use crate::hooks::{DeviceDirectory, DeviceStatus};
use crate::oidc::{OidcService, OidcTransport};
use crate::settings;
use crate::users::{role_of, verify_password};
use crate::webauthn::Challenge;
use crate::{Accounts, AccountsError};

pub(crate) mod player;

/// `typ` of the short token that carries a password-verified sign-in to its
/// second factor.
pub(crate) const PENDING_TOTP: &str = "pending_totp";
/// `@pending_totp_ttl_seconds` in `MydiaWeb.SessionController`.
pub(crate) const PENDING_TTL: TimeDelta = TimeDelta::seconds(300);

const LOGIN_WINDOW: Duration = Duration::from_mins(15);
const LOGIN_IP_MAX: u32 = 50;
const LOGIN_USERNAME_MAX: u32 = 10;
/// `ApiKeyRateLimiter` defaults, used for API keys and calendar feed tokens.
const KEY_WINDOW: Duration = Duration::from_hours(1);
const KEY_MAX: u32 = 10;
/// Argon2 API-key verifications allowed to run at once, process-wide. A
/// production verification uses 64 MiB (m=65536), so this bounds the memory
/// a burst of API-key requests can take to about 256 MiB.
const ARGON2_CONCURRENCY: usize = 4;
pub(crate) static ARGON2_PERMITS: tokio::sync::Semaphore =
    tokio::sync::Semaphore::const_new(ARGON2_CONCURRENCY);
/// Device-token refreshes verified at once. Apart from [`ARGON2_PERMITS`]:
/// anyone may send one, and a burst must not hold up API-key clients.
pub(crate) static REFRESH_PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Longest username bucket key kept verbatim; longer ones are hashed so an
/// attacker cannot grow the limiter with huge keys.
const MAX_KEY_CHARS: usize = 64;

/// The `login_username:` bucket for a name as typed: trimmed and lowercased
/// (so case and padding do not open fresh buckets; Elixir keys on the raw
/// string), and replaced by its SHA-256 when longer than 64 characters.
pub(crate) fn username_bucket(name: &str) -> String {
    let normalized = name.trim().to_lowercase();
    if normalized.chars().count() <= MAX_KEY_CHARS {
        format!("login_username:{normalized}")
    } else {
        let hex = crate::feed::sha256_hex(&normalized);
        format!("login_username:#{hex}")
    }
}

fn ip_bucket(ip: IpAddr) -> String {
    format!("login_ip:{ip}")
}

/// `PasskeyController.rate_limit_key/1`: the credential the client claims to
/// hold, capped at 128 characters.
fn passkey_rate_key(payload: &Value) -> String {
    match payload.get("id").and_then(Value::as_str) {
        Some(id) => format!("passkey:{}", id.chars().take(128).collect::<String>()),
        None => "passkey:unknown".to_owned(),
    }
}

/// Why a sign-in step failed. Each maps to one HTTP error in `api`.
#[derive(Debug, thiserror::Error)]
pub(crate) enum LoginError {
    #[error("Local authentication is disabled")]
    LocalDisabled,
    #[error("Too many login attempts. Please try again later.")]
    RateLimited,
    #[error("Invalid username or password")]
    InvalidCredentials,
    #[error("Sign-in expired, please try again")]
    SignInExpired,
    #[error("Invalid code")]
    InvalidCode,
    #[error("Passkey not recognised")]
    InvalidPasskey,
    #[error(transparent)]
    Accounts(#[from] AccountsError),
}

impl LoginError {
    /// The machine-readable code (`error.code`, and `?error=` on redirects).
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::LocalDisabled => "local_auth_disabled",
            Self::RateLimited => "rate_limited",
            Self::InvalidCredentials => "invalid_credentials",
            Self::SignInExpired => "sign_in_expired",
            Self::InvalidCode => "invalid_code",
            Self::InvalidPasskey => "invalid_passkey",
            Self::Accounts(_) => "internal",
        }
    }
}

impl Classify for LoginError {
    /// `RateLimited` has no 429 kind in `ErrorKind`; it is classed as
    /// `Unavailable` (retry later), and the HTTP layer answers it with 429.
    fn kind(&self) -> ErrorKind {
        match self {
            Self::LocalDisabled => ErrorKind::Forbidden,
            Self::RateLimited => ErrorKind::Unavailable,
            Self::InvalidCredentials
            | Self::SignInExpired
            | Self::InvalidCode
            | Self::InvalidPasskey => ErrorKind::Unauthorized,
            Self::Accounts(err) => err.kind(),
        }
    }
}

/// The result of a correct password. `Debug` hides the tokens.
pub(crate) enum LoginOutcome {
    /// Signed in: a session token for `user_id`.
    SignedIn { user_id: Uuid, token: String },
    /// A second factor is required: the `pending_totp` token.
    SecondFactor { pending: String },
}

impl std::fmt::Debug for LoginOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignedIn { user_id, .. } => f
                .debug_struct("SignedIn")
                .field("user_id", user_id)
                .field("token", &"<redacted>")
                .finish(),
            Self::SecondFactor { .. } => f
                .debug_struct("SecondFactor")
                .field("pending", &"<redacted>")
                .finish(),
        }
    }
}

/// The `accounts` authenticator and sign-in service. Registered in
/// `Services` as `Arc<dyn Authenticator>` and as itself (for this crate's
/// handlers).
pub(crate) struct AccountsAuthenticator {
    accounts: Accounts,
    issuer: Issuer,
    secret_key_base: Option<String>,
    limiter: Arc<RateLimiter>,
    config: ConfigHandle,
    oidc: OidcService,
    /// The instance zone (`TZ`), read once at boot like Elixir.
    instance_zone: String,
    /// The `DeviceDirectory` hook, looked up once every service is provided
    /// (`Feature::start`); unset means none is registered.
    devices: OnceLock<Arc<dyn DeviceDirectory>>,
}

impl std::fmt::Debug for AccountsAuthenticator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountsAuthenticator")
            .finish_non_exhaustive()
    }
}

impl AccountsAuthenticator {
    /// Reads `server.guardian_secret_key` (used as its raw, untrimmed bytes,
    /// like Guardian) and `server.secret_key_base` from the config.
    pub(crate) fn new(ctx: &ProvideCtx) -> Result<Self, String> {
        let server = ctx
            .config
            .current()
            .section::<ServerConfig>()
            .map_err(|e| e.to_string())?;
        let secret = server
            .guardian_secret_key
            .filter(|s| !s.is_empty())
            .ok_or("`server.guardian_secret_key` is not set")?;
        let issuer = Issuer::new(secret.as_bytes());
        Ok(Self {
            accounts: Accounts::new(ctx.db.clone(), ctx.clock.clone(), ctx.events.clone())
                .with_issuer(issuer.clone()),
            issuer,
            secret_key_base: server.secret_key_base,
            limiter: Arc::new(RateLimiter::new(ctx.clock.clone())),
            config: ctx.config.clone(),
            oidc: OidcService::new(ctx.config.clone()),
            instance_zone: ctx.config.current().instance_time_zone(),
            devices: OnceLock::new(),
        })
    }

    /// The service, signing tokens with this authenticator's issuer.
    pub(crate) fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// `server.secret_key_base`, used to encrypt TOTP secrets.
    pub(crate) fn secret_key_base(&self) -> Option<&str> {
        self.secret_key_base.as_deref()
    }

    /// The current time from the injected clock.
    pub(crate) fn now(&self) -> DateTime<Utc> {
        self.accounts.clock.now()
    }

    /// The OIDC client for this server.
    pub(crate) fn oidc(&self) -> &OidcService {
        &self.oidc
    }

    /// Installs the OIDC HTTP transport hook found in `Services`, if any.
    pub(crate) fn set_oidc_transport(&self, transport: Option<Arc<dyn OidcTransport>>) {
        if let Some(transport) = transport {
            self.oidc.set_transport(transport);
        }
    }

    pub(crate) fn issuer(&self) -> &Issuer {
        &self.issuer
    }

    /// Installs the `DeviceDirectory` hook found in `Services`, if any.
    /// Only the first call has an effect.
    pub(crate) fn set_devices(&self, devices: Option<Arc<dyn DeviceDirectory>>) {
        if let Some(devices) = devices {
            let _ = self.devices.set(devices);
        }
    }

    /// The `DeviceDirectory` hook; `None` when no slice registered one.
    pub(crate) fn devices(&self) -> Option<&Arc<dyn DeviceDirectory>> {
        self.devices.get()
    }

    /// Starts the limiter's periodic sweep.
    pub(crate) fn spawn_sweeper(&self) {
        self.limiter.spawn_sweeper();
    }

    /// Reserves a profile-page password/second-factor attempt
    /// (`ProfileLive.SecondFactorThrottle`): the account's own `profile:<id>`
    /// bucket and its username bucket, under the login limits.
    pub(crate) fn reserve_profile_attempt(&self, user_id: Uuid, username: Option<&str>) -> bool {
        let ip_key = format!("login_ip:profile:{user_id}");
        let id = user_id.to_string();
        let name = username.unwrap_or(&id);
        let user_key = username_bucket(name);
        self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            && self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
    }

    /// Clears both profile-attempt buckets after a successful action.
    pub(crate) fn reset_profile_attempt(&self, user_id: Uuid, username: Option<&str>) {
        let id = user_id.to_string();
        let name = username.unwrap_or(&id);
        self.limiter.reset(&format!("login_ip:profile:{user_id}"));
        self.limiter.reset(&username_bucket(name));
    }

    /// `PasskeyController.login/2`: passwordless passkey sign-in. The
    /// limiter's username slot is keyed on the credential id as claimed.
    pub(crate) async fn passkey_login(
        &self,
        ip: IpAddr,
        challenge: &Challenge,
        payload: &Value,
    ) -> Result<(Uuid, String), LoginError> {
        let rate_key = passkey_rate_key(payload);
        let ip_key = ip_bucket(ip);
        let user_key = username_bucket(&rate_key);
        if !self.limiter.check(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .check(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(LoginError::RateLimited);
        }
        match self.accounts.authenticate_passkey(challenge, payload).await {
            Ok(user_id) => {
                self.limiter.reset(&ip_key);
                self.limiter.reset(&user_key);
                self.accounts.record_login(user_id).await?;
                Ok((user_id, self.issue_session(user_id)))
            }
            Err(AccountsError::Invalid { .. }) => {
                self.limiter.record_failure(&ip_key, LOGIN_WINDOW);
                self.limiter.record_failure(&user_key, LOGIN_WINDOW);
                Err(LoginError::InvalidPasskey)
            }
            Err(error) => Err(LoginError::Accounts(error)),
        }
    }

    /// The account behind a valid pending sign-in cookie
    /// (`SessionController.pending_totp_user/1`).
    pub(crate) async fn pending_second_factor_user(
        &self,
        pending: Option<&str>,
    ) -> Result<users::Model, LoginError> {
        let user_id = pending
            .and_then(|t| self.issuer.verify_typed(t, PENDING_TOTP, self.now()).ok())
            .and_then(|c| Uuid::parse_str(&c.sub).ok())
            .ok_or(LoginError::SignInExpired)?;
        let user = self
            .accounts
            .user_row(user_id)
            .await?
            .ok_or(LoginError::SignInExpired)?;
        if !self.accounts.has_second_factor(&user).await? {
            return Err(LoginError::SignInExpired);
        }
        Ok(user)
    }

    /// `SessionController.totp_passkey/2`: completes a pending password
    /// sign-in with one of the user's passkeys, under the same throttle as a
    /// TOTP code (reserved before the check).
    pub(crate) async fn passkey_second_factor(
        &self,
        ip: IpAddr,
        pending: Option<&str>,
        challenge: &Challenge,
        payload: &Value,
    ) -> Result<(Uuid, String), LoginError> {
        let user = self.pending_second_factor_user(pending).await?;
        let user_id = user.id.0;
        let ip_key = ip_bucket(ip);
        let user_key = username_bucket(user.username.as_deref().unwrap_or(&user_id.to_string()));
        if !self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(LoginError::RateLimited);
        }
        match self
            .accounts
            .verify_passkey_second_factor(user_id, challenge, payload)
            .await
        {
            Ok(()) => {
                self.limiter.reset(&ip_key);
                self.limiter.reset(&user_key);
                self.accounts.record_login(user_id).await?;
                Ok((user_id, self.issue_session(user_id)))
            }
            Err(AccountsError::Invalid { .. }) => Err(LoginError::InvalidPasskey),
            Err(error) => Err(LoginError::Accounts(error)),
        }
    }

    /// `ui.default_locale` (the instance's interface language), else `en`.
    pub(crate) fn default_locale(&self) -> String {
        self.config
            .current()
            .typed(&mydia_settings::DEFAULT_LOCALE)
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "en".to_owned())
    }

    /// `auth.local_enabled`, read from the current config on every call.
    pub(crate) fn local_enabled(&self) -> bool {
        self.config.current().typed(&settings::LOCAL_ENABLED) == Some(Value::Bool(true))
    }

    /// A 30-day session (access) token for `user_id`.
    pub(crate) fn issue_session(&self, user_id: Uuid) -> String {
        self.issuer.issue(user_id, Map::new(), self.now()).0
    }

    /// The user of a valid access token, if that user still exists
    /// (`AuthController.auto_login/2`).
    pub(crate) async fn access_token_user(
        &self,
        token: &str,
    ) -> Result<Option<Uuid>, AccountsError> {
        let Some(user_id) = self
            .issuer
            .verify(token, self.now())
            .ok()
            .and_then(|c| Uuid::parse_str(&c.sub).ok())
        else {
            return Ok(None);
        };
        Ok(self.accounts.user_row(user_id).await?.map(|_| user_id))
    }

    /// Password sign-in (`SessionController.create/2`). The account is
    /// looked up by username only, as `Accounts.get_user_by_username`; an
    /// unknown account still spends one bcrypt verification.
    pub(crate) async fn login(
        &self,
        ip: IpAddr,
        login: &str,
        password: &str,
    ) -> Result<LoginOutcome, LoginError> {
        if !self.local_enabled() {
            return Err(LoginError::LocalDisabled);
        }
        let (ip_key, user_key) = (ip_bucket(ip), username_bucket(login));
        // Counted before the password is checked (IP first), so concurrent
        // guesses cannot all pass a read-only check; a success resets both.
        if !self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(LoginError::RateLimited);
        }
        let user = self.accounts.find_user_by_username(login).await?;
        let hash = user.as_ref().and_then(|u| u.password_hash.clone());
        // With no hash (unknown user, or an SSO-only account) this still
        // spends one bcrypt verification (`password::dummy_verify`).
        let verified = verify_password(password.to_owned(), hash).await;
        let user = match user {
            Some(user) if verified => user,
            // The attempt was already counted.
            _ => return Err(LoginError::InvalidCredentials),
        };
        let user_id = user.id.0;
        if self.accounts.has_second_factor(&user).await? {
            // Nothing is signed in and the limits are not reset until the
            // second factor is accepted. As in Elixir, a correct password
            // records nothing either: this request's reservations are
            // released, so the code step gets the full per-user budget.
            self.limiter.release(&ip_key, LOGIN_WINDOW);
            self.limiter.release(&user_key, LOGIN_WINDOW);
            let (pending, _) =
                self.issuer
                    .issue_typed(PENDING_TOTP, user_id, Map::new(), PENDING_TTL, self.now());
            return Ok(LoginOutcome::SecondFactor { pending });
        }
        self.limiter.reset(&ip_key);
        self.limiter.reset(&user_key);
        self.accounts.record_login(user_id).await?;
        Ok(LoginOutcome::SignedIn {
            user_id,
            token: self.issue_session(user_id),
        })
    }

    /// Completes a pending sign-in with a TOTP or recovery code
    /// (`SessionController.totp_create/2`). Returns the user and a session
    /// token.
    pub(crate) async fn complete_second_factor(
        &self,
        ip: IpAddr,
        pending: Option<&str>,
        code: &str,
    ) -> Result<(Uuid, String), LoginError> {
        let user_id = pending
            .and_then(|t| self.issuer.verify_typed(t, PENDING_TOTP, self.now()).ok())
            .and_then(|c| Uuid::parse_str(&c.sub).ok())
            .ok_or(LoginError::SignInExpired)?;
        let user = self
            .accounts
            .user_row(user_id)
            .await?
            .ok_or(LoginError::SignInExpired)?;
        let has_totp = user.totp_enabled_at.is_some();
        if !has_totp && self.accounts.passkey_count(user_id).await? == 0 {
            return Err(LoginError::SignInExpired);
        }

        // Counted before the code is checked, IP first, as Elixir's
        // `reserve_second_factor_attempt/2`.
        let ip_key = ip_bucket(ip);
        let user_key = username_bucket(user.username.as_deref().unwrap_or(&user_id.to_string()));
        if !self.limiter.reserve(&ip_key, LOGIN_IP_MAX, LOGIN_WINDOW)
            || !self
                .limiter
                .reserve(&user_key, LOGIN_USERNAME_MAX, LOGIN_WINDOW)
        {
            return Err(LoginError::RateLimited);
        }

        let accepted = match totp::normalize(code) {
            Code::Recovery(code) => self.accounts.redeem_recovery_code(user_id, code).await?,
            Code::Totp(code) => self.check_totp(&user, &code).await?,
            Code::Invalid => false,
        };
        if !accepted {
            return Err(LoginError::InvalidCode);
        }
        self.limiter.reset(&ip_key);
        self.limiter.reset(&user_key);
        self.accounts.record_login(user_id).await?;
        Ok((user_id, self.issue_session(user_id)))
    }

    /// Checks a normalized six-digit code and advances `totp_last_used_at`
    /// to the matched step with a conditional update, so a code is accepted
    /// once even under concurrent requests.
    async fn check_totp(&self, user: &users::Model, code: &str) -> Result<bool, AccountsError> {
        let Some(encrypted) = user.totp_secret_encrypted.as_deref() else {
            return Ok(false);
        };
        let secret = self
            .secret_key_base
            .as_deref()
            .and_then(|key| totp::decrypt_secret(encrypted, key));
        let Some(secret) = secret else {
            tracing::warn!(
                user_id = %user.id.0,
                "TOTP secret could not be decrypted; SECRET_KEY may have changed"
            );
            return Ok(false);
        };
        let last_used = user.totp_last_used_at.map(UtcSeconds::get);
        match totp::check(&secret, code, last_used, self.now()) {
            Some(step) => self.accounts.advance_totp(user.id.0, step).await,
            None => Ok(false),
        }
    }

    /// Builds the principal for `user_id`; `None` when the user is gone.
    pub(crate) async fn principal(
        &self,
        user_id: Uuid,
        method: AuthMethod,
    ) -> Result<Option<Principal>, AccountsError> {
        let Some(user) = self.accounts.user_row(user_id).await? else {
            return Ok(None);
        };
        let role = role_of(&user);
        let restrictions = if role == Role::Admin {
            Restrictions::default()
        } else {
            self.accounts.restrictions(user_id).await?
        };
        let preference = self.accounts.stored_time_zone(user_id).await?;
        let time_zone = time_zone::resolve(preference.as_deref(), &self.instance_zone);
        Ok(Some(Principal::new(
            user_id,
            role,
            restrictions,
            Some(time_zone),
            method,
        )))
    }

    async fn principal_from_jwt(
        &self,
        token: &str,
        method: AuthMethod,
    ) -> Result<Option<Principal>, AuthFailure> {
        let claims = self.issuer.verify(token, self.now()).map_err(|e| match e {
            JwtError::Expired => AuthFailure::TokenExpired,
            JwtError::Invalid => AuthFailure::InvalidToken,
        })?;
        let user_id = Uuid::parse_str(&claims.sub).map_err(|_| AuthFailure::InvalidToken)?;
        // A paired device's token names it; a browser sign-in has none, and
        // a value that is not a UUID names no device.
        let device_id = claims
            .device_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        if let Some(device_id) = device_id {
            self.check_token_device(device_id, user_id).await?;
        }
        let principal = self.principal(user_id, method).await.map_err(|error| {
            tracing::error!(%error, "could not load the token's user");
            AuthFailure::Internal
        })?;
        Ok(principal.map(|p| p.with_device(device_id)))
    }

    /// Refuses an access token whose device was revoked or removed, so
    /// revoking a lost device ends its API access at once and not when the
    /// 30-day token expires (Elixir keeps serving it). Without a
    /// `DeviceDirectory` there are no devices to check.
    async fn check_token_device(&self, device_id: Uuid, user_id: Uuid) -> Result<(), AuthFailure> {
        let Some(devices) = self.devices() else {
            return Ok(());
        };
        match devices.device_status(device_id, user_id).await {
            Ok(DeviceStatus::Active) => Ok(()),
            Ok(DeviceStatus::Revoked | DeviceStatus::NotFound) => Err(AuthFailure::InvalidToken),
            Err(error) => {
                tracing::error!(%error, "could not check an access token's device");
                Err(AuthFailure::Internal)
            }
        }
    }

    async fn principal_from_api_key(
        &self,
        key: &str,
        ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        let bucket = format!("api_key_ip:{ip}");
        // Check, then record only failures (`ApiAuth`): a valid key is never
        // limited while other requests with it are in flight. Argon2 work is
        // bounded by `ARGON2_PERMITS` instead.
        if !self.limiter.check(&bucket, KEY_MAX, KEY_WINDOW) {
            return Err(AuthFailure::RateLimited);
        }
        // A value that cannot be a key never reaches the database.
        if !api_key::is_well_formed(key) {
            self.limiter.record_failure(&bucket, KEY_WINDOW);
            return Err(AuthFailure::InvalidApiKey);
        }
        let user_id = match self.accounts.verify_api_key(key).await {
            Ok(verified) => verified.map(|v| v.user_id),
            Err(error) => {
                tracing::error!(%error, "could not verify an API key");
                return Err(AuthFailure::Internal);
            }
        };
        let Some(user_id) = user_id else {
            self.limiter.record_failure(&bucket, KEY_WINDOW);
            return Err(AuthFailure::InvalidApiKey);
        };
        self.limiter.reset(&bucket);
        self.principal(user_id, AuthMethod::ApiKey)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not load the API key's user");
                AuthFailure::Internal
            })
    }
}

/// A usable API key's owner, id and `permissions`.
pub(crate) struct VerifiedKey {
    pub(crate) user_id: Uuid,
    pub(crate) key_id: Uuid,
    pub(crate) permissions: Vec<String>,
}

impl AccountsAuthenticator {
    /// `MydiaWeb.Plugs.LibraryApiAuth.verify_database_key/3`: the limiter
    /// bucket is `library_api:<ip>`, separate from the player's, and only a
    /// failed lookup is charged.
    async fn library_key(&self, key: &str, ip: IpAddr) -> Result<LibraryKey, AuthFailure> {
        let bucket = format!("library_api:{ip}");
        if !self.limiter.check(&bucket, KEY_MAX, KEY_WINDOW) {
            return Err(AuthFailure::RateLimited);
        }
        let verified = match self.accounts.verify_api_key(key).await {
            Ok(verified) => verified,
            Err(error) => {
                tracing::error!(%error, "could not verify a Library API key");
                return Err(AuthFailure::Internal);
            }
        };
        let Some(verified) = verified else {
            self.limiter.record_failure(&bucket, KEY_WINDOW);
            return Err(AuthFailure::InvalidApiKey);
        };
        let principal = self
            .principal(verified.user_id, AuthMethod::ApiKey)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not load the API key's user");
                AuthFailure::Internal
            })?;
        let Some(principal) = principal else {
            self.limiter.record_failure(&bucket, KEY_WINDOW);
            return Err(AuthFailure::InvalidApiKey);
        };
        // A real key that lacks the scope is not a failed guess.
        if !verified.permissions.iter().any(|p| p == "admin") || !principal.is_admin() {
            return Ok(LibraryKey::NotPermitted);
        }
        self.limiter.reset(&bucket);
        Ok(LibraryKey::Admin {
            principal,
            key_id: verified.key_id,
        })
    }
}

/// `MydiaWeb.PluginFrameToken.credential/1`: the first 16 lower-case hex
/// characters of the SHA-256 of the stored password hash, the hash of the
/// empty string when the account has no password.
pub(crate) fn frame_credential(password_hash: Option<&str>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(password_hash.unwrap_or("").as_bytes());
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

#[async_trait]
impl Authenticator for AccountsAuthenticator {
    async fn library_api_key(&self, key: &str, ip: IpAddr) -> Result<LibraryKey, AuthFailure> {
        self.library_key(key, ip).await
    }

    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        if let Some(token) = &c.bearer {
            return self.principal_from_jwt(token, AuthMethod::Bearer).await;
        }
        if let Some(token) = &c.session {
            return self.principal_from_jwt(token, AuthMethod::Session).await;
        }
        if let Some(key) = &c.api_key {
            return self.principal_from_api_key(key, c.ip).await;
        }
        Ok(None)
    }

    /// A valid token is always served (never rate-checked); an unknown one
    /// counts against the IP, and once that IP is over the limit misses are
    /// `RateLimited` (`CalendarFeedController.show/2`).
    async fn calendar_feed(
        &self,
        token: &str,
        ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        // A database error is a 500 (Elixir raises), not a bad token.
        let found = match self.accounts.verify_calendar_feed(token).await {
            Ok(Some(user_id)) => self
                .principal(user_id, AuthMethod::CalendarFeed)
                .await
                .map_err(|error| {
                    tracing::error!(%error, "could not load the calendar feed's user");
                    AuthFailure::Internal
                })?,
            Ok(None) => None,
            Err(error) => {
                tracing::error!(%error, "could not verify a calendar feed token");
                return Err(AuthFailure::Internal);
            }
        };
        if found.is_some() {
            return Ok(found);
        }
        let bucket = format!("calendar_feed_ip:{ip}");
        if !self.limiter.check(&bucket, KEY_MAX, KEY_WINDOW) {
            return Err(AuthFailure::RateLimited);
        }
        self.limiter.record_failure(&bucket, KEY_WINDOW);
        Ok(None)
    }

    async fn media_token(
        &self,
        token: &str,
        permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        self.verify_media_token(token, permission).await
    }

    async fn credential_fingerprint(&self, user_id: Uuid) -> Result<Option<String>, AuthFailure> {
        let row = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.accounts.db.conn())
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not load a user's password hash");
                AuthFailure::Internal
            })?;
        Ok(row.map(|user| frame_credential(user.password_hash.as_deref())))
    }

    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        self.principal(user_id, AuthMethod::StreamLink)
            .await
            .map_err(|error| {
                tracing::error!(%error, "could not load a stream link's user");
                AuthFailure::Internal
            })
    }
}

impl Accounts {
    /// The account a web sign-in names by username (exact, as the unique
    /// index), `Accounts.get_user_by_username/1`. The GraphQL `login` adds
    /// the email fallback through [`Accounts::find_login_user`].
    pub(crate) async fn find_user_by_username(
        &self,
        username: &str,
    ) -> Result<Option<users::Model>, AccountsError> {
        Ok(users::Entity::find()
            .filter(users::Column::Username.eq(username))
            .one(self.db.conn())
            .await?)
    }

    /// The account a GraphQL player sign-in names: by username, then by
    /// email (both exact, as the unique indexes), as `AuthResolver.do_login`.
    pub(crate) async fn find_login_user(
        &self,
        login: &str,
    ) -> Result<Option<users::Model>, AccountsError> {
        if let Some(user) = self.find_user_by_username(login).await? {
            return Ok(Some(user));
        }
        Ok(users::Entity::find()
            .filter(users::Column::Email.eq(login))
            .one(self.db.conn())
            .await?)
    }

    /// TOTP is on, or the account has a passkey
    /// (`Accounts.second_factor_enabled?/1`).
    pub(crate) async fn has_second_factor(
        &self,
        user: &users::Model,
    ) -> Result<bool, AccountsError> {
        Ok(user.totp_enabled_at.is_some() || self.passkey_count(user.id.0).await? > 0)
    }

    /// Sets `totp_last_used_at` to `step` unless it is already at or past
    /// it. True when this call advanced it.
    pub(crate) async fn advance_totp(
        &self,
        user_id: Uuid,
        step: DateTime<Utc>,
    ) -> Result<bool, AccountsError> {
        let step = UtcSeconds::new(step);
        let result = users::Entity::update_many()
            .col_expr(users::Column::TotpLastUsedAt, Expr::value(step))
            .filter(users::Column::Id.eq(DbUuid(user_id)))
            .filter(
                Condition::any()
                    .add(users::Column::TotpLastUsedAt.is_null())
                    .add(users::Column::TotpLastUsedAt.lt(step)),
            )
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected == 1)
    }

    /// Redeems an unused recovery code (normalized: ten lowercase base32
    /// characters). The `used_at` write is conditional on the row still being
    /// unused, so two concurrent uses cannot both succeed.
    pub(crate) async fn redeem_recovery_code(
        &self,
        user_id: Uuid,
        code: String,
    ) -> Result<bool, AccountsError> {
        let rows = user_recovery_codes::Entity::find()
            .filter(user_recovery_codes::Column::UserId.eq(DbUuid(user_id)))
            .filter(user_recovery_codes::Column::UsedAt.is_null())
            .order_by_asc(user_recovery_codes::Column::Id)
            .all(self.db.conn())
            .await?;
        let candidates: Vec<(DbUuid, String)> =
            rows.into_iter().map(|r| (r.id, r.code_hash)).collect();
        let matched = tokio::task::spawn_blocking(move || {
            candidates
                .into_iter()
                .find(|(_, hash)| password::verify(&code, Some(hash)))
                .map(|(id, _)| id)
        })
        .await
        .map_err(|err| AccountsError::Hash(err.to_string()))?;
        let Some(id) = matched else {
            return Ok(false);
        };
        let result = user_recovery_codes::Entity::update_many()
            .col_expr(user_recovery_codes::Column::UsedAt, Expr::value(self.now()))
            .filter(user_recovery_codes::Column::Id.eq(id))
            .filter(user_recovery_codes::Column::UsedAt.is_null())
            .exec(self.db.conn())
            .await?;
        Ok(result.rows_affected == 1)
    }

    /// The owner of a usable API key, after stamping its `last_used_at`.
    /// Candidates are the unrevoked, unexpired keys whose `key_prefix` is the
    /// key's first 17 characters, then those with no prefix (keys stored
    /// before prefixes existed). Argon2 runs off the async runtime.
    pub(crate) async fn verify_api_key(
        &self,
        key: &str,
    ) -> Result<Option<VerifiedKey>, AccountsError> {
        if !api_key::is_well_formed(key) {
            return Ok(None);
        }
        let now = self.now();
        let usable = Condition::all()
            .add(api_keys::Column::RevokedAt.is_null())
            .add(
                Condition::any()
                    .add(api_keys::Column::ExpiresAt.is_null())
                    .add(api_keys::Column::ExpiresAt.gt(now)),
            );
        let conn = self.db.conn();
        let mut candidates = Vec::new();
        if let Some(prefix) = key.get(..api_key::KEY_PREFIX.len() + 8) {
            candidates.extend(
                api_keys::Entity::find()
                    .filter(usable.clone())
                    .filter(api_keys::Column::KeyPrefix.eq(prefix))
                    .order_by_asc(api_keys::Column::Id)
                    .all(conn)
                    .await?,
            );
        }
        candidates.extend(
            api_keys::Entity::find()
                .filter(usable)
                .filter(api_keys::Column::KeyPrefix.is_null())
                .order_by_asc(api_keys::Column::Id)
                .all(conn)
                .await?,
        );
        if candidates.is_empty() {
            return Ok(None);
        }
        let key = key.to_owned();
        // Each production verification holds 64 MiB; at most
        // `ARGON2_CONCURRENCY` run at once, process-wide.
        // The permit covers only the hashing, not the `last_used_at` write.
        let found = {
            let _permit = ARGON2_PERMITS
                .acquire()
                .await
                .map_err(|err| AccountsError::Hash(err.to_string()))?;
            tokio::task::spawn_blocking(move || {
                candidates
                    .into_iter()
                    .find(|row| api_key::verify(&key, &row.key_hash))
            })
            .await
            .map_err(|err| AccountsError::Hash(err.to_string()))?
        };
        let Some(row) = found else {
            return Ok(None);
        };
        api_keys::Entity::update_many()
            .col_expr(api_keys::Column::LastUsedAt, Expr::value(now))
            .filter(api_keys::Column::Id.eq(row.id))
            .exec(conn)
            .await?;
        Ok(Some(VerifiedKey {
            user_id: row.user_id.0,
            key_id: row.id.0,
            permissions: row
                .permissions
                .map(mydia_db::types::TextArray::into_items)
                .unwrap_or_default(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::{LoginOutcome, frame_credential, username_bucket};

    #[test]
    fn frame_credential_is_the_first_16_hex_chars_of_the_password_hash_digest() {
        assert_eq!(frame_credential(None), "e3b0c44298fc1c14");
        assert_eq!(
            frame_credential(Some(
                "$2b$04$oBhNVcZl4le0HtdVAwYZauFyG7mJcgNt8psqmZMQ7pK2F.Mwc/DR."
            )),
            "73b1523521275033"
        );
    }

    #[test]
    fn login_outcome_debug_hides_tokens() {
        let signed_in = LoginOutcome::SignedIn {
            user_id: Uuid::nil(),
            token: "secret-session-jwt".to_owned(),
        };
        let shown = format!("{signed_in:?}");
        assert!(
            !shown.contains("secret-session-jwt") && shown.contains("<redacted>"),
            "{shown}"
        );
        let pending = LoginOutcome::SecondFactor {
            pending: "secret-pending-jwt".to_owned(),
        };
        let shown = format!("{pending:?}");
        assert!(
            !shown.contains("secret-pending-jwt") && shown.contains("<redacted>"),
            "{shown}"
        );
    }

    #[test]
    fn username_buckets_are_normalized_and_bounded() {
        assert_eq!(username_bucket(" Alice "), "login_username:alice");
        assert_eq!(username_bucket("ALICE"), username_bucket("alice"));
        let huge = "x".repeat(10_000);
        let key = username_bucket(&huge);
        assert!(key.len() < 100, "{key}");
        assert_ne!(key, username_bucket(&"x".repeat(9_999)));
        let edge = "y".repeat(64);
        assert_eq!(username_bucket(&edge), format!("login_username:{edge}"));
    }
}
