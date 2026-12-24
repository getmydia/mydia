//! The Flutter web player at `/player` (`PlayerController`, `Plug.Static` for
//! `priv/static/player`, `MydiaWeb.PlayerAssets`).
//!
//! The build directory is `MYDIA_PLAYER_WEB_DIR`, else `player/` beside the
//! executable, where the release archives put it. Without an `index.html`
//! there, every path is 404. A file that exists in the build is served
//! as a static asset with `cache-control: no-cache` and a content-hash `ETag`
//! (Flutter does not content-hash its output, so the bundle can only be cached
//! against a validator). Anything else, and `/player` itself, is the shell:
//! `index.html` with the signed-in user's `window.mydiaConfig` injected, which
//! is per-user and so `no-store`. As in Elixir, assets are public and only the
//! shell needs a session.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use axum::Router;
use axum::body::Body;
use axum::extract::{FromRequestParts as _, Path as UrlPath, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use mydia_config::SettingKind;
use mydia_http::AppState;
use mydia_http::auth::{
    AuthFailure, AuthRejection, Credentials, MaybeUser, SessionProfile, SessionProfiles,
};
use serde_json::json;
use sha2::{Digest as _, Sha256};

/// Environment variable naming the Flutter web build.
pub const WEB_DIR_ENV: &str = "MYDIA_PLAYER_WEB_DIR";

/// A file whose mtime is younger than this may be rewritten again inside the
/// same second at the same size, so its hash is not memoized yet.
const SETTLE_SECONDS: i64 = 2;

const BOOTSTRAP_TAG: &str = r#"<script src="flutter_bootstrap.js""#;

/// `GET /player` and everything under it.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/player", get(root))
        .route("/player/", get(root))
        .route("/player/{*path}", get(nested))
}

async fn root(State(state): State<AppState>, request: Request) -> Response {
    serve(&state, "", request).await
}

async fn nested(
    State(state): State<AppState>,
    UrlPath(path): UrlPath<String>,
    request: Request,
) -> Response {
    serve(&state, &path, request).await
}

fn web_dir(state: &AppState) -> Option<PathBuf> {
    state
        .config
        .current()
        .resolve("player.web_dir", &SettingKind::String, &[WEB_DIR_ENV])
        .value
        .and_then(|v| v.as_str().map(PathBuf::from))
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| bundled_web_dir().map(Path::to_owned))
}

/// The build a release archive carries. Symlinks are resolved, so a link to
/// the binary from a directory on `PATH` still finds it.
fn bundled_web_dir() -> Option<&'static Path> {
    static DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    DIR.get_or_init(|| web_dir_beside(&std::env::current_exe().ok()?))
        .as_deref()
}

fn web_dir_beside(executable: &Path) -> Option<PathBuf> {
    let executable = std::fs::canonicalize(executable).ok()?;
    Some(executable.parent()?.join("player"))
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

async fn serve(state: &AppState, rel: &str, request: Request) -> Response {
    let (mut parts, _) = request.into_parts();
    let Some(dir) = web_dir(state) else {
        return shell_gate_then(state, &mut parts, None).await;
    };
    let has_index = tokio::fs::metadata(dir.join("index.html"))
        .await
        .is_ok_and(|m| m.is_file());
    if has_index && let Some(file) = asset_path(&dir, rel).await {
        return serve_asset(state, &file, &parts.headers).await;
    }
    shell_gate_then(state, &mut parts, has_index.then_some(dir)).await
}

/// The shell: a signed-in user is required (anonymous is the login redirect),
/// then the build must exist.
async fn shell_gate_then(
    state: &AppState,
    parts: &mut axum::http::request::Parts,
    dir: Option<PathBuf>,
) -> Response {
    let principal = match MaybeUser::from_request_parts(parts, state).await {
        Ok(MaybeUser(principal)) => principal,
        // A stale or invalid session is a sign-in, not an API error.
        Err(AuthRejection::Failure(AuthFailure::InvalidToken | AuthFailure::TokenExpired)) => None,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(principal) = principal else {
        return login_redirect();
    };
    let Some(dir) = dir else {
        return not_found();
    };
    serve_shell(state, &dir, parts, principal.user_id).await
}

fn login_redirect() -> Response {
    // 302, as `Phoenix.Controller.redirect/2`.
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::FOUND;
    response.headers_mut().insert(
        header::LOCATION,
        HeaderValue::from_static("/auth/login?next=/player"),
    );
    response
}

/// The file under `dir` that `rel` names, when it is a regular file other
/// than `index.html`. Anything that climbs out of `dir` names nothing.
async fn asset_path(dir: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel.as_os_str().is_empty()
        || !rel.components().all(|c| matches!(c, Component::Normal(_)))
        || rel.as_os_str().as_encoded_bytes().contains(&0)
        || rel == Path::new("index.html")
    {
        return None;
    }
    let file = dir.join(rel);
    tokio::fs::metadata(&file)
        .await
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|_| file)
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|enc| {
            let mut it = enc.split(';').map(str::trim);
            it.next().is_some_and(|c| c.eq_ignore_ascii_case("gzip"))
                && it
                    .find_map(|p| p.strip_prefix("q="))
                    .is_none_or(|q| q.parse::<f64>().unwrap_or(0.0) > 0.0)
        })
}

async fn serve_asset(state: &AppState, file: &Path, headers: &HeaderMap) -> Response {
    let gz = {
        let mut name = file.as_os_str().to_owned();
        name.push(".gz");
        PathBuf::from(name)
    };
    let (served, gzipped) =
        if accepts_gzip(headers) && tokio::fs::metadata(&gz).await.is_ok_and(|m| m.is_file()) {
            (gz, true)
        } else {
            (file.to_owned(), false)
        };
    let Ok(meta) = tokio::fs::metadata(&served).await else {
        return not_found();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
    let Some(etag) = etag(&served, meta.len(), mtime, state.clock.now().timestamp()).await else {
        return not_found();
    };

    let (status, body) = if if_none_match(headers, &etag) {
        (StatusCode::NOT_MODIFIED, Body::empty())
    } else {
        match tokio::fs::read(&served).await {
            Ok(bytes) => (StatusCode::OK, Body::from(bytes)),
            Err(_) => return not_found(),
        }
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if status == StatusCode::OK {
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type(file)),
        );
        if gzipped {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }
    }
    response
}

/// Whether `If-None-Match` names `etag` (weak comparison, `*` matches).
fn if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == etag)
}

fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "otf" => "font/otf",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

type EtagKey = PathBuf;
type EtagCache = Mutex<HashMap<EtagKey, (u64, i64, String)>>;

fn etag_cache() -> &'static EtagCache {
    static CACHE: std::sync::OnceLock<EtagCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// The quoted first 32 hex characters of the file's SHA-256, memoized by
/// `(len, mtime)`. A file younger than [`SETTLE_SECONDS`] (and one dated in
/// the future is a clock disagreement, not an unsettled file) is hashed
/// outright. `None` when the file cannot be read.
async fn etag(path: &Path, len: u64, mtime: i64, now: i64) -> Option<String> {
    let age = now - mtime;
    let settled = !(0..SETTLE_SECONDS).contains(&age);
    if settled
        && let Some((l, m, tag)) = etag_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(path)
        && (*l, *m) == (len, mtime)
    {
        return Some(tag.clone());
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    let digest = Sha256::digest(&bytes);
    let hex = digest[..16]
        .iter()
        .fold(String::with_capacity(32), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    let tag = format!("\"{hex}\"");

    if settled {
        etag_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_owned(), (len, mtime, tag.clone()));
    }
    Some(tag)
}

async fn serve_shell(
    state: &AppState,
    dir: &Path,
    parts: &axum::http::request::Parts,
    user_id: uuid::Uuid,
) -> Response {
    let Some(profiles) = state.services.get::<dyn SessionProfiles>() else {
        tracing::error!("no SessionProfiles service is registered; cannot serve the player");
        return internal();
    };
    let accept_language = parts
        .headers
        .get(header::ACCEPT_LANGUAGE)
        .and_then(|v| v.to_str().ok());
    let profile = match profiles.profile(user_id, accept_language).await {
        Ok(Some(profile)) => profile,
        // The session names a user that is gone: sign in again.
        Ok(None) => return login_redirect(),
        Err(error) => {
            tracing::error!(%error, "could not load the player user");
            return internal();
        }
    };
    let credentials = Credentials::from_parts(parts);
    let token = credentials
        .session
        .or(credentials.bearer)
        .unwrap_or_else(|| profiles.issue_session_token(user_id));
    let Ok(html) = tokio::fs::read_to_string(dir.join("index.html")).await else {
        return not_found();
    };
    let body = inject_config(&html, &config_json(&token, user_id, &profile));
    let mut response = Response::new(Body::from(body));
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    // Per-user, and it carries a session token: never cache it.
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// `window.mydiaConfig`'s value: `authenticated`, `token`, `userId`,
/// `username`, `embedMode` and `locale` (keys as `PlayerController`, in the
/// order Jason prints them). It is embedded in a `<script>`, so `<`, `>`, `&`
/// and the JS line separators are `\u`-escaped (Elixir leaves them as is).
fn config_json(token: &str, user_id: uuid::Uuid, profile: &SessionProfile) -> String {
    json!({
        "authenticated": true,
        "token": token,
        "userId": user_id,
        "username": profile.username,
        "embedMode": true,
        "locale": profile.locale,
    })
    .to_string()
    .replace('<', "\\u003c")
    .replace('>', "\\u003e")
    .replace('&', "\\u0026")
    .replace('\u{2028}', "\\u2028")
    .replace('\u{2029}', "\\u2029")
}

/// Inserts the config script before the `flutter_bootstrap.js` script tag.
fn inject_config(html: &str, config: &str) -> String {
    let script = format!(
        r"<script>
  // Mydia auth configuration injected by Phoenix
  // Flutter web app reads this to auto-authenticate
  window.mydiaConfig = {config};

  // Capture the initial URL hash before Flutter loads
  // This is needed because Flutter's dart:html window.location may not have
  // the hash available by the time the router initializes
  window.mydiaInitialHash = window.location.hash || '';
  console.log('[Phoenix] Captured initial hash:', window.mydiaInitialHash);
  console.log('[Phoenix] Full href:', window.location.href);
</script>
"
    );
    html.replace(BOOTSTRAP_TAG, &format!("{script}\n  {BOOTSTRAP_TAG}"))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup failure must fail the test"
    )]

    use super::*;

    #[test]
    fn the_bundled_build_is_beside_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let executable = root.join("mydia");
        std::fs::write(&executable, "").unwrap();
        assert_eq!(web_dir_beside(&executable), Some(root.join("player")));
        assert_eq!(web_dir_beside(&root.join("missing")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_the_executable_finds_the_bundled_build() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let executable = root.join("mydia");
        std::fs::write(&executable, "").unwrap();
        let bin = tempfile::tempdir().unwrap();
        let link = bin.path().join("mydia");
        std::os::unix::fs::symlink(&executable, &link).unwrap();
        assert_eq!(web_dir_beside(&link), Some(root.join("player")));
    }
}
