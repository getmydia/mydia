//! Authenticated local admin channel from the CLI to a running server.
//!
//! Elixir's `mydia-cli plugin install` runs over `rpc` on the live node, so
//! the plugin lands in the running registry without a restart. This is the
//! same channel without a BEAM: the server binds an ephemeral loopback-only
//! listener, publishes its address and a random token in a private file under
//! the data root, and the CLI posts to it while that server is up. Without the
//! file (or with nothing listening there) the CLI installs offline.

use std::future::poll_fn;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody as _};
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse as _, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use mydia_config::LoadOptions;
use mydia_core::error::ErrorKind;
use mydia_http::{ApiError, AppState};
use mydia_net::{Client, RawRequest};
use mydia_plugins::PluginsService;
use mydia_plugins::api::activation_json;
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use url::Url;

/// File under the data root naming the running server's admin channel.
pub(crate) const CHANNEL_FILE: &str = "admin_channel.json";

/// Largest package the install route accepts.
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
/// How long the CLI waits for the running server to install a plugin.
const INSTALL_TIMEOUT: Duration = Duration::from_mins(2);
/// How long the liveness probe waits after a failed request.
const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ChannelFile {
    url: String,
    token: String,
}

#[derive(Clone)]
struct ChannelState {
    app: AppState,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstallRequest {
    manifest: Value,
    #[serde(default)]
    wasm_base64: String,
    #[serde(default)]
    approve: bool,
    #[serde(default)]
    source_url: Option<String>,
}

/// The running channel, stopped with the server.
pub(crate) struct AdminChannel {
    token: String,
    path: PathBuf,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl AdminChannel {
    pub(crate) async fn stop(mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        let _ = self.task.await;
        remove_channel_file(&self.path, &self.token);
    }
}

fn channel_path(data_root: &Path) -> PathBuf {
    data_root.join(CHANNEL_FILE)
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Starts the channel on a loopback-only ephemeral port and publishes it
/// under `data_root`. Failure is logged and `None`: the server still serves,
/// and CLI installs fall back to offline.
pub(crate) async fn start(state: &AppState, data_root: &Path) -> Option<AdminChannel> {
    let token = new_token();
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let listener = match TcpListener::bind(target).await {
        Ok(listener) => listener,
        Err(error) => {
            tracing::warn!(%error, "cannot bind the local admin channel");
            return None;
        }
    };
    let addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(error) => {
            tracing::warn!(%error, "cannot read the local admin channel address");
            return None;
        }
    };
    let path = channel_path(data_root);
    if let Err(error) = write_channel_file(&path, addr, &token) {
        tracing::warn!(%error, path = %path.display(), "cannot write the local admin channel file");
        return None;
    }
    let router = Router::new()
        .route("/plugin-install", post(install_plugin))
        .with_state(ChannelState { app: state.clone() })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(token.clone(), require_token));
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        if let Err(error) = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await
        {
            tracing::warn!(%error, "local admin channel stopped with an error");
        }
    });
    Some(AdminChannel {
        token,
        path,
        shutdown: Some(shutdown_tx),
        task,
    })
}

async fn require_token(State(expected): State<String>, request: Request, next: Next) -> Response {
    if bearer_matches(request.headers(), &expected) {
        next.run(request).await
    } else {
        drain(request.into_body()).await;
        ApiError::new(
            ErrorKind::Unauthorized,
            "unauthorized",
            "invalid admin channel token",
        )
        .into_response()
    }
}

/// Reads and drops a refused request's body, up to [`MAX_BODY_BYTES`].
/// Answering before the CLI has sent its package closes the connection under
/// it, and the CLI then reports a reset instead of the refusal.
async fn drain(mut body: Body) {
    let mut read = 0;
    while let Some(Ok(frame)) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        read += frame.data_ref().map_or(0, Bytes::len);
        if read > MAX_BODY_BYTES {
            return;
        }
    }
}

fn bearer_matches(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim())
        .filter(|token| !token.is_empty())
        .is_some_and(|token| bool::from(token.as_bytes().ct_eq(expected.as_bytes())))
}

async fn install_plugin(
    State(channel): State<ChannelState>,
    Json(input): Json<InstallRequest>,
) -> Result<Json<Value>, ApiError> {
    let Some(service) = channel.app.services.get::<PluginsService>() else {
        return Err(ApiError::new(
            ErrorKind::Unavailable,
            "unavailable",
            "the plugin service is not available",
        ));
    };
    let wasm = base64::engine::general_purpose::STANDARD
        .decode(input.wasm_base64.trim())
        .map_err(|_| {
            ApiError::new(
                ErrorKind::Invalid,
                "invalid",
                "wasm_base64 is not valid base64",
            )
        })?;
    let outcome = service
        .install_sideload(input.manifest, wasm, input.approve, input.source_url)
        .await?;
    Ok(Json(activation_json(outcome)))
}

fn write_channel_file(path: &Path, addr: SocketAddr, token: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let content = serde_json::to_vec(&ChannelFile {
        url: format!("http://{addr}"),
        token: token.to_owned(),
    })
    .map_err(std::io::Error::other)?;
    atomic_write(path, &content)
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes a fresh private temp file and renames it into place, so a reader
/// never sees a partial file and the umask never widens its mode.
pub(crate) fn atomic_write(target: &Path, content: &[u8]) -> std::io::Result<()> {
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(
        "{}.{}-{nonce}.tmp",
        target.file_name().map_or_else(
            || "admin_channel.json".to_owned(),
            |n| n.to_string_lossy().into_owned()
        ),
        std::process::id()
    ));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        // SIMPLIFIED(plugins): Windows has no mode bits; the channel file
        // keeps the data root's default ACL. A full port sets an owner-only
        // ACL.
        let mut file = options.open(&tmp)?;
        file.write_all(content)?;
        // The generated secret keys must survive a power cut after the rename.
        file.sync_all()?;
        drop(file);
        match std::fs::rename(&tmp, target) {
            Ok(()) => Ok(()),
            Err(error) => {
                #[cfg(windows)]
                if std::fs::remove_file(target).is_ok() {
                    return std::fs::rename(&tmp, target);
                }
                Err(error)
            }
        }
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn remove_channel_file(path: &Path, token: &str) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let Ok(file) = serde_json::from_slice::<ChannelFile>(&bytes) else {
        return;
    };
    if file.token == token {
        let _ = std::fs::remove_file(path);
    }
}

// ── Client side (the CLI) ─────────────────────────────────────────────────

/// What the running server did with a CLI install attempt.
pub(crate) enum ChannelInstall {
    /// No running server answered: install offline.
    NotRunning,
    /// The running server installed the plugin.
    Installed(ChannelResult),
    /// The running server answered with an error.
    Failed(String),
}

pub(crate) enum ChannelResult {
    Active { slug: String, version: String },
    Inactive,
}

/// Tries the running server's admin channel. A missing or unreadable channel
/// file, or a refused connection, means no server is up ([`ChannelInstall::NotRunning`]);
/// a server that answers with a failure does not fall back to offline.
pub(crate) async fn try_install(
    opts: &LoadOptions,
    manifest: Value,
    wasm: &[u8],
    approve: bool,
    source_url: Option<String>,
) -> ChannelInstall {
    let data_root = mydia_config::data_root(&opts.env);
    let Ok(bytes) = std::fs::read(channel_path(&data_root)) else {
        return ChannelInstall::NotRunning;
    };
    let Ok(channel) = serde_json::from_slice::<ChannelFile>(&bytes) else {
        return ChannelInstall::NotRunning;
    };
    let body = json!({
        "manifest": manifest,
        "wasm_base64": base64::engine::general_purpose::STANDARD.encode(wasm),
        "approve": approve,
        "source_url": source_url,
    });
    let request = RawRequest::post_json(
        format!("{}/plugin-install", channel.url.trim_end_matches('/')),
        body,
        INSTALL_TIMEOUT,
    )
    .header("authorization", format!("Bearer {}", channel.token))
    .max_bytes(1024 * 1024);
    let reply = match Client::direct().raw(request).await {
        Ok(reply) => reply,
        Err(error) => {
            if server_listening(&channel.url).await {
                return ChannelInstall::Failed(format!("cannot reach the running server: {error}"));
            }
            return ChannelInstall::NotRunning;
        }
    };
    if reply.status != 200 {
        let message = reply
            .json()
            .and_then(|body| {
                body.pointer("/error/message")
                    .and_then(Value::as_str)
                    .or_else(|| body.get("message").and_then(Value::as_str))
                    .map(str::to_owned)
            })
            .or_else(|| {
                let text = String::from_utf8_lossy(&reply.body).trim().to_owned();
                (!text.is_empty()).then_some(text)
            })
            .unwrap_or_else(|| {
                format!(
                    "the running server refused the install (HTTP {})",
                    reply.status
                )
            });
        return ChannelInstall::Failed(message);
    }
    let Some(body) = reply.json() else {
        return ChannelInstall::Failed("invalid response from the running server".to_owned());
    };
    match body.get("status").and_then(Value::as_str) {
        Some("active") => {
            let slug = body.get("slug").and_then(Value::as_str);
            let version = body.get("version").and_then(Value::as_str);
            match (slug, version) {
                (Some(slug), Some(version)) => ChannelInstall::Installed(ChannelResult::Active {
                    slug: slug.to_owned(),
                    version: version.to_owned(),
                }),
                _ => ChannelInstall::Failed("invalid response from the running server".to_owned()),
            }
        }
        Some("inactive" | "disabled") => ChannelInstall::Installed(ChannelResult::Inactive),
        _ => ChannelInstall::Failed("invalid response from the running server".to_owned()),
    }
}

async fn server_listening(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    let Some(host) = url.host_str().and_then(|host| host.parse::<IpAddr>().ok()) else {
        return false;
    };
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    let addr = SocketAddr::new(host, port);
    tokio::time::timeout(PROBE_TIMEOUT, tokio::net::TcpStream::connect(addr))
        .await
        .is_ok_and(|result| result.is_ok())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;

    #[test]
    fn tokens_are_url_safe_43_characters() {
        let token = new_token();
        assert_eq!(token.len(), 43);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
    }

    #[test]
    fn bearer_auth_accepts_only_the_channel_token() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer good-token".parse().unwrap());
        assert!(bearer_matches(&headers, "good-token"));
        assert!(!bearer_matches(&headers, "other-token"));
        assert!(!bearer_matches(&HeaderMap::new(), "good-token"));
        headers.insert(header::AUTHORIZATION, "Basic good-token".parse().unwrap());
        assert!(!bearer_matches(&headers, "good-token"));
        headers.insert(header::AUTHORIZATION, "Bearer ".parse().unwrap());
        assert!(!bearer_matches(&headers, "good-token"));
    }

    #[test]
    fn channel_file_is_private_and_removed_only_by_its_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = channel_path(dir.path());
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 4567);
        write_channel_file(&path, addr, "owner-token").unwrap();
        let file: ChannelFile = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(file.url, "http://127.0.0.1:4567");
        assert_eq!(file.token, "owner-token");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        remove_channel_file(&path, "other-token");
        assert!(path.exists(), "another server's cleanup leaves it alone");
        remove_channel_file(&path, "owner-token");
        assert!(!path.exists());
    }
}
