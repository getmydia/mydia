//! Signed-in passkey management: `GET|POST /me/passkeys`,
//! `POST /me/passkeys/options` and `PATCH|DELETE /me/passkeys/{id}`.
//! Ports the profile card's add/rename/remove flows
//! (`ProfileLive.PasskeysComponent`) and its password throttle.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum_extra::extract::cookie::CookieJar;
use chrono::{DateTime, Utc};
use mydia_http::AppState;
use mydia_http::auth::CurrentUser;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    Auth, ErrorBody, expired_cookie, passkey_challenge_cookie, relying_party, secure_cookies,
    verify_passkey_challenge,
};
use crate::authn::LoginError;
use crate::{AccountsError, Passkey as PasskeyDto};

impl From<PasskeyDto> for PasskeyBody {
    fn from(passkey: PasskeyDto) -> Self {
        Self {
            id: passkey.id,
            name: passkey.name,
            credential_id: passkey.credential_id,
            rp_id: passkey.rp_id,
            sign_count: passkey.sign_count,
            aaguid: passkey.aaguid,
            transports: passkey.transports,
            last_used_at: passkey.last_used_at,
            inserted_at: passkey.inserted_at,
        }
    }
}

/// One of the signed-in user's passkeys.
#[derive(Serialize, ToSchema)]
#[schema(as = Passkey)]
pub(crate) struct PasskeyBody {
    id: Uuid,
    name: String,
    credential_id: String,
    rp_id: String,
    sign_count: i32,
    aaguid: Option<String>,
    transports: Vec<String>,
    last_used_at: Option<DateTime<Utc>>,
    inserted_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PasskeyOptionsResponse {
    #[serde(rename = "publicKey")]
    #[schema(value_type = Object)]
    public_key: Value,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct PasskeyPasswordRequest {
    password: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RegisterPasskeyRequest {
    #[schema(value_type = Object)]
    credential: Value,
    name: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RenamePasskeyRequest {
    name: String,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct DeletePasskeyRequest {
    password: String,
}

fn rate_limited() -> Response {
    LoginError::RateLimited.into_response()
}

fn unavailable() -> Response {
    mydia_http::ApiError::new(
        mydia_core::error::ErrorKind::NotFound,
        "not_found",
        "Passkeys are not available here",
    )
    .into_response()
}

fn account_error(error: AccountsError) -> Response {
    mydia_http::ApiError::from(error).into_response()
}

/// Lists the signed-in user's passkeys, oldest first.
#[utoipa::path(
    get,
    path = "/me/passkeys",
    operation_id = "accounts_list_passkeys",
    tag = "accounts",
    responses(
        (status = 200, description = "The user's passkeys", body = Vec<PasskeyBody>),
        (status = 401, description = "Not signed in", body = ErrorBody),
    )
)]
pub(crate) async fn list(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
) -> Result<Json<Vec<PasskeyBody>>, mydia_http::ApiError> {
    let passkeys = auth.accounts().list_passkeys(p.user_id).await?;
    Ok(Json(passkeys.into_iter().map(PasskeyBody::from).collect()))
}

/// Verifies the current password and returns the registration options with a
/// challenge cookie.
#[utoipa::path(
    post,
    path = "/me/passkeys/options",
    operation_id = "accounts_passkey_registration_options",
    tag = "accounts",
    request_body = PasskeyPasswordRequest,
    responses(
        (status = 200, description = "Registration options", body = PasskeyOptionsResponse),
        (status = 404, description = "Passkeys are not available on this host", body = ErrorBody),
        (status = 422, description = "Wrong password", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody),
    )
)]
pub(crate) async fn options(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    headers: HeaderMap,
    uri: Uri,
    jar: CookieJar,
    Json(body): Json<PasskeyPasswordRequest>,
) -> Response {
    if !auth.local_enabled() {
        return unavailable();
    }
    let Some(rp) = relying_party(&uri, &headers, &state) else {
        return unavailable();
    };
    let secure = secure_cookies(&state);
    let accounts = auth.accounts();
    let user = match accounts.get_user(p.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return account_error(AccountsError::NotFound),
        Err(error) => return account_error(error),
    };
    if !auth.reserve_profile_attempt(p.user_id, user.username.as_deref()) {
        return rate_limited();
    }
    match accounts
        .begin_passkey_registration(p.user_id, &body.password, &rp.rp_id, &rp.origin)
        .await
    {
        Ok((challenge, options)) => {
            auth.reset_profile_attempt(p.user_id, user.username.as_deref());
            let cookie = passkey_challenge_cookie(
                &auth,
                &challenge,
                "registration",
                Some(p.user_id),
                secure,
            );
            (
                jar.add(cookie),
                Json(PasskeyOptionsResponse {
                    public_key: options,
                }),
            )
                .into_response()
        }
        Err(error) => account_error(error),
    }
}

/// Verifies a registration response against the challenge cookie and stores
/// the passkey.
#[utoipa::path(
    post,
    path = "/me/passkeys",
    operation_id = "accounts_register_passkey",
    tag = "accounts",
    request_body = RegisterPasskeyRequest,
    responses(
        (status = 201, description = "Passkey registered", body = PasskeyBody),
        (status = 400, description = "Missing or expired challenge", body = ErrorBody),
        (status = 409, description = "This authenticator is already registered", body = ErrorBody),
        (status = 422, description = "Invalid passkey or name", body = ErrorBody),
    )
)]
pub(crate) async fn register(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    jar: CookieJar,
    Json(body): Json<RegisterPasskeyRequest>,
) -> Response {
    let secure = secure_cookies(&state);
    let challenge = verify_passkey_challenge(&auth, &jar, "registration")
        .filter(|(_, user_id)| *user_id == Some(p.user_id));
    let clear = jar.add(expired_cookie(super::WEBAUTHN_COOKIE, secure));
    if !auth.local_enabled() {
        return (clear, unavailable()).into_response();
    }
    let Some((challenge, _)) = challenge else {
        return (clear, LoginError::SignInExpired.into_response()).into_response();
    };
    match auth
        .accounts()
        .register_passkey(
            p.user_id,
            &challenge,
            &body.credential,
            body.name.as_deref(),
        )
        .await
    {
        Ok(passkey) => (
            clear,
            (StatusCode::CREATED, Json(PasskeyBody::from(passkey))),
        )
            .into_response(),
        Err(error) => (clear, account_error(error)).into_response(),
    }
}

/// Renames one of the signed-in user's passkeys.
#[utoipa::path(
    patch,
    path = "/me/passkeys/{id}",
    operation_id = "accounts_rename_passkey",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Passkey id")),
    request_body = RenamePasskeyRequest,
    responses(
        (status = 200, description = "Renamed passkey", body = PasskeyBody),
        (status = 404, description = "Passkey not found", body = ErrorBody),
        (status = 422, description = "Invalid name", body = ErrorBody),
    )
)]
pub(crate) async fn rename(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Path(id): Path<String>,
    Json(body): Json<RenamePasskeyRequest>,
) -> Result<Json<PasskeyBody>, mydia_http::ApiError> {
    let passkey = auth
        .accounts()
        .rename_passkey(p.user_id, &id, &body.name)
        .await?;
    Ok(Json(PasskeyBody::from(passkey)))
}

/// Removes one of the signed-in user's passkeys after checking their
/// current password.
#[utoipa::path(
    delete,
    path = "/me/passkeys/{id}",
    operation_id = "accounts_delete_passkey",
    tag = "accounts",
    params(("id" = Uuid, Path, description = "Passkey id")),
    request_body = DeletePasskeyRequest,
    responses(
        (status = 204, description = "Passkey removed"),
        (status = 404, description = "Passkey not found", body = ErrorBody),
        (status = 422, description = "Wrong password", body = ErrorBody),
        (status = 429, description = "Too many attempts", body = ErrorBody),
    )
)]
pub(crate) async fn delete(
    CurrentUser(p): CurrentUser,
    Auth(auth): Auth,
    Path(id): Path<String>,
    Json(body): Json<DeletePasskeyRequest>,
) -> Response {
    if !auth.local_enabled() {
        return unavailable();
    }
    let accounts = auth.accounts();
    let user = match accounts.get_user(p.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return account_error(AccountsError::NotFound),
        Err(error) => return account_error(error),
    };
    if !auth.reserve_profile_attempt(p.user_id, user.username.as_deref()) {
        return rate_limited();
    }
    match accounts
        .delete_passkey(p.user_id, &id, &body.password)
        .await
    {
        Ok(()) => {
            auth.reset_profile_attempt(p.user_id, user.username.as_deref());
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => account_error(error),
    }
}
