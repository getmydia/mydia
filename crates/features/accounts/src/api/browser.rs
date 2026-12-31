//! Browser routes outside `/api` that Elixir served and that bookmarks,
//! scripts and the no-JS login form still use: `GET|POST /auth/local/login`,
//! `POST /auth/login/totp`, `GET /auth/logout`, `GET /auth/auto-login` and
//! `GET /preferences`. Responses are `302 Found` redirects. `GET
//! /auth/login` and `GET /auth/login/totp` are SPA pages.

use std::collections::HashMap;

use axum::Json;
use axum::Router;
use axum::extract::{Extension, Form, Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::CookieJar;
use chrono::{DateTime, Utc};
use mydia_config::ServerConfig;
use mydia_http::auth::{AuthRejection, CurrentUser, SESSION_COOKIE};
use mydia_http::{AppState, ListenerOrigin};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{
    Auth, BrowserAuth, ClientIp, OIDC_LINK_COOKIE, OIDC_MAX_AGE, OIDC_STATE_COOKIE, PENDING_COOKIE,
    WEBAUTHN_COOKIE, expired_cookie, flash_cookie, flow_cookie, passkey_challenge_cookie,
    pending_cookie, public_origin, relying_party, secure_cookies, session_cookie,
    verify_passkey_challenge,
};
use crate::authn::{LoginError, LoginOutcome};
use crate::oidc::{OIDC_LINK_INTENT, OIDC_STATE, OidcLogin, OidcState, STATE_TTL};
use crate::passkeys::credential_param;
use crate::themes::export_theme;
use crate::{AuthType, OidcError};

/// Browser routes, merged at `/`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/local/login", get(local_login_page).post(form_login))
        .route("/auth/login/totp", post(form_totp))
        .route("/auth/logout", get(logout))
        .route("/auth/auto-login", get(auto_login))
        .route("/preferences", get(preferences))
        .route("/auth/passkey/options", post(passkey_options))
        .route("/auth/passkey/login", post(passkey_login))
        .route(
            "/auth/login/totp/passkey-options",
            post(passkey_second_factor_options),
        )
        .route(
            "/auth/login/totp/passkey",
            post(passkey_second_factor_login),
        )
        .route("/auth/oidc/link", post(oidc_link).delete(oidc_unlink))
        .route("/auth/{provider}", get(oidc_request))
        .route(
            "/auth/{provider}/callback",
            get(oidc_callback).post(oidc_callback_post),
        )
        .route("/admin/themes/{slug}/export.css", get(export_custom_theme))
        .route("/generated/avatars/{name}", get(avatar_file))
}

/// An uploaded avatar. As in Elixir the file is public (its name is random)
/// and cached for a year; a name that is not an avatar's is a 404.
async fn avatar_file(Auth(auth): Auth, Path(name): Path<String>) -> Response {
    let Some(content_type) = crate::avatar::content_type(&name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(auth.accounts().avatar_dir().join(&name)).await {
        Ok(bytes) => (
            [
                (header::CONTENT_TYPE, content_type),
                (header::CACHE_CONTROL, "public, max-age=31536000"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; sandbox",
                ),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `302 Found` to `to`.
fn found(to: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to.to_owned())]).into_response()
}

/// A redirect the client follows with GET. After a DELETE, `fetch` would repeat
/// a 302 with the same method.
fn see_other(to: &str) -> Response {
    (StatusCode::SEE_OTHER, [(header::LOCATION, to.to_owned())]).into_response()
}

/// The Phoenix form's fields. Missing ones are blank, which fails sign-in.
#[derive(Deserialize)]
struct LoginForm {
    #[serde(rename = "user[username]", default)]
    username: String,
    #[serde(rename = "user[password]", default)]
    password: String,
}

/// The origins this server answers on: `http` and `https` over the request's
/// `Host`, plus the configured public origin.
fn own_origins(headers: &HeaderMap, state: &AppState) -> Vec<String> {
    let mut origins = Vec::new();
    if let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
        origins.push(format!("http://{host}"));
        origins.push(format!("https://{host}"));
    }
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    origins.push(public_origin(&server));
    origins
}

/// Login CSRF guard, standing in for Phoenix's `protect_from_forgery` on
/// Elixir's `:browser` pipeline (this route has no form token). Allowed:
/// `Sec-Fetch-Site: same-origin` or `none` (typed URL, bookmark). Without
/// that header (older browsers), `Origin`, or failing that `Referer`, must
/// be one of [`own_origins`]. Anything else, including no header at all, is
/// refused.
fn same_origin(headers: &HeaderMap, state: &AppState) -> bool {
    if let Some(site) = headers.get("sec-fetch-site") {
        return site.to_str().is_ok_and(|s| {
            s.eq_ignore_ascii_case("same-origin") || s.eq_ignore_ascii_case("none")
        });
    }
    let origins = own_origins(headers, state);
    if let Some(origin) = headers.get(header::ORIGIN) {
        return origin
            .to_str()
            .is_ok_and(|o| origins.iter().any(|own| own == o));
    }
    if let Some(referer) = headers.get(header::REFERER).and_then(|v| v.to_str().ok()) {
        return origins.iter().any(|own| {
            referer
                .strip_prefix(own.as_str())
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
    }
    false
}

/// `SessionController.create/2`: like `POST /api/v1/accounts/session`, but
/// answers with redirects: `/` when signed in, `/auth/login/totp` when a
/// second factor is needed, `/auth/login?error=<code>` otherwise. A
/// cross-site post (see [`same_origin`]) is refused with
/// `/auth/login?error=invalid_request` before the credentials are looked at.
async fn form_login(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
    if !same_origin(&headers, &state) {
        return found("/auth/login?error=invalid_request");
    }
    let secure = secure_cookies(&state);
    match auth.login(ip, &form.username, &form.password).await {
        Ok(LoginOutcome::SignedIn { token, .. }) => (
            jar.add(session_cookie(token, secure))
                .add(expired_cookie(PENDING_COOKIE, secure)),
            found("/"),
        )
            .into_response(),
        Ok(LoginOutcome::SecondFactor { pending }) => (
            jar.add(pending_cookie(pending, secure)),
            found("/auth/login/totp"),
        )
            .into_response(),
        Err(err) => {
            if let LoginError::Accounts(error) = &err {
                tracing::error!(%error, "form sign-in failed");
            }
            found(&format!("/auth/login?error={}", err.code()))
        }
    }
}

/// `SessionController.new/2` also answers `GET /auth/local/login`: the SPA's
/// login page, with the query string kept.
async fn local_login_page(RawQuery(query): RawQuery) -> Response {
    match query.filter(|q| !q.is_empty()) {
        Some(q) => found(&format!("/auth/login?{q}")),
        None => found("/auth/login"),
    }
}

/// The Phoenix TOTP form's field. Missing is blank, which is an invalid code.
#[derive(Deserialize)]
struct TotpForm {
    #[serde(rename = "totp[code]", default)]
    code: String,
}

/// `SessionController.totp_create/2`: like `POST
/// /api/v1/accounts/session/totp`, but answers with redirects: `/` when
/// signed in, `/auth/login` without a pending sign-in,
/// `/auth/login?error=sign_in_expired` when it expired, and
/// `/auth/login/totp?error=<code>` for a wrong code or too many attempts.
/// The login-CSRF guard of [`form_login`] applies.
async fn form_totp(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    jar: CookieJar,
    Form(form): Form<TotpForm>,
) -> Response {
    if !same_origin(&headers, &state) {
        return found("/auth/login?error=invalid_request");
    }
    let Some(pending) = jar.get(PENDING_COOKIE).map(|c| c.value().to_owned()) else {
        return found("/auth/login");
    };
    let secure = secure_cookies(&state);
    match auth
        .complete_second_factor(ip, Some(&pending), &form.code)
        .await
    {
        Ok((_, token)) => (
            jar.add(session_cookie(token, secure))
                .add(expired_cookie(PENDING_COOKIE, secure)),
            found("/"),
        )
            .into_response(),
        Err(err @ LoginError::SignInExpired) => (
            jar.add(expired_cookie(PENDING_COOKIE, secure)),
            found(&format!("/auth/login?error={}", err.code())),
        )
            .into_response(),
        Err(err) => {
            if let LoginError::Accounts(error) = &err {
                tracing::error!(%error, "form second factor failed");
            }
            found(&format!("/auth/login/totp?error={}", err.code()))
        }
    }
}

/// `AuthController.logout/2`: clears both cookies and goes home.
async fn logout(State(state): State<AppState>, jar: CookieJar) -> Response {
    let secure = secure_cookies(&state);
    (
        jar.add(expired_cookie(SESSION_COOKIE, secure))
            .add(expired_cookie(PENDING_COOKIE, secure))
            .add(expired_cookie(WEBAUTHN_COOKIE, secure))
            .add(expired_cookie(OIDC_STATE_COOKIE, secure))
            .add(expired_cookie(OIDC_LINK_COOKIE, secure)),
        found("/"),
    )
        .into_response()
}

/// `AuthController.auto_login/2`: a valid access token for an existing user
/// becomes the session cookie.
async fn auto_login(
    State(state): State<AppState>,
    Auth(auth): Auth,
    jar: CookieJar,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let Some(token) = params.get("token") else {
        return (StatusCode::BAD_REQUEST, "missing token").into_response();
    };
    match auth.access_token_user(token).await {
        Ok(Some(_)) => (
            jar.add(session_cookie(token.clone(), secure_cookies(&state))),
            found("/"),
        )
            .into_response(),
        Ok(None) => found("/?error=invalid_token"),
        Err(error) => {
            tracing::error!(%error, "auto-login failed");
            found("/?error=invalid_token")
        }
    }
}

/// `/preferences` moved into `/profile`.
async fn preferences(user: Result<CurrentUser, AuthRejection>) -> Response {
    match user {
        Ok(_) => found("/profile"),
        Err(_) => found("/auth/login"),
    }
}

/// A JSON error body, as the passkey endpoints answer (`PasskeySession.json_error/3`).
fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// The browser CSRF guard for JSON endpoints: `403` instead of a redirect.
fn csrf_json_guard(headers: &HeaderMap, state: &AppState) -> Option<Response> {
    (!same_origin(headers, state)).then(|| json_error(StatusCode::FORBIDDEN, "Invalid request"))
}

// --- passkeys ---------------------------------------------------------------

/// `PasskeyController.options/2`: passwordless sign-in request options.
async fn passkey_options(
    State(state): State<AppState>,
    Auth(auth): Auth,
    headers: HeaderMap,
    uri: Uri,
    jar: CookieJar,
) -> Response {
    if let Some(response) = csrf_json_guard(&headers, &state) {
        return response;
    }
    if !auth.local_enabled() {
        return json_error(StatusCode::NOT_FOUND, "Passkeys are not available here");
    }
    let Some(rp) = relying_party(&uri, &headers, &state) else {
        return json_error(StatusCode::NOT_FOUND, "Passkeys are not available here");
    };
    let secure = secure_cookies(&state);
    match auth
        .accounts()
        .passkey_authentication_challenge(&rp.rp_id, &rp.origin, None)
        .await
    {
        Ok((challenge, options)) => {
            let cookie = passkey_challenge_cookie(&auth, &challenge, "login", None, secure);
            (jar.add(cookie), Json(json!({"publicKey": options}))).into_response()
        }
        Err(error) => {
            tracing::error!(%error, "could not start a passkey sign-in");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

/// `PasskeyController.login/2`: verifies an assertion and signs the user in.
async fn passkey_login(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<Value>,
) -> Response {
    if let Some(response) = csrf_json_guard(&headers, &state) {
        return response;
    }
    let secure = secure_cookies(&state);
    let clear = jar.clone().add(expired_cookie(WEBAUTHN_COOKIE, secure));
    if !auth.local_enabled() {
        return (
            clear,
            json_error(StatusCode::NOT_FOUND, "Passkeys are not available here"),
        )
            .into_response();
    }
    let Some((challenge, _)) = verify_passkey_challenge(&auth, &jar, "login") else {
        return (
            clear,
            json_error(StatusCode::BAD_REQUEST, "Sign-in expired, please try again"),
        )
            .into_response();
    };
    let credential = credential_param(&body);
    match auth.passkey_login(ip, &challenge, &credential).await {
        Ok((_, token)) => (
            clear.add(session_cookie(token, secure)),
            Json(json!({"redirect": "/"})),
        )
            .into_response(),
        Err(LoginError::RateLimited) => (
            clear,
            json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many login attempts. Please try again later.",
            ),
        )
            .into_response(),
        Err(LoginError::InvalidPasskey) => (
            clear,
            json_error(StatusCode::UNAUTHORIZED, "Passkey not recognised"),
        )
            .into_response(),
        Err(error) => {
            if let LoginError::Accounts(inner) = &error {
                tracing::error!(%inner, "passkey sign-in failed");
            }
            (
                clear,
                json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
            )
                .into_response()
        }
    }
}

/// `SessionController.totp_passkey_options/2`: request options for using a
/// passkey as the second factor of a pending sign-in.
async fn passkey_second_factor_options(
    State(state): State<AppState>,
    Auth(auth): Auth,
    headers: HeaderMap,
    uri: Uri,
    jar: CookieJar,
) -> Response {
    if let Some(response) = csrf_json_guard(&headers, &state) {
        return response;
    }
    let Some(rp) = relying_party(&uri, &headers, &state) else {
        return json_error(StatusCode::NOT_FOUND, "Sign-in expired, please try again");
    };
    let pending = jar.get(PENDING_COOKIE).map(|c| c.value().to_owned());
    let user = match auth.pending_second_factor_user(pending.as_deref()).await {
        Ok(user) => user,
        Err(LoginError::Accounts(error)) => {
            tracing::error!(%error, "could not load a pending second factor");
            return json_error(StatusCode::NOT_FOUND, "Sign-in expired, please try again");
        }
        Err(_) => {
            return json_error(StatusCode::NOT_FOUND, "Sign-in expired, please try again");
        }
    };
    let secure = secure_cookies(&state);
    match auth
        .accounts()
        .passkey_authentication_challenge(&rp.rp_id, &rp.origin, Some(user.id.0))
        .await
    {
        Ok((challenge, options)) => {
            let cookie = passkey_challenge_cookie(
                &auth,
                &challenge,
                "second_factor",
                Some(user.id.0),
                secure,
            );
            (jar.add(cookie), Json(json!({"publicKey": options}))).into_response()
        }
        Err(error) => {
            tracing::error!(%error, "could not start a passkey second factor");
            json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

/// `SessionController.totp_passkey/2`: completes a pending sign-in with a
/// passkey assertion.
async fn passkey_second_factor_login(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<Value>,
) -> Response {
    let Some(response) = csrf_json_guard(&headers, &state) else {
        return passkey_second_factor_verify(&state, &auth, ip, &jar, &body).await;
    };
    response
}

async fn passkey_second_factor_verify(
    state: &AppState,
    auth: &crate::authn::AccountsAuthenticator,
    ip: std::net::IpAddr,
    jar: &CookieJar,
    body: &Value,
) -> Response {
    let secure = secure_cookies(state);
    let clear = jar.clone().add(expired_cookie(WEBAUTHN_COOKIE, secure));
    let challenge = verify_passkey_challenge(auth, jar, "second_factor");
    let pending = jar.get(PENDING_COOKIE).map(|c| c.value().to_owned());
    let (Some((challenge, _)), Some(pending)) = (challenge, pending) else {
        return (
            clear,
            json_error(StatusCode::BAD_REQUEST, "Sign-in expired, please try again"),
        )
            .into_response();
    };
    let credential = credential_param(body);
    match auth
        .passkey_second_factor(ip, Some(&pending), &challenge, &credential)
        .await
    {
        Ok((_, token)) => (
            clear
                .add(session_cookie(token, secure))
                .add(expired_cookie(PENDING_COOKIE, secure)),
            Json(json!({"redirect": "/"})),
        )
            .into_response(),
        Err(LoginError::RateLimited) => (
            clear,
            json_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many login attempts. Please try again later.",
            ),
        )
            .into_response(),
        Err(LoginError::InvalidPasskey) => (
            clear,
            json_error(StatusCode::UNAUTHORIZED, "Passkey not recognised"),
        )
            .into_response(),
        Err(LoginError::SignInExpired) => (
            clear,
            json_error(StatusCode::BAD_REQUEST, "Sign-in expired, please try again"),
        )
            .into_response(),
        Err(error) => {
            if let LoginError::Accounts(inner) = &error {
                tracing::error!(%inner, "passkey second factor failed");
            }
            (
                clear,
                json_error(StatusCode::INTERNAL_SERVER_ERROR, "internal error"),
            )
                .into_response()
        }
    }
}

// --- OIDC -------------------------------------------------------------------

fn verified_link_intent(
    auth: &crate::authn::AccountsAuthenticator,
    jar: &CookieJar,
) -> Option<(Uuid, i64)> {
    let token = jar.get(OIDC_LINK_COOKIE)?.value();
    let claims = auth
        .issuer()
        .verify_typed(token, OIDC_LINK_INTENT, auth.now())
        .ok()?;
    let user_id = Uuid::parse_str(&claims.sub).ok()?;
    let issued_at = claims.extra.get("issued_at").and_then(Value::as_i64)?;
    Some((user_id, issued_at))
}

fn verified_oidc_state(
    auth: &crate::authn::AccountsAuthenticator,
    jar: &CookieJar,
) -> Option<OidcState> {
    let token = jar.get(OIDC_STATE_COOKIE)?.value();
    let claims = auth
        .issuer()
        .verify_typed(token, OIDC_STATE, auth.now())
        .ok()?;
    OidcState::from_claims(&claims)
}

fn clear_oidc_cookies(jar: CookieJar, secure: bool) -> CookieJar {
    jar.add(expired_cookie(OIDC_STATE_COOKIE, secure))
        .add(expired_cookie(OIDC_LINK_COOKIE, secure))
}

// Failures redirect with `?error=<code>`; the SPA's `authErrorMessage` renders
// Elixir's flash text for each code. A failure Ueberauth describes from the
// provider's error also carries `AuthController.format_errors/1`'s text in the
// signed `mydia_flash` cookie, which the login page reads through
// `GET /api/v1/accounts/flash` and clears.
fn oidc_error_response(
    auth: &crate::authn::AccountsAuthenticator,
    jar: &CookieJar,
    secure: bool,
    code: &str,
    detail: Option<String>,
    target: &str,
) -> Response {
    let jar = clear_oidc_cookies(jar.clone(), secure);
    let jar = match detail {
        Some(detail) => jar.add(flash_cookie(auth, detail, secure)),
        None => jar,
    };
    (jar, found(&format!("{target}?error={code}"))).into_response()
}

fn oidc_failure_response(
    auth: &crate::authn::AccountsAuthenticator,
    jar: &CookieJar,
    secure: bool,
    error: &OidcError,
    target: &str,
) -> Response {
    oidc_error_response(auth, jar, secure, error.code(), error.detail(), target)
}

/// `GET /auth/:provider`: redirects to the identity provider with state,
/// nonce and PKCE.
async fn oidc_request(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(provider): Path<String>,
    listener: Option<Extension<ListenerOrigin>>,
    jar: CookieJar,
) -> Response {
    let cfg = auth.oidc().config();
    let secure = secure_cookies(&state);
    let has_intent = jar.get(OIDC_LINK_COOKIE).is_some();
    let target = if has_intent {
        "/profile"
    } else {
        "/auth/login"
    };
    if provider != "oidc" || !cfg.configured() {
        return oidc_error_response(&auth, &jar, secure, "oidc_not_configured", None, target);
    }
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    let redirect_uri = cfg.redirect_uri(&server, listener.as_deref(), &provider);
    let now = auth.now();
    match auth
        .oidc()
        .begin_authorization(&cfg, &provider, &redirect_uri, now)
        .await
    {
        Ok(start) => {
            let token = auth
                .issuer()
                .issue_typed(
                    OIDC_STATE,
                    Uuid::nil(),
                    start.state.claims(),
                    STATE_TTL,
                    now,
                )
                .0;
            let cookie = flow_cookie(OIDC_STATE_COOKIE, token, OIDC_MAX_AGE, secure);
            (jar.add(cookie), found(&start.url)).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "OIDC authorization request failed");
            oidc_failure_response(&auth, &jar, secure, &error, target)
        }
    }
}

/// `GET /auth/:provider/callback`: parses the query string.
async fn oidc_callback(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(provider): Path<String>,
    listener: Option<Extension<ListenerOrigin>>,
    jar: CookieJar,
    RawQuery(query): RawQuery,
) -> Response {
    let params: HashMap<String, String> =
        url::form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes())
            .into_owned()
            .collect();
    handle_oidc_callback(&state, &auth, &provider, listener.as_deref(), jar, params).await
}

/// `POST /auth/:provider/callback`: the `form_post` response mode.
async fn oidc_callback_post(
    State(state): State<AppState>,
    Auth(auth): Auth,
    Path(provider): Path<String>,
    listener: Option<Extension<ListenerOrigin>>,
    jar: CookieJar,
    Form(params): Form<HashMap<String, String>>,
) -> Response {
    handle_oidc_callback(&state, &auth, &provider, listener.as_deref(), jar, params).await
}

async fn handle_oidc_callback(
    state: &AppState,
    auth: &crate::authn::AccountsAuthenticator,
    provider: &str,
    listener: Option<&ListenerOrigin>,
    jar: CookieJar,
    params: HashMap<String, String>,
) -> Response {
    let secure = secure_cookies(state);
    let has_intent = jar.get(OIDC_LINK_COOKIE).is_some();
    let intent = verified_link_intent(auth, &jar);
    let target = if has_intent {
        "/profile"
    } else {
        "/auth/login"
    };
    let cfg = auth.oidc().config();
    let server = state
        .config
        .current()
        .section::<ServerConfig>()
        .unwrap_or_default();
    if provider != "oidc" || !cfg.configured() {
        // No strategy runs, so `callback/2`'s last clause answers
        // "Authentication failed. Please try again."
        return oidc_error_response(auth, &jar, secure, "oidc_failed", None, target);
    }
    if let Some(error) = params.get("error") {
        tracing::warn!(
            error,
            description = params.get("error_description").map(String::as_str),
            "OIDC provider returned an error"
        );
        // A provider error carries no `code`: `:missing_code`.
        return oidc_error_response(auth, &jar, secure, "oidc_missing_code", None, target);
    }
    let now = auth.now();
    // `claims_from_params` runs before `validate_state`.
    let Some(code) = params.get("code").filter(|code| !code.is_empty()) else {
        return oidc_error_response(auth, &jar, secure, "oidc_missing_code", None, target);
    };
    let Some(oidc_state) = verified_oidc_state(auth, &jar) else {
        return oidc_error_response(auth, &jar, secure, "oidc_invalid_state", None, target);
    };
    if params.get("state").map(String::as_str) != Some(oidc_state.state.as_str()) {
        return oidc_error_response(auth, &jar, secure, "oidc_invalid_state", None, target);
    }
    let redirect_uri = cfg.redirect_uri(&server, listener, provider);
    if oidc_state.redirect_uri != redirect_uri || oidc_state.provider != provider {
        return oidc_error_response(auth, &jar, secure, "oidc_invalid_state", None, target);
    }
    let login = match auth
        .oidc()
        .complete_authorization(&cfg, provider, &redirect_uri, &oidc_state, code, now)
        .await
    {
        Ok(login) => login,
        Err(error) => {
            tracing::warn!(%error, "OIDC callback failed");
            return oidc_failure_response(auth, &jar, secure, &error, target);
        }
    };
    if has_intent {
        return complete_oidc_link(auth, jar, secure, intent, &login.sub, now).await;
    }
    complete_oidc_sign_in(auth, jar, secure, login, target).await
}

/// Links the verified OIDC identity to the account that asked for it, only
/// while that account is still the signed-in one.
async fn complete_oidc_link(
    auth: &crate::authn::AccountsAuthenticator,
    jar: CookieJar,
    secure: bool,
    intent: Option<(Uuid, i64)>,
    sub: &str,
    now: DateTime<Utc>,
) -> Response {
    let target = "/profile";
    let Some((intent_user_id, issued_at)) = intent else {
        return oidc_error_response(auth, &jar, secure, "oidc_link_expired", None, target);
    };
    if now.timestamp().saturating_sub(issued_at) > STATE_TTL.num_seconds() {
        tracing::info!(
            user_id = %intent_user_id,
            "OIDC link not completed: expired"
        );
        return oidc_error_response(auth, &jar, secure, "oidc_link_expired", None, target);
    }
    let session_user = match jar.get(SESSION_COOKIE).map(|c| c.value().to_owned()) {
        Some(token) => auth.access_token_user(&token).await.ok().flatten(),
        None => None,
    };
    let Some(session_user_id) = session_user else {
        tracing::info!("OIDC link not completed: no session");
        return oidc_error_response(auth, &jar, secure, "oidc_link_expired", None, target);
    };
    if session_user_id != intent_user_id {
        tracing::info!("OIDC link not completed: user mismatch");
        return oidc_error_response(auth, &jar, secure, "oidc_link_expired", None, target);
    }
    match auth
        .accounts()
        .link_oidc_identity(intent_user_id, sub, "oidc")
        .await
    {
        Ok(_) => (clear_oidc_cookies(jar, secure), found("/profile")).into_response(),
        Err(error) => {
            tracing::warn!(%error, "OIDC link failed");
            oidc_failure_response(auth, &jar, secure, &error, target)
        }
    }
}

async fn complete_oidc_sign_in(
    auth: &crate::authn::AccountsAuthenticator,
    jar: CookieJar,
    secure: bool,
    login: OidcLogin,
    target: &str,
) -> Response {
    match auth
        .accounts()
        .upsert_user_from_oidc(&login.sub, "oidc", login.attrs)
        .await
    {
        Ok(user) => {
            if let Err(error) = auth.accounts().record_login(user.id).await {
                tracing::error!(%error, "could not record an OIDC login");
                return oidc_error_response(auth, &jar, secure, "internal", None, target);
            }
            let token = auth.issue_session(user.id);
            let jar = clear_oidc_cookies(jar, secure)
                .add(session_cookie(token, secure))
                .add(expired_cookie(PENDING_COOKIE, secure));
            (jar, found("/")).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, "OIDC sign-in failed");
            oidc_failure_response(auth, &jar, secure, &error, target)
        }
    }
}

/// `POST /auth/oidc/link`: records who asked to link, then starts the normal
/// OIDC flow.
async fn oidc_link(
    State(state): State<AppState>,
    Auth(auth): Auth,
    BrowserAuth(auth_result): BrowserAuth,
    headers: HeaderMap,
    jar: CookieJar,
) -> Response {
    if !same_origin(&headers, &state) {
        return found("/auth/login?error=invalid_request");
    }
    let Ok(Some(principal)) = auth_result else {
        return found("/auth/login");
    };
    let cfg = auth.oidc().config();
    if !cfg.configured() {
        return found("/profile?error=oidc_not_configured");
    }
    let user = match auth.accounts().get_user(principal.user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return found("/auth/login"),
        Err(error) => {
            tracing::error!(%error, "could not load the linking user");
            return found("/profile?error=internal");
        }
    };
    if user.auth_type != AuthType::Local {
        return found("/profile?error=oidc_already_linked");
    }
    let secure = secure_cookies(&state);
    let now = auth.now();
    let mut extra = Map::new();
    extra.insert("issued_at".into(), Value::from(now.timestamp()));
    let token = auth
        .issuer()
        .issue_typed(OIDC_LINK_INTENT, principal.user_id, extra, STATE_TTL, now)
        .0;
    let cookie = flow_cookie(OIDC_LINK_COOKIE, token, OIDC_MAX_AGE, secure);
    (jar.add(cookie), found("/auth/oidc")).into_response()
}

/// `DELETE /auth/oidc/link`: detaches SSO from the signed-in account.
async fn oidc_unlink(
    State(state): State<AppState>,
    Auth(auth): Auth,
    BrowserAuth(auth_result): BrowserAuth,
    headers: HeaderMap,
) -> Response {
    if !same_origin(&headers, &state) {
        return see_other("/auth/login?error=invalid_request");
    }
    let Ok(Some(principal)) = auth_result else {
        return see_other("/auth/login");
    };
    match auth
        .accounts()
        .unlink_oidc_identity(principal.user_id, auth.local_enabled())
        .await
    {
        Ok(_) | Err(OidcError::NotLinked) => see_other("/profile"),
        Err(error) => {
            tracing::warn!(%error, "OIDC unlink refused");
            see_other(&format!("/profile?error={}", error.code()))
        }
    }
}

// --- custom themes ----------------------------------------------------------

/// `GET /admin/themes/:slug/export.css`: downloads an imported theme as
/// daisyUI theme CSS (admins only).
async fn export_custom_theme(
    Auth(auth): Auth,
    BrowserAuth(auth_result): BrowserAuth,
    Path(slug): Path<String>,
) -> Response {
    let Ok(Some(principal)) = auth_result else {
        return found("/auth/login");
    };
    if !principal.is_admin() {
        return found("/");
    }
    match auth.accounts().custom_theme_by_slug(&slug).await {
        Ok(Some(theme)) => {
            let body = export_theme(&theme);
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "text/css".to_owned()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"{}.css\"", theme.slug),
                    ),
                ],
                body,
            )
                .into_response()
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned())],
            "<!DOCTYPE html><html><head><title>404</title></head><body><h1>Not Found</h1></body></html>",
        )
            .into_response(),
        Err(error) => {
            tracing::error!(%error, "could not export a custom theme");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8".to_owned())],
                "internal error",
            )
                .into_response()
        }
    }
}
