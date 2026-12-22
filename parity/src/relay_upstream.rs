//! `parity relay-upstream`: the fake upstream both relays talk to during a
//! replay.
//!
//! It listens on two ports, one per side (the Elixir relay is pointed at the
//! left one, `mydia-relay` at the right one), serves recorded responses and
//! counts the requests each side makes. Each relay's `RELAY_UPSTREAM_*_URL`
//! is `http://127.0.0.1:<port>/<upstream>` plus the real URL's path, e.g.
//! `RELAY_UPSTREAM_TMDB_URL=http://127.0.0.1:P/tmdb` for
//! `https://api.themoviedb.org/3`: the first path segment names the
//! upstream, the rest is the path the relay asked for.
//!
//! # Recorded responses
//!
//! A request `METHOD /<upstream>/<a>/<b>/<last>?<query>` is answered from
//! three files under the recordings directory, sharing the stem
//! `<upstream>/<METHOD>/<a>/<b>/<last>@<canonical query>` (`@` for `?`, which
//! Windows does not allow in a file name):
//!
//! - `<stem>.status`: the status code (default 200);
//! - `<stem>.headers`: response headers, one `name: value` per line
//!   (default none);
//! - `<stem>.body`: the body bytes (default empty).
//!
//! The canonical query is the query's pairs, decoded, without the redacted
//! parameters (`api_key` and `apikey` by default: the relays' credentials
//! never reach a file name), sorted, and re-encoded as
//! `application/x-www-form-urlencoded`; `@` and the query are left out when
//! nothing remains. A path segment that is empty (or a path with no segment
//! after the upstream) is `_`. A stem longer than [`MAX_STEM`] bytes ends in
//! `@#<16 hex digits of sha256(canonical query)>` instead. With neither
//! `.status` nor `.body`, the request is a miss: 404, `x-fake-upstream:
//! miss`, and it is listed in [`Counts::missed`].
//!
//! # Recording
//!
//! With `--record <upstream>=<real base URL>`, a miss for that upstream is
//! forwarded to `<base>/<a>/<b>/<last>?<query as sent>` (with the request's
//! headers and body, `accept-encoding: identity`), saved as above (headers
//! without the transport and volatile ones, [`DROPPED_HEADERS`]), and
//! served. Run the relays with real credentials to record; a recorded body
//! can carry a secret (a TVDB login token): replace it before committing.
//!
//! # Counts
//!
//! `GET /__counts` on either port answers [`Counts`] as JSON; `POST
//! /__reset` empties them. The command line also writes them to
//! `--counts-file` on shutdown. A request's count key is
//! `METHOD /<upstream>/<path>?<canonical query>`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Longest file stem kept readable; longer ones hash the query.
pub const MAX_STEM: usize = 200;

/// Query parameters dropped from file names and count keys by default.
pub const DEFAULT_REDACT: &[&str] = &["api_key", "apikey"];

/// Response headers a recording does not keep: transport framing, and
/// values that change on every call.
pub const DROPPED_HEADERS: &[&str] = &[
    "alt-svc",
    "cf-ray",
    "connection",
    "content-encoding",
    "content-length",
    "date",
    "keep-alive",
    "nel",
    "report-to",
    "server-timing",
    "set-cookie",
    "transfer-encoding",
];

/// Request headers never forwarded when recording.
const NOT_FORWARDED: &[&str] = &[
    "accept-encoding",
    "connection",
    "content-length",
    "host",
    "transfer-encoding",
];

/// Requests seen, per side, by count key.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub left: BTreeMap<String, u64>,
    pub right: BTreeMap<String, u64>,
    /// Count keys that had no recording (either side).
    pub missed: BTreeSet<String>,
}

/// How the fake upstream answers.
#[derive(Debug, Clone)]
pub struct Options {
    /// The recordings directory (`parity/relay/upstream`).
    pub dir: PathBuf,
    /// Upstream name to the real base URL its misses are recorded from.
    pub record: BTreeMap<String, String>,
    /// Query parameters left out of file names and count keys.
    pub redact: Vec<String>,
}

impl Options {
    /// Serves `dir`, recording nothing, redacting [`DEFAULT_REDACT`].
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Options {
            dir: dir.into(),
            record: BTreeMap::new(),
            redact: DEFAULT_REDACT.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

/// One request, located.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub upstream: String,
    pub method: String,
    /// Path segments after the upstream's, as sent (still percent-encoded).
    pub segments: Vec<String>,
    /// The canonical query (empty when none remains).
    pub query: String,
}

impl Key {
    /// Locates `method path?query`; `None` when the path names no upstream
    /// or has a `.`/`..` segment.
    pub fn parse(method: &str, path: &str, query: Option<&str>, redact: &[String]) -> Option<Key> {
        let mut parts = path.strip_prefix('/')?.split('/');
        let upstream = parts.next().filter(|u| !u.is_empty())?.to_owned();
        let segments: Vec<String> = parts.map(str::to_owned).collect();
        if segments.iter().any(|s| s == "." || s == "..") || upstream == "." || upstream == ".." {
            return None;
        }
        Some(Key {
            upstream,
            method: method.to_ascii_uppercase(),
            segments,
            query: canonical_query(query.unwrap_or_default(), redact),
        })
    }

    /// `METHOD /<upstream>/<path>?<query>`.
    pub fn count_key(&self) -> String {
        let mut key = format!("{} /{}", self.method, self.upstream);
        for s in &self.segments {
            key.push('/');
            key.push_str(s);
        }
        if !self.query.is_empty() {
            key.push('?');
            key.push_str(&self.query);
        }
        key
    }

    /// The recording's stem under `dir` (append `.status`, `.headers`,
    /// `.body`).
    pub fn stem(&self, dir: &Path) -> PathBuf {
        let mut path = dir.join(&self.upstream).join(&self.method);
        let named = |s: &String| {
            if s.is_empty() {
                "_".to_owned()
            } else {
                s.clone()
            }
        };
        let (last, parents) = match self.segments.split_last() {
            Some((last, parents)) => (named(last), parents),
            None => ("_".to_owned(), &[][..]),
        };
        for p in parents {
            path.push(named(p));
        }
        let mut file = last.clone();
        if !self.query.is_empty() {
            file.push('@');
            file.push_str(&self.query);
        }
        if file.len() > MAX_STEM {
            let hash = crate::keys::sha256_hex(self.query.as_bytes());
            file = format!("{last}@#{}", &hash[..16]);
        }
        path.push(file);
        path
    }
}

/// The query's pairs, decoded, without `redact`, sorted, re-encoded.
pub fn canonical_query(query: &str, redact: &[String]) -> String {
    let mut pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .filter(|(k, _)| !redact.iter().any(|r| r == k))
        .collect();
    pairs.sort();
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

fn with_ext(stem: &Path, ext: &str) -> PathBuf {
    let mut s = stem.as_os_str().to_owned();
    s.push(".");
    s.push(ext);
    PathBuf::from(s)
}

/// A recorded response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recording {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Recording {
    /// The recording at `stem`, `None` when it has neither status nor body.
    pub fn load(stem: &Path) -> Result<Option<Recording>> {
        let read = |ext: &str| -> Result<Option<Vec<u8>>> {
            let path = with_ext(stem, ext);
            match std::fs::read(&path) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
            }
        };
        let (status, body) = (read("status")?, read("body")?);
        if status.is_none() && body.is_none() {
            return Ok(None);
        }
        let status = match status {
            Some(s) => String::from_utf8(s)?
                .trim()
                .parse()
                .with_context(|| format!("bad status in {}.status", stem.display()))?,
            None => 200,
        };
        let headers = match read("headers")? {
            Some(h) => String::from_utf8(h)?
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| {
                    let (k, v) = l
                        .split_once(':')
                        .with_context(|| format!("bad header line {l:?}"))?;
                    Ok((k.trim().to_owned(), v.trim().to_owned()))
                })
                .collect::<Result<_>>()?,
            None => Vec::new(),
        };
        Ok(Some(Recording {
            status,
            headers,
            body: body.unwrap_or_default(),
        }))
    }

    /// Writes the three files at `stem`, creating its directory.
    pub fn save(&self, stem: &Path) -> Result<()> {
        if let Some(dir) = stem.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let headers = self.headers.iter().fold(String::new(), |mut out, (k, v)| {
            let _ = writeln!(out, "{k}: {v}");
            out
        });
        for (ext, bytes) in [
            ("status", format!("{}\n", self.status).into_bytes()),
            ("headers", headers.into_bytes()),
            ("body", self.body.clone()),
        ] {
            let path = with_ext(stem, ext);
            std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

struct Shared {
    opts: Options,
    counts: Mutex<Counts>,
    client: reqwest::Client,
}

/// A running fake upstream.
pub struct FakeUpstream {
    left: SocketAddr,
    right: SocketAddr,
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl FakeUpstream {
    /// Serves `opts` on two bound listeners, left then right.
    pub fn start(opts: Options, left: TcpListener, right: TcpListener) -> Result<FakeUpstream> {
        crate::replay::install_crypto_provider();
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        let shared = Arc::new(Shared {
            opts,
            counts: Mutex::new(Counts::default()),
            client,
        });
        let (left_addr, right_addr) = (left.local_addr()?, right.local_addr()?);
        let tasks = [(left, Side::Left), (right, Side::Right)]
            .into_iter()
            .map(|(listener, side)| {
                let app = Router::new()
                    .fallback(handle)
                    .with_state((Arc::clone(&shared), side));
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app).await {
                        log(format_args!("{e}"));
                    }
                })
            })
            .collect();
        Ok(FakeUpstream {
            left: left_addr,
            right: right_addr,
            shared,
            tasks,
        })
    }

    /// Binds `127.0.0.1:<port>` (left) and `127.0.0.1:<port + 1>` (right).
    pub async fn bind(opts: Options, port: u16) -> Result<FakeUpstream> {
        let right_port = port.checked_add(1).context("port too large")?;
        let left = TcpListener::bind(("127.0.0.1", port))
            .await
            .with_context(|| format!("binding port {port}"))?;
        let right = TcpListener::bind(("127.0.0.1", right_port))
            .await
            .with_context(|| format!("binding port {right_port}"))?;
        Self::start(opts, left, right)
    }

    /// The left side's base URL (`http://127.0.0.1:<port>`).
    pub fn left_url(&self) -> String {
        format!("http://{}", self.left)
    }

    /// The right side's base URL.
    pub fn right_url(&self) -> String {
        format!("http://{}", self.right)
    }

    /// The counts so far.
    pub fn counts(&self) -> Counts {
        lock(&self.shared.counts).clone()
    }
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

fn lock(m: &Mutex<Counts>) -> std::sync::MutexGuard<'_, Counts> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn handle(
    State((shared, side)): State<(Arc<Shared>, Side)>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match (method.as_str(), uri.path()) {
        ("GET", "/__counts") => return axum::Json(lock(&shared.counts).clone()).into_response(),
        ("POST", "/__reset") => {
            *lock(&shared.counts) = Counts::default();
            return StatusCode::NO_CONTENT.into_response();
        }
        _ => {}
    }
    let Some(key) = Key::parse(
        method.as_str(),
        uri.path(),
        uri.query(),
        &shared.opts.redact,
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            "fake upstream: no upstream in path\n",
        )
            .into_response();
    };
    let count_key = key.count_key();
    {
        let mut counts = lock(&shared.counts);
        let map = match side {
            Side::Left => &mut counts.left,
            Side::Right => &mut counts.right,
        };
        *map.entry(count_key.clone()).or_default() += 1;
    }
    match answer(&shared, &key, &method, &uri, &headers, body).await {
        Ok(Some(rec)) => respond(&rec),
        Ok(None) => {
            log(format_args!("no recording for {count_key}"));
            lock(&shared.counts).missed.insert(count_key.clone());
            (
                StatusCode::NOT_FOUND,
                [("x-fake-upstream", "miss")],
                format!("fake upstream: no recording for {count_key}\n"),
            )
                .into_response()
        }
        Err(e) => {
            log(format_args!("{count_key}: {e:#}"));
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [("x-fake-upstream", "error")],
                format!("fake upstream: {e:#}\n"),
            )
                .into_response()
        }
    }
}

/// The recording for `key`, recording it first when that upstream records.
async fn answer(
    shared: &Shared,
    key: &Key,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Option<Recording>> {
    let stem = key.stem(&shared.opts.dir);
    if let Some(rec) = Recording::load(&stem)? {
        return Ok(Some(rec));
    }
    let Some(base) = shared.opts.record.get(&key.upstream) else {
        return Ok(None);
    };
    let mut url = base.trim_end_matches('/').to_owned();
    for s in &key.segments {
        url.push('/');
        url.push_str(s);
    }
    if let Some(q) = uri.query() {
        url.push('?');
        url.push_str(q);
    }
    let mut req = shared
        .client
        .request(method.clone(), &url)
        .header("accept-encoding", "identity");
    for (name, value) in headers {
        if !NOT_FORWARDED.contains(&name.as_str()) {
            req = req.header(name, value);
        }
    }
    let resp = req
        .body(body)
        .send()
        .await
        .with_context(|| format!("recording from {base}"))?;
    let rec = Recording {
        status: resp.status().as_u16(),
        headers: resp
            .headers()
            .iter()
            .filter(|(n, _)| !DROPPED_HEADERS.contains(&n.as_str()))
            .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect(),
        body: resp.bytes().await?.to_vec(),
    };
    rec.save(&stem)?;
    log(format_args!("recorded {}", key.count_key()));
    Ok(Some(rec))
}

fn respond(rec: &Recording) -> Response {
    let mut resp = Response::new(axum::body::Body::from(rec.body.clone()));
    *resp.status_mut() = StatusCode::from_u16(rec.status).unwrap_or(StatusCode::OK);
    for (k, v) in &rec.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            resp.headers_mut().append(name, value);
        }
    }
    resp
}

/// `parity relay-upstream`: serves until Ctrl-C or SIGTERM, then writes the
/// counts to `counts_file`.
pub async fn serve_until_signal(
    opts: Options,
    port: u16,
    counts_file: Option<&Path>,
) -> Result<()> {
    for (name, base) in &opts.record {
        if !base.starts_with("http://") && !base.starts_with("https://") {
            bail!("--record {name}={base}: not an http(s) URL");
        }
    }
    let fake = FakeUpstream::bind(opts, port).await?;
    {
        let mut out = std::io::stdout().lock();
        writeln!(out, "left {}", fake.left_url())?;
        writeln!(out, "right {}", fake.right_url())?;
        out.flush()?;
    }
    shutdown_signal().await;
    if let Some(path) = counts_file {
        let json = serde_json::to_string_pretty(&fake.counts())?;
        std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
}

/// A line on stderr.
fn log(args: std::fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "relay-upstream: {args}");
}
