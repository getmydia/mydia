//! Bootstrap, first-time setup and sign-in (`/bootstrap`, `/flash`, `/setup`,
//! `/session`, `/session/totp`).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse as _, Response};
use axum_extra::extract::cookie::CookieJar;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE;
use mydia_core::auth::Role;
use mydia_core::error::ErrorKind;
use mydia_http::auth::SESSION_COOKIE;
use mydia_http::{ApiError, AppState};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    Auth, ClientIp, ErrorBody, FLASH_COOKIE, FLASH_TYP, PENDING_COOKIE, UserBody, expired_cookie,
    pending_cookie, relying_party, secure_cookies, session_cookie,
};
use crate::authn::{LoginError, LoginOutcome};
use crate::{AccountsError, LOCALES, NewUser};

/// What the SPA needs before anyone signs in.
#[derive(Serialize, ToSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a JSON flags object the SPA reads"
)]
pub(crate) struct Bootstrap {
    /// No user exists yet: first-time setup is open.
    needs_setup: bool,
    local_enabled: bool,
    oidc_enabled: bool,
    /// Passkeys can be used on this host (`PasskeySession.relying_party/1`
    /// answers `{:ok, _}` for the request: a host name, https unless
    /// localhost), the login page's `@passkeys_available`.
    passkeys_available: bool,
    default_locale: String,
    locales: Vec<&'static str>,
    /// The instance time zone from `TZ`, or `Etc/UTC` (always present). The
    /// profile's time zone select names it as the server default.
    instance_time_zone: Option<String>,
    /// Imported themes, which any page may have to draw (the login page too:
    /// it uses the browser's last theme).
    custom_themes: Vec<super::themes::ThemeChoice>,
}

/// `ui.default_locale` through its registered definition (`DEFAULT_UI_LANGUAGE`,
/// then the database, then YAML, then `"en"`).
fn default_locale(state: &AppState) -> String {
    state
        .config
        .current()
        .typed(&mydia_settings::DEFAULT_LOCALE)
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "en".to_owned())
}

/// Setup state, sign-in methods and locales. Public.
#[utoipa::path(
    get,
    path = "/bootstrap",
    operation_id = "accounts_bootstrap",
    tag = "accounts",
    responses((status = 200, description = "Bootstrap information", body = Bootstrap))
)]
pub(crate) async fn bootstrap(
    State(state): State<AppState>,
    Auth(auth): Auth,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Json<Bootstrap>, ApiError> {
    Ok(Json(Bootstrap {
        needs_setup: auth.accounts().user_count().await? == 0,
        local_enabled: auth.local_enabled(),
        oidc_enabled: auth.oidc().config().configured(),
        passkeys_available: relying_party(&uri, &headers, &state).is_some(),
        default_locale: default_locale(&state),
        locales: LOCALES.to_vec(),
        instance_time_zone: Some(state.config.current().instance_time_zone()),
        custom_themes: super::themes::choices(auth.accounts().list_custom_themes().await?),
    }))
}

/// The pending error flash carried in the signed `mydia_flash` cookie.
#[derive(Serialize, ToSchema)]
pub(crate) struct FlashResponse {
    /// `AuthController.format_errors/1`'s text for the pending failure, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<String>,
}

/// Reads the signed flash cookie (`auth.issuer().verify_typed`) and clears it.
/// A missing, forged or expired cookie answers no flash.
#[utoipa::path(
    get,
    path = "/flash",
    operation_id = "accounts_get_flash",
    tag = "accounts",
    responses((status = 200, description = "The pending flash, consumed", body = FlashResponse))
)]
pub(crate) async fn consume_flash(
    State(state): State<AppState>,
    Auth(auth): Auth,
    jar: CookieJar,
) -> (CookieJar, Json<FlashResponse>) {
    let Some(token) = jar.get(FLASH_COOKIE).map(|c| c.value().to_owned()) else {
        return (jar, Json(FlashResponse { errors: None }));
    };
    let errors = auth
        .issuer()
        .verify_typed(&token, FLASH_TYP, auth.now())
        .ok()
        .and_then(|claims| {
            claims
                .extra
                .get("errors")
                .and_then(|value| value.as_str())
                .map(str::to_owned)
        });
    let jar = jar.add(expired_cookie(FLASH_COOKIE, secure_cookies(&state)));
    (jar, Json(FlashResponse { errors }))
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PasswordMode {
    /// Use `password`.
    Custom,
    /// Generate a password and return it once.
    Random,
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct SetupRequest {
    username: String,
    #[serde(default)]
    email: Option<String>,
    display_name: Option<String>,
    password_mode: PasswordMode,
    /// Required in `custom` mode; ignored in `random` mode.
    password: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct SetupResponse {
    user: UserBody,
    /// Only in `random` mode: shown once.
    #[serde(skip_serializing_if = "Option::is_none")]
    generated_password: Option<String>,
}

/// `FirstTimeSetupLive.generate_secure_password/0`: 24 random bytes as
/// url-safe base64, cut to 24 characters.
fn generate_password() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    let mut encoded = URL_SAFE.encode(bytes);
    encoded.truncate(24);
    encoded
}

/// Creates the first account (always an admin) and signs it in. Refused
/// once any user exists, or when local sign-in is disabled.
#[utoipa::path(
    post,
    path = "/setup",
    operation_id = "accounts_setup",
    tag = "accounts",
    request_body = SetupRequest,
    responses(
        (status = 201, description = "Admin created and signed in", body = SetupResponse),
        (status = 403, description = "Local authentication is disabled", body = ErrorBody),
        (status = 409, description = "Setup already completed", body = ErrorBody),
        (status = 422, description = "Invalid input", body = ErrorBody),
    )
)]
pub(crate) async fn setup(
    State(state): State<AppState>,
    Auth(auth): Auth,
    jar: CookieJar,
    Json(body): Json<SetupRequest>,
) -> Result<(StatusCode, CookieJar, Json<SetupResponse>), Response> {
    use axum::response::IntoResponse as _;
    let accounts = auth.accounts();
    let api = |e: AccountsError| ApiError::from(e).into_response();
    if accounts.user_count().await.map_err(api)? > 0 {
        return Err(api(AccountsError::Conflict(
            "setup already completed".to_owned(),
        )));
    }
    if !auth.local_enabled() {
        return Err(LoginError::LocalDisabled.into_response());
    }
    let generated = matches!(body.password_mode, PasswordMode::Random).then(generate_password);
    let password = generated.clone().or(body.password);
    let user = accounts
        .create_first_admin(NewUser {
            username: body.username,
            email: body.email,
            display_name: body.display_name,
            role: Role::Admin,
            password,
        })
        .await
        .map_err(api)?;
    accounts.record_login(user.id).await.map_err(api)?;
    let token = auth.issue_session(user.id);
    let user = UserBody::load(accounts, user.id).await.map_err(api)?;
    Ok((
        StatusCode::CREATED,
        jar.add(session_cookie(token, secure_cookies(&state))),
        Json(SetupResponse {
            user,
            generated_password: generated,
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct LoginRequest {
    /// Username.
    username: String,
    password: String,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct SessionResponse {
    /// When true, post a code to `/session/totp` next.
    totp_required: bool,
    /// The signed-in user, when no second factor is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<UserBody>,
}

/// Signs in with a password. Sets `mydia_session`, or, when the account has
/// a second factor, the short `mydia_pending_2fa` cookie.
#[utoipa::path(
    post,
    path = "/session",
    operation_id = "accounts_create_session",
    tag = "accounts",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Signed in, or a second factor is required", body = SessionResponse),
        (status = 401, description = "Invalid username or password", body = ErrorBody),
        (status = 403, description = "Local authentication is disabled", body = ErrorBody),
        (status = 429, description = "Too many login attempts", body = ErrorBody),
    )
)]
pub(crate) async fn create_session(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Json(body): Json<LoginRequest>,
) -> Result<(CookieJar, Json<SessionResponse>), LoginError> {
    let secure = secure_cookies(&state);
    match auth.login(ip, &body.username, &body.password).await? {
        LoginOutcome::SignedIn { user_id, token } => {
            let user = UserBody::load(auth.accounts(), user_id).await?;
            Ok((
                jar.add(session_cookie(token, secure))
                    .add(expired_cookie(PENDING_COOKIE, secure)),
                Json(SessionResponse {
                    totp_required: false,
                    user: Some(user),
                }),
            ))
        }
        LoginOutcome::SecondFactor { pending } => Ok((
            jar.add(pending_cookie(pending, secure)),
            Json(SessionResponse {
                totp_required: true,
                user: None,
            }),
        )),
    }
}

/// Signs out: expires both cookies.
#[utoipa::path(
    delete,
    path = "/session",
    operation_id = "accounts_delete_session",
    tag = "accounts",
    responses((status = 204, description = "Signed out"))
)]
pub(crate) async fn delete_session(
    State(state): State<AppState>,
    jar: CookieJar,
) -> (StatusCode, CookieJar) {
    let secure = secure_cookies(&state);
    (
        StatusCode::NO_CONTENT,
        jar.add(expired_cookie(SESSION_COOKIE, secure))
            .add(expired_cookie(PENDING_COOKIE, secure)),
    )
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct CodeRequest {
    /// A six-digit TOTP code or a recovery code (`xxxxx-xxxxx`).
    code: String,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct SecondFactorResponse {
    user: UserBody,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct PendingSignIn {
    /// The account has an authenticator app (the code form is shown).
    totp_enabled: bool,
    /// The account has a passkey for this host (the passkey button is shown).
    passkey_available: bool,
}

/// What the second sign-in step offers for the pending password sign-in held
/// in the `mydia_pending_2fa` cookie (`SessionController.render_totp/3`'s
/// `totp_enabled` and `passkey_available`). 401 `no_pending_sign_in` without
/// the cookie (Elixir redirects silently), `sign_in_expired` when it is
/// invalid or expired.
#[utoipa::path(
    get,
    path = "/session/pending",
    operation_id = "accounts_get_pending_sign_in",
    tag = "accounts",
    responses(
        (status = 200, description = "The second factors the pending account can use", body = PendingSignIn),
        (status = 401, description = "`no_pending_sign_in` without the cookie, `sign_in_expired` when it is invalid or expired", body = ErrorBody),
    )
)]
pub(crate) async fn pending_sign_in(
    State(state): State<AppState>,
    Auth(auth): Auth,
    uri: Uri,
    headers: HeaderMap,
    jar: CookieJar,
) -> Response {
    let Some(pending) = jar.get(PENDING_COOKIE).map(|c| c.value().to_owned()) else {
        // `abandon_totp(conn, :missing)` redirects without a message.
        return ApiError::new(
            ErrorKind::Unauthorized,
            "no_pending_sign_in",
            "No sign-in in progress",
        )
        .into_response();
    };
    let user = match auth.pending_second_factor_user(Some(&pending)).await {
        Ok(user) => user,
        Err(error) => return error.into_response(),
    };
    let passkey_available = match relying_party(&uri, &headers, &state) {
        Some(rp) => {
            match auth
                .accounts()
                .has_passkeys_for_rp(user.id.0, &rp.rp_id)
                .await
            {
                Ok(has) => has,
                Err(error) => return ApiError::from(error).into_response(),
            }
        }
        None => false,
    };
    Json(PendingSignIn {
        totp_enabled: user.totp_enabled_at.is_some(),
        passkey_available,
    })
    .into_response()
}

/// Completes a pending sign-in with a TOTP or recovery code.
#[utoipa::path(
    post,
    path = "/session/totp",
    operation_id = "accounts_second_factor",
    tag = "accounts",
    request_body = CodeRequest,
    responses(
        (status = 200, description = "Signed in", body = SecondFactorResponse),
        (status = 401, description = "Invalid code, or the sign-in expired", body = ErrorBody),
        (status = 429, description = "Too many login attempts", body = ErrorBody),
    )
)]
pub(crate) async fn second_factor(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Json(body): Json<CodeRequest>,
) -> Result<(CookieJar, Json<SecondFactorResponse>), LoginError> {
    let pending = jar.get(PENDING_COOKIE).map(|c| c.value().to_owned());
    let (user_id, token) = auth
        .complete_second_factor(ip, pending.as_deref(), &body.code)
        .await?;
    let user = UserBody::load(auth.accounts(), user_id).await?;
    let secure = secure_cookies(&state);
    Ok((
        jar.add(session_cookie(token, secure))
            .add(expired_cookie(PENDING_COOKIE, secure)),
        Json(SecondFactorResponse { user }),
    ))
}

#[cfg(test)]
mod tests {
    use super::generate_password;

    #[test]
    fn generated_passwords_are_24_url_safe_characters() {
        let p = generate_password();
        assert_eq!(p.len(), 24);
        assert!(
            p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
    }
}
