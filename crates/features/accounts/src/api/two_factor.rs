//! Profile two-factor setup under `/api/v1/accounts/me`: TOTP enrolment,
//! confirmation, disabling and recovery-code regeneration.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use mydia_http::ApiError;
use mydia_http::auth::CurrentUser;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{Auth, ErrorBody};
use crate::AccountsError;
use crate::authn::{AccountsAuthenticator, LoginError};
use crate::two_factor::TotpEnrolment;

#[derive(Deserialize, ToSchema)]
pub(crate) struct ProfilePasswordBody {
    #[serde(default)]
    password: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct ConfirmTotpRequest {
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

async fn authorize(
    auth: &AccountsAuthenticator,
    user_id: Uuid,
    password: Option<&str>,
) -> Result<(), Response> {
    let accounts = auth.accounts();
    let user = match accounts.get_user(user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return Err(ApiError::from(AccountsError::NotFound).into_response()),
        Err(error) => return Err(ApiError::from(error).into_response()),
    };
    if !user.has_password {
        return Ok(());
    }
    if !auth.reserve_profile_attempt(user_id, user.username.as_deref()) {
        return Err(LoginError::RateLimited.into_response());
    }
    match accounts.verify_profile_password(user_id, password).await {
        Ok(true) => {
            auth.reset_profile_attempt(user_id, user.username.as_deref());
            Ok(())
        }
        Ok(false) => Err(ApiError::from(AccountsError::invalid(
            "current_password",
            "Current password is incorrect",
        ))
        .into_response()),
        Err(error) => Err(ApiError::from(error).into_response()),
    }
}

fn secret_key_base(auth: &AccountsAuthenticator) -> Result<String, ApiError> {
    auth.secret_key_base().map(str::to_owned).ok_or_else(|| {
        ApiError::from(AccountsError::Hash(
            "server.secret_key_base is not configured".to_owned(),
        ))
    })
}

/// Starts TOTP enrolment; stores an encrypted secret awaiting confirmation.
#[utoipa::path(
    post,
    path = "/me/2fa/setup",
    operation_id = "accounts_setup_two_factor",
    tag = "accounts",
    request_body = ProfilePasswordBody,
    responses(
        (status = 200, description = "TOTP secret and provisioning URI", body = TotpSetupResponse),
        (status = 422, description = "Wrong password", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody)
    )
)]
pub(crate) async fn setup(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<ProfilePasswordBody>,
) -> Response {
    if let Err(response) = authorize(&auth, p.user_id, body.password.as_deref()).await {
        return response;
    }
    let key = match secret_key_base(&auth) {
        Ok(key) => key,
        Err(error) => return error.into_response(),
    };
    match auth.accounts().start_totp_enrolment(p.user_id, &key).await {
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

/// Confirms a TOTP code, turns the second factor on and returns the new
/// recovery codes once.
#[utoipa::path(
    post,
    path = "/me/2fa/confirm",
    operation_id = "accounts_confirm_two_factor",
    tag = "accounts",
    request_body = ConfirmTotpRequest,
    responses(
        (status = 200, description = "Enabled; recovery codes shown once", body = RecoveryCodesResponse),
        (status = 422, description = "Invalid code or setup not started", body = ErrorBody)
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

/// Turns TOTP off and deletes the account's recovery codes.
#[utoipa::path(
    post,
    path = "/me/2fa/disable",
    operation_id = "accounts_disable_two_factor",
    tag = "accounts",
    request_body = ProfilePasswordBody,
    responses(
        (status = 204, description = "Two-factor authentication turned off"),
        (status = 422, description = "Wrong password", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody)
    )
)]
pub(crate) async fn disable(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<ProfilePasswordBody>,
) -> Response {
    if let Err(response) = authorize(&auth, p.user_id, body.password.as_deref()).await {
        return response;
    }
    match auth.accounts().disable_totp(p.user_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}

/// Replaces the account's recovery codes (TOTP must be enabled).
#[utoipa::path(
    post,
    path = "/me/recovery-codes",
    operation_id = "accounts_regenerate_recovery_codes",
    tag = "accounts",
    request_body = ProfilePasswordBody,
    responses(
        (status = 200, description = "New recovery codes shown once", body = RecoveryCodesResponse),
        (status = 422, description = "Wrong password or TOTP not enabled", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody)
    )
)]
pub(crate) async fn regenerate_recovery_codes(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Json(body): Json<ProfilePasswordBody>,
) -> Response {
    if let Err(response) = authorize(&auth, p.user_id, body.password.as_deref()).await {
        return response;
    }
    match auth.accounts().regenerate_recovery_codes(p.user_id).await {
        Ok(recovery_codes) => Json(RecoveryCodesResponse { recovery_codes }).into_response(),
        Err(error) => ApiError::from(error).into_response(),
    }
}
