//! Profile two-factor setup under `/api/v1/accounts/me`: TOTP enrolment,
//! confirmation, disabling and recovery-code regeneration.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use mydia_http::ApiError;
use mydia_http::auth::CurrentUser;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Auth, ErrorBody};
use crate::AccountsError;
use crate::authn::{AccountsAuthenticator, LoginError};
use crate::two_factor::TotpEnrolment;

#[derive(Deserialize, ToSchema)]
pub(crate) struct ConfirmTotpRequest {
    code: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct DisableTotpRequest {
    #[serde(default)]
    password: Option<String>,
    code: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RecoveryCodeRequest {
    code: String,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct TotpSetupResponse {
    /// Base32 secret for manual entry / authenticator apps.
    secret: String,
    /// `otpauth://` provisioning URI.
    otpauth_uri: String,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct RecoveryCodesResponse {
    /// The new recovery codes (shown once).
    recovery_codes: Vec<String>,
}

/// The account's second factor.
#[derive(Serialize, ToSchema)]
pub(crate) struct TwoFactorStatus {
    /// When TOTP was turned on; `null` while it is off.
    enabled_at: Option<DateTime<Utc>>,
    /// Recovery codes that have not been used.
    recovery_codes_remaining: u64,
}

/// When two-factor authentication was turned on and how many recovery codes
/// are left.
#[utoipa::path(
    get,
    path = "/me/2fa",
    operation_id = "accounts_get_two_factor",
    tag = "accounts",
    responses(
        (status = 200, description = "Two-factor status", body = TwoFactorStatus),
        (status = 401, description = "Not signed in", body = ErrorBody),
    )
)]
pub(crate) async fn status(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<Json<TwoFactorStatus>, ApiError> {
    let (enabled_at, recovery_codes_remaining) =
        auth.accounts().two_factor_status(p.user_id).await?;
    Ok(Json(TwoFactorStatus {
        enabled_at,
        recovery_codes_remaining,
    }))
}

fn secret_key_base(auth: &AccountsAuthenticator) -> Result<String, ApiError> {
    auth.secret_key_base().map(str::to_owned).ok_or_else(|| {
        ApiError::from(AccountsError::Hash(
            "server.secret_key_base is not configured".to_owned(),
        ))
    })
}

/// Starts TOTP enrolment: returns a fresh base32 secret and provisioning URI,
/// persisting nothing (the caller holds the secret until confirmation).
#[utoipa::path(
    post,
    path = "/me/2fa/setup",
    operation_id = "accounts_setup_two_factor",
    tag = "accounts",
    responses(
        (status = 200, description = "TOTP secret and provisioning URI", body = TotpSetupResponse),
        (status = 401, description = "Not signed in", body = ErrorBody),
    )
)]
pub(crate) async fn setup(CurrentUser(p): CurrentUser, Auth(auth): Auth) -> Response {
    match auth.accounts().start_totp_enrolment(p.user_id).await {
        Ok(TotpEnrolment {
            secret,
            otpauth_uri,
        }) => Json(TotpSetupResponse {
            secret,
            otpauth_uri,
        })
        .into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Confirms a TOTP code against the secret `setup` issued to this user (held
/// server-side; a client-supplied secret is never read), turns the second
/// factor on and returns the new recovery codes once.
#[utoipa::path(
    post,
    path = "/me/2fa/confirm",
    operation_id = "accounts_confirm_two_factor",
    tag = "accounts",
    request_body = ConfirmTotpRequest,
    responses(
        (status = 200, description = "Enabled; recovery codes shown once", body = RecoveryCodesResponse),
        (status = 409, description = "Two-factor authentication is already on", body = ErrorBody),
        (status = 422, description = "Invalid code", body = ErrorBody)
    )
)]
pub(crate) async fn confirm(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<ConfirmTotpRequest>,
) -> Response {
    let key = match secret_key_base(&auth) {
        Ok(key) => key,
        Err(error) => return error.into_response(),
    };
    match auth
        .accounts()
        .confirm_totp_enrolment(p.user_id, &body.code, &key)
        .await
    {
        Ok(recovery_codes) => Json(RecoveryCodesResponse { recovery_codes }).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Turns TOTP off after checking the account's password and a current TOTP
/// or recovery code, and deletes the account's recovery codes.
#[utoipa::path(
    post,
    path = "/me/2fa/disable",
    operation_id = "accounts_disable_two_factor",
    tag = "accounts",
    request_body = DisableTotpRequest,
    responses(
        (status = 204, description = "Two-factor authentication turned off"),
        (status = 422, description = "Wrong password or invalid code", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody)
    )
)]
pub(crate) async fn disable(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<DisableTotpRequest>,
) -> Response {
    let key = match secret_key_base(&auth) {
        Ok(key) => key,
        Err(error) => return error.into_response(),
    };
    let accounts = auth.accounts();
    let user = match accounts.get_user(p.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return ApiError::from(AccountsError::NotFound).into_response(),
        Err(error) => return ApiError::from(error).into_response(),
    };
    if !auth.reserve_profile_attempt(p.user_id, user.username.as_deref()) {
        return LoginError::RateLimited.into_response();
    }
    match accounts
        .disable_totp(p.user_id, body.password.as_deref(), &body.code, &key)
        .await
    {
        Ok(()) => {
            auth.reset_profile_attempt(p.user_id, user.username.as_deref());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Replaces the account's recovery codes after a current TOTP or recovery
/// code.
#[utoipa::path(
    post,
    path = "/me/recovery-codes",
    operation_id = "accounts_regenerate_recovery_codes",
    tag = "accounts",
    request_body = RecoveryCodeRequest,
    responses(
        (status = 200, description = "New recovery codes shown once", body = RecoveryCodesResponse),
        (status = 422, description = "Invalid code", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody)
    )
)]
pub(crate) async fn regenerate_recovery_codes(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<RecoveryCodeRequest>,
) -> Response {
    let key = match secret_key_base(&auth) {
        Ok(key) => key,
        Err(error) => return error.into_response(),
    };
    let accounts = auth.accounts();
    let user = match accounts.get_user(p.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return ApiError::from(AccountsError::NotFound).into_response(),
        Err(error) => return ApiError::from(error).into_response(),
    };
    if !auth.reserve_profile_attempt(p.user_id, user.username.as_deref()) {
        return LoginError::RateLimited.into_response();
    }
    match accounts
        .regenerate_recovery_codes(p.user_id, &body.code, &key)
        .await
    {
        Ok(recovery_codes) => {
            auth.reset_profile_attempt(p.user_id, user.username.as_deref());
            Json(RecoveryCodesResponse { recovery_codes }).into_response()
        }
        Err(error) => ApiError::from(error).into_response(),
    }
}
