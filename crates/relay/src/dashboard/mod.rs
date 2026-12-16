//! `MetadataRelayWeb.Router`'s own routes: the maintainer dashboards and
//! `GET /logs/raw`, each behind the dashboard's basic auth.
//!
//! Elixir pipes the pages through `:browser` then `:authed_dashboard`, and
//! `/logs/raw` through `:authed_dashboard` only. Here, outermost first:
//!
//! - pages: [`browser::accepts_html`] (`accepts(["html"])`),
//!   [`csrf::guard`] (in place of `protect_from_forgery`),
//!   [`browser::secure_headers`] (`put_secure_browser_headers`), then
//!   [`auth::basic_auth`];
//! - `/logs/raw`: [`auth::basic_auth`].
//!
//! The layers are route layers on each method router, so a request whose
//! method no dashboard route takes never runs them: `build_app` hands it to
//! the API router, as Phoenix's `forward "/"` does (`POST /feedback` is the
//! API's feedback submission).
//!
//! Pages render askama templates (`crates/relay/templates/`) extending
//! `app.html` (`Layouts.app/1` inside the root layout `layout.html`), styled by
//! the Elixir-built Tailwind CSS [`assets`] serves. Not ported: the `LiveView`
//! client and socket, the session cookie and its CSRF token.

pub mod assets;
pub mod auth;
pub mod browser;
pub mod csrf;
pub mod feedback;
pub mod installs;
pub mod logs;
pub mod logs_raw;

use askama::Template;
use axum::Router;
use axum::body::Body;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{from_fn, from_fn_with_state};
use axum::response::Response;
use axum::routing::{get, post};

use crate::AppState;
use crate::ops::bandit::plug_reason_phrase;

/// `text/html` as `put_resp_content_type("text/html")` writes it.
pub const HTML: &str = "text/html; charset=utf-8";

/// The flash messages `Layouts.app/1` shows above a page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Flash {
    pub error: Option<String>,
    pub info: Option<String>,
}

/// Every dashboard route, with its pipeline. Pages go in [`pages`]; plain
/// routes behind the auth alone in [`plain`].
pub fn routes(state: &AppState) -> Router<AppState> {
    let pages = pages()
        .route_layer(from_fn_with_state(state.clone(), auth::basic_auth))
        .route_layer(from_fn(browser::secure_headers))
        .route_layer(from_fn(csrf::guard))
        .route_layer(from_fn(browser::accepts_html));
    let plain = plain().route_layer(from_fn_with_state(state.clone(), auth::basic_auth));
    pages.merge(plain)
}

/// The HTML pages (`live` routes and `ErrorTracker`'s dashboard). Task 24
/// replaces the `/errors` placeholders.
fn pages() -> Router<AppState> {
    Router::new()
        .route("/errors", get(placeholder("Errors")))
        .route("/errors/{id}", get(placeholder("Errors")))
        .route("/errors/{id}/{occurrence_id}", get(placeholder("Errors")))
        .route("/feedback", get(feedback::index))
        .route("/feedback/{id}/read", post(feedback::mark_read))
        .route("/feedback/{id}/archive", post(feedback::archive))
        .route("/feedback/{id}/github-ref", post(feedback::save_github_ref))
        .route("/installs", get(installs::index))
        .route("/logs", get(logs::index))
        .route("/logs/devices/{device_id}", get(logs::device))
}

/// Routes behind the dashboard auth only.
fn plain() -> Router<AppState> {
    Router::new().route("/logs/raw", get(logs_raw::show))
}

#[derive(Template)]
#[template(path = "placeholder.html")]
struct Placeholder {
    page_title: Option<String>,
    flash: Flash,
}

fn placeholder(title: &'static str) -> impl Fn() -> std::future::Ready<Response> + Clone {
    move || {
        std::future::ready(render(
            StatusCode::OK,
            &Placeholder {
                page_title: Some(title.to_owned()),
                flash: Flash::default(),
            },
        ))
    }
}

/// A rendered page as an HTML response; a template that fails to render is
/// the 500 page.
pub fn render(status: StatusCode, page: &impl Template) -> Response {
    match page.render() {
        Ok(html) => {
            let mut resp = Response::new(Body::from(html));
            *resp.status_mut() = status;
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(HTML));
            resp
        }
        Err(error) => {
            tracing::error!(%error, "dashboard template failed to render");
            error_page(StatusCode::INTERNAL_SERVER_ERROR, true)
        }
    }
}

#[derive(Template)]
#[template(path = "404.html")]
pub struct NotFoundPage;

#[derive(Template)]
#[template(path = "500.html")]
pub struct ServerErrorPage;

/// `Plug.Conn.Status.reason_phrase/1`, which Phoenix's
/// `status_message_from_template/1` gives.
pub fn status_message(status: StatusCode) -> String {
    plug_reason_phrase(status)
        .map(|phrase| String::from_utf8_lossy(phrase).into_owned())
        .or_else(|| status.canonical_reason().map(str::to_owned))
        .unwrap_or_default()
}

/// The error Phoenix renders for an exception with status `status`
/// (`render_errors`): `MetadataRelayWeb.ErrorHTML` when the caller prefers
/// HTML (the 404 and 500 pages, else the status message), otherwise
/// `MetadataRelayWeb.ErrorJSON`'s `{"error": <status message>}`.
/// `cache-control` is Plug's default; the endpoint's layers replace it.
pub fn error_page(status: StatusCode, html: bool) -> Response {
    let (content_type, body) = if html {
        let page = match status {
            StatusCode::NOT_FOUND => NotFoundPage.render().ok(),
            StatusCode::INTERNAL_SERVER_ERROR => ServerErrorPage.render().ok(),
            _ => None,
        };
        (HTML, page.unwrap_or_else(|| status_message(status)))
    } else {
        (
            "application/json; charset=utf-8",
            serde_json::json!({"error": status_message(status)}).to_string(),
        )
    };
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = status;
    let headers = resp.headers_mut();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("max-age=0, private, must-revalidate"),
    );
    resp
}
