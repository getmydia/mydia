//! Signed bearer token for a plugin page's sandboxed iframe
//! (`MydiaWeb.PluginFrameToken`).
//!
//! The iframe runs in an opaque origin and cannot use the session cookie.
//! The host page mints this token for the signed-in user and the frame sends
//! it back as `?frame_token=` or `x-mydia-frame-token`. It expires after one
//! hour and is bound to a credential fingerprint so a password/account
//! change invalidates it; the controller re-reads the user on every request.
//!
//! `SIMPLIFIED(plugins)`: Elixir's credential is the first 16 hex chars of
//! sha256 of the stored password hash. This port cannot read another slice's
//! user password hash through its public API, so it binds to a fingerprint of
//! the user's `updated_at`/`has_password`/`totp_enabled` (updated on password
//! and profile changes). A future `Authenticator` hook method can restore the
//! exact hash fingerprint.

use std::time::Duration;

use chrono::{DateTime, Utc};
use mydia_accounts::User;
use mydia_config::ConfigHandle;
use mydia_core::auth::Principal;
use mydia_core::plug_crypto::{Etf, sign, verify};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::error::PluginError;

pub const PARAM: &str = "frame_token";
const SALT: &str = "plugin frame";
const MAX_AGE_SECS: i64 = 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameClaims {
    pub slug: String,
    pub user_id: Uuid,
    pub session_id: String,
    pub credential: String,
}

fn secret(config: &ConfigHandle) -> Result<String, PluginError> {
    let current = config.current();
    let section = current
        .section::<mydia_config::ServerConfig>()
        .map_err(|e| PluginError::internal(e.to_string()))?;
    section
        .guardian_secret_key
        .or(section.secret_key_base)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PluginError::internal("no signing secret configured"))
}

/// The credential fingerprint bound into tokens (`PluginFrameToken.credential/1`).
pub fn credential(user: &User) -> String {
    let mut hasher = Sha256::new();
    hasher.update(user.updated_at.to_rfc3339().as_bytes());
    hasher.update(if user.has_password {
        &b":pw"[..]
    } else {
        &b":np"[..]
    });
    hasher.update(if user.totp_enabled {
        &b":totp"[..]
    } else {
        &b":nototp"[..]
    });
    let digest = hasher.finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

pub fn sign_claims(
    config: &ConfigHandle,
    claims: &FrameClaims,
    now: DateTime<Utc>,
) -> Result<String, PluginError> {
    let secret = secret(config)?;
    let data = Etf::Tuple(vec![
        Etf::text(&claims.slug),
        Etf::text(&claims.user_id.to_string()),
        Etf::text(&claims.session_id),
        Etf::text(&claims.credential),
    ]);
    Ok(sign(
        &secret,
        SALT,
        &data,
        now.timestamp_millis(),
        MAX_AGE_SECS,
    ))
}

pub fn verify_claims(
    config: &ConfigHandle,
    token: Option<&str>,
    now: DateTime<Utc>,
) -> Result<FrameClaims, PluginError> {
    let token = token.filter(|t| !t.is_empty()).ok_or_else(|| {
        PluginError::new(
            crate::error::PluginErrorType::InvalidRequest,
            "missing frame token",
        )
    })?;
    let secret = secret(config)?;
    let data = verify(
        &secret,
        SALT,
        token,
        Some(Duration::from_secs(MAX_AGE_SECS as u64)),
        now,
    )
    .ok_or_else(|| {
        PluginError::new(
            crate::error::PluginErrorType::InvalidRequest,
            "invalid frame token",
        )
    })?;
    let Etf::Tuple(items) = data else {
        return Err(PluginError::new(
            crate::error::PluginErrorType::InvalidRequest,
            "invalid frame token",
        ));
    };
    if items.len() != 4 {
        return Err(PluginError::new(
            crate::error::PluginErrorType::InvalidRequest,
            "invalid frame token",
        ));
    }
    let slug = items[0].as_text().unwrap_or_default().to_owned();
    let user_id = items[1]
        .as_text()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| {
            PluginError::new(
                crate::error::PluginErrorType::InvalidRequest,
                "invalid frame token",
            )
        })?;
    let session_id = items[2].as_text().unwrap_or_default().to_owned();
    let credential = items[3].as_text().unwrap_or_default().to_owned();
    Ok(FrameClaims {
        slug,
        user_id,
        session_id,
        credential,
    })
}

/// True when the token's credential still matches the user's.
pub fn current(claims: &FrameClaims, user: &User) -> bool {
    claims.credential == credential(user)
}

/// Builds a principal for the frame's user (page calls run as that user).
pub fn principal_for(user: &User, restrictions: mydia_core::auth::Restrictions) -> Principal {
    Principal::new(
        user.id,
        user.role,
        restrictions,
        None,
        mydia_core::auth::AuthMethod::Session,
    )
}
