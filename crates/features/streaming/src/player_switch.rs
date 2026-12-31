//! The `ENABLE_PLAYER` switch (`Mydia.Player.enabled?/0`, `Plugs.RequirePlayer`).
//!
//! Like Elixir's, the switch is read once from the process environment and
//! sits outside the layered config. `false` or `0` turn the player off; unset
//! or empty means on. Elixir refuses to boot on any other value; here such a
//! value logs an error and turns the player off, because a typo in the switch
//! must not leave the player running.

use std::cell::Cell;
use std::pin::Pin;
use std::sync::OnceLock;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;

const DISABLED_BODY: &str = r#"{"errors":[{"message":"The player is disabled on this server.","extensions":{"code":"PLAYER_DISABLED"}}]}"#;

static FROM_ENV: OnceLock<bool> = OnceLock::new();

thread_local! {
    static OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Parses an `ENABLE_PLAYER` value: `true`/`1` on, `false`/`0` off, unset or
/// empty on.
pub fn parse(value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("" | "true" | "1") => Ok(true),
        Some("false" | "0") => Ok(false),
        Some(other) => Err(format!(
            "ENABLE_PLAYER must be one of true, false, 1 or 0, got: {other:?}"
        )),
    }
}

/// Whether the player is on for this process.
pub fn enabled() -> bool {
    if let Some(forced) = OVERRIDE.with(Cell::get) {
        return forced;
    }
    *FROM_ENV.get_or_init(
        || match parse(std::env::var("ENABLE_PLAYER").ok().as_deref()) {
            Ok(on) => on,
            Err(message) => {
                tracing::error!("{message}; the player is off");
                false
            }
        },
    )
}

/// Forces [`enabled`] for the calling thread only (tests run a current-thread
/// runtime, so it covers their requests without touching other tests).
#[doc(hidden)]
pub fn set_for_test(on: bool) {
    OVERRIDE.with(|o| o.set(Some(on)));
}

/// Whether `path` belongs to a player surface: `/player`, `/api/graphql`
/// (and `/api/graphiql`), `/api/v1/{stream,hls,playback,download}`,
/// `/api/v1/media/:id/thumbnails*`, `/api/player/v1`, and what the player's
/// own pages and the pre-transcode menu call: `/api/v1/remote-access` and
/// `/api/v1/streaming/{dashboard,jobs,items,files}`. Prefixes match whole
/// path segments, as `Plug.Router` scopes do.
///
/// `/api/v1/remote-access/tailscale` opens the web interface, not the player,
/// so it is not one of them.
///
/// Stream links (`/api/v1/streaming/stream-link` and `/stream/:token/:name`)
/// are not among them: they are for VLC, mpv and the like, as in Elixir.
pub fn is_player_path(path: &str) -> bool {
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    match (segments.next(), segments.next(), segments.next()) {
        (Some("player"), ..)
        | (Some("api"), Some("graphql" | "graphiql"), _)
        | (Some("api"), Some("v1"), Some("stream" | "hls" | "playback" | "download"))
        | (Some("api"), Some("player"), Some("v1")) => true,
        (Some("api"), Some("v1"), Some("remote-access")) => segments.next() != Some("tailscale"),
        (Some("api"), Some("v1"), Some("streaming")) => {
            matches!(
                segments.next(),
                Some("dashboard" | "jobs" | "items" | "files")
            )
        }
        (Some("api"), Some("v1"), Some("media")) => {
            let _id = segments.next();
            segments.next().is_some_and(|s| s.starts_with("thumbnails"))
        }
        _ => false,
    }
}

/// The 404 `RequirePlayer` answers: a GraphQL-shaped JSON body under `/api`
/// (which the player already parses), plain text elsewhere.
fn refuse(path: &str) -> Response {
    let (content_type, body) = if path == "/api" || path.starts_with("/api/") {
        ("application/json", DISABLED_BODY)
    } else {
        ("text/plain", "Not Found")
    };
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = StatusCode::NOT_FOUND;
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(content_type),
    );
    response
}

type GateFuture = Pin<Box<dyn Future<Output = Response> + Send>>;
type Gate = fn(Request, Next) -> GateFuture;

fn gate(request: Request, next: Next) -> GateFuture {
    Box::pin(async move {
        if !enabled() && is_player_path(request.uri().path()) {
            return refuse(request.uri().path());
        }
        next.run(request).await
    })
}

/// A layer that answers 404 for every player path while the player is off.
/// The server applies it over the assembled router, so a slice's player
/// routes need no gate of their own.
pub fn layer() -> middleware::FromFnLayer<Gate, (), (Request,)> {
    middleware::from_fn(gate as Gate)
}
