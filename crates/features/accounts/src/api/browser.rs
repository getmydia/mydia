//! Browser routes outside `/api` that Elixir served and that bookmarks,
//! scripts and the no-JS login form still use: `POST /auth/local/login`,
//! `GET /auth/logout`, `GET /auth/auto-login` and `GET /preferences`.
//! Responses are `302 Found` redirects.

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Form, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::cookie::CookieJar;
use mydia_http::AppState;
use mydia_http::auth::{AuthRejection, CurrentUser, SESSION_COOKIE};
use serde::Deserialize;

use super::{
    Auth, ClientIp, PENDING_COOKIE, expired_cookie, pending_cookie, secure_cookies, session_cookie,
};
use crate::authn::LoginOutcome;

/// Browser routes, merged at `/`.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/local/login", post(form_login))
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

/// `SessionController.create/2`: like `POST /api/v1/accounts/session`, but
/// answers with redirects: `/` when signed in, `/auth/login/totp` when a
/// second factor is needed, `/auth/login?error=<code>` otherwise.
async fn form_login(
    State(state): State<AppState>,
    Auth(auth): Auth,
    ClientIp(ip): ClientIp,
    jar: CookieJar,
    Form(form): Form<LoginForm>,
) -> Response {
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
