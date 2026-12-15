//! Browser routes outside `/api` that Elixir served and that bookmarks,
//! scripts and the no-JS login form still use: `GET|POST /auth/local/login`,
//! `POST /auth/login/totp`, `GET /auth/logout`, `GET /auth/auto-login` and
//! `GET /preferences`. Responses are `302 Found` redirects. `GET
//! /auth/login` and `GET /auth/login/totp` are SPA pages.

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Form, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::CookieJar;
use mydia_config::ServerConfig;
use mydia_http::AppState;
use mydia_http::auth::{AuthRejection, CurrentUser, SESSION_COOKIE};
use serde::Deserialize;

use super::{
    Auth, ClientIp, PENDING_COOKIE, expired_cookie, pending_cookie, public_origin, secure_cookies,
    session_cookie,
};
use crate::authn::LoginOutcome;

/// Browser routes, merged at `/`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/local/login", get(local_login_page).post(form_login))
        .route("/auth/login/totp", post(form_totp))
        .route("/auth/logout", get(logout))
        .route("/auth/auto-login", get(auto_login))
        .route("/preferences", get(preferences))
}

/// `302 Found` to `to`.
fn found(to: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to.to_owned())]).into_response()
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
            if let crate::authn::LoginError::Accounts(error) = &err {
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
        Err(err @ crate::authn::LoginError::SignInExpired) => (
            jar.add(expired_cookie(PENDING_COOKIE, secure)),
            found(&format!("/auth/login?error={}", err.code())),
        )
            .into_response(),
        Err(err) => {
            if let crate::authn::LoginError::Accounts(error) = &err {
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
            .add(expired_cookie(PENDING_COOKIE, secure)),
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
