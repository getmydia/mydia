//! The dashboards' sign-in: GitHub, for members of the `getmydia`
//! organization, in place of the Elixir relay's `dashboard_basic_auth/2`.
//!
//! The relay holds no GitHub credentials and no sessions. It asks the
//! `oauth2-proxy` that already guards `mydia.dev` (`auth.mydia.dev`,
//! `infra/kubernetes/apps/oauth2-proxy`) about each request, passing on the
//! caller's cookies: `GET /oauth2/auth` answers 202 for a live session and 401
//! without one. The proxy restricts sign-in to the organization, and its
//! cookie covers every `mydia.dev` host.
//!
//! The relay asks, rather than an ingress in front of it, because the relay
//! routes a dashboard path however it is spelled (`//installs`) and shares
//! `/feedback` with a public API: a rule on the path outside it could miss a
//! spelling, this cannot.

use axum::extract::{Request, State};
use axum::http::header::{ACCEPT, COOKIE, HOST, LOCATION};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::Response;
use url::Url;

use crate::AppState;
use crate::config::DashboardAuth;
use crate::ops::middleware::prefers_html;
use crate::ops::{bare_response, text_response};
use crate::upstream::Upstream;

/// The only answer that lets a request in. A 200 is not enough: any web page
/// gives one, so a wrong `DASHBOARD_AUTH_URL` would open the dashboards.
const SIGNED_IN: u16 = 202;

/// Who may see the dashboards, from [`DashboardAuth`].
#[derive(Debug, Clone)]
pub enum Gate {
    /// Whoever the proxy knows.
    Proxy { check: Upstream, sign_in_url: Url },
    /// Everyone (a dev relay with nothing configured).
    Open,
    /// Nobody: the sign-in is not configured.
    Closed,
}

impl Gate {
    pub fn new(config: &DashboardAuth) -> Gate {
        match config {
            DashboardAuth::Proxy {
                check_url,
                sign_in_url,
            } => Gate::Proxy {
                check: Upstream::sign_in_check(check_url),
                sign_in_url: sign_in_url.clone(),
            },
            DashboardAuth::Open => Gate::Open,
            DashboardAuth::Closed => Gate::Closed,
        }
    }
}

/// The layer: the request goes on with a live session. Without one a browser
/// is sent to sign in and any other client gets a 401 saying where to.
/// Whatever keeps the relay from asking is a 503, never a way in.
pub async fn require_sign_in(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let (check, sign_in_url) = match state.dashboard_gate.as_ref() {
        Gate::Open => return next.run(req).await,
        Gate::Closed => return unavailable("Dashboard sign-in is not configured\n"),
        Gate::Proxy { check, sign_in_url } => (check, sign_in_url),
    };
    let Some(cookies) = cookies(req.headers()) else {
        return sign_in(&state, sign_in_url, &req);
    };
    let headers = HeaderMap::from_iter([(COOKIE, cookies)]);
    match check.get("", &[], headers).await.map(|reply| reply.status) {
        Ok(SIGNED_IN) => next.run(req).await,
        Ok(401) => sign_in(&state, sign_in_url, &req),
        Ok(403) => text_response(StatusCode::FORBIDDEN, "Not allowed\n"),
        Ok(status) => {
            tracing::error!(status, "unexpected answer from the dashboard sign-in");
            unavailable("Dashboard sign-in is unavailable\n")
        }
        Err(error) => {
            tracing::error!(%error, "the dashboard sign-in cannot be reached");
            unavailable("Dashboard sign-in is unavailable\n")
        }
    }
}

/// The request's cookies as one header: HTTP/2 may split them over several.
fn cookies(headers: &HeaderMap) -> Option<HeaderValue> {
    let all: Vec<&[u8]> = headers
        .get_all(COOKIE)
        .iter()
        .map(HeaderValue::as_bytes)
        .collect();
    if all.is_empty() {
        return None;
    }
    HeaderValue::from_bytes(&all.join(&b"; "[..])).ok()
}

/// Sends a browser to GitHub and back to the page it asked for; anything
/// else gets a 401.
fn sign_in(state: &AppState, sign_in_url: &Url, req: &Request) -> Response {
    let mut url = sign_in_url.clone();
    url.query_pairs_mut().append_pair(
        "rd",
        &format!(
            "{}{}",
            origin(state, req.headers()),
            return_path(req.method(), req.uri())
        ),
    );
    if prefers_html(req.headers().get(ACCEPT))
        && let Ok(location) = HeaderValue::from_str(url.as_str())
    {
        let mut resp = bare_response(StatusCode::SEE_OTHER, "");
        resp.headers_mut().insert(LOCATION, location);
        return resp;
    }
    text_response(
        StatusCode::UNAUTHORIZED,
        format!("Sign in with GitHub: {url}\n"),
    )
}

/// The relay's public origin: `PHX_HOST`, whose cookies the proxy's session
/// covers whatever other name the relay was reached by, else (a dev relay)
/// the request's own host.
fn origin(state: &AppState, headers: &HeaderMap) -> String {
    match &state.config.phx_host {
        Some(host) => format!("https://{host}"),
        None => format!(
            "http://{}",
            headers
                .get(HOST)
                .and_then(|host| host.to_str().ok())
                .unwrap_or("localhost")
        ),
    }
}

/// Where to come back to: the page itself, or for a form (`POST
/// /feedback/1/read`), which cannot be replayed, the dashboard it is on.
fn return_path(method: &Method, uri: &Uri) -> String {
    if method == Method::POST {
        let dashboard = uri.path().trim_start_matches('/').split('/').next();
        return format!("/{}", dashboard.unwrap_or_default());
    }
    uri.path_and_query()
        .map_or_else(|| uri.path().to_owned(), ToString::to_string)
}

fn unavailable(message: &'static str) -> Response {
    text_response(StatusCode::SERVICE_UNAVAILABLE, message)
}
