//! Gets the compiled engine onto disk
//! (`Mydia.Indexers.Cardigann.Wasm.Delivery`).
//!
//! Only installs that choose this engine need it, so the server does not ship
//! it: it downloads the one file its [`Artifact`] names, and uses nothing that
//! does not match that checksum.

use std::fmt::Write as _;
use std::fs::Metadata;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use bytes::Bytes;
use flate2::write::GzDecoder;
use mydia_net::{BodyStream, Client, NetError};
use mydia_system::tools::{ToolError, verify_sha256};
use sha2::{Digest as _, Sha256};
use tempfile::NamedTempFile;
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, spawn_blocking};
use tokio::time::timeout;
use url::Url;

use super::Artifact;
use super::source::ENGINE_PATH_VAR;

/// For the whole download: 28 MB at 32 KB/s.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(15);

/// The files are about 28 MB to download and up to 132 MB on disk. Twice that
/// leaves room for the engine to grow, and still stops a server that keeps
/// sending, or a few megabytes of gzip that unpack to gigabytes, long before
/// the disk is full.
const LIMITS: Limits = Limits {
    download: 64 * 1024 * 1024,
    file: 256 * 1024 * 1024,
    idle: Duration::from_mins(1),
};

/// Unpacked this many bytes at a time. Gzip packs at most about 1000 to 1, so
/// one step never holds more than 8 MB.
const UNPACK_STEP: usize = 8 * 1024;

/// Chunks waiting for the disk before the download pauses.
const QUEUED_CHUNKS: usize = 8;

/// Every file of this engine, whatever version of the server wrote it.
const PREFIX: &str = "cardigann-";

/// Between a file's name and a random suffix while it downloads.
const PART: &str = ".part-";

/// Another server on the same data directory may still be writing a part file
/// younger than this. No download takes this long.
const PART_MAX_AGE: Duration = Duration::from_hours(1);

/// The reason given when work on a file panicked, whose own text may be
/// anything. The panic hook logs that.
pub(super) const STOPPED: &str = "it stopped unexpectedly";

/// Why there is no engine to load. The text is for people; what a variant
/// carries, unless the text has it, is for the log and never names a URL or a
/// directory.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeliveryError {
    #[error("This build of Mydia has no Prowlarr-based engine.")]
    NoPin,
    #[error("There is no Prowlarr-based engine for this platform ({0}).")]
    UnsupportedPlatform(String),
    /// Carries the file's name.
    #[error(
        "The file of the Prowlarr-based engine is damaged, or is not the one this version of \
         Mydia needs."
    )]
    ChecksumMismatch(String),
    /// Like [`Self::ChecksumMismatch`], for the file the operator put in place.
    #[error(
        "The file set in {} is damaged, or is not the Prowlarr-based engine this version of Mydia \
         needs.",
        ENGINE_PATH_VAR
    )]
    OwnFileMismatch(String),
    #[error(
        "The Prowlarr-based engine does not match this version of Mydia or this server's processor."
    )]
    Incompatible(String),
    #[error("The Prowlarr-based engine was loaded, but it did not start.")]
    NotStarting(String),
    /// Carries what the system said.
    #[error(
        "The Prowlarr-based engine could not be started. The system does not let its file run \
         from Mydia's data directory, and loading it into memory did not work either."
    )]
    NotAllowed(String),
    /// Like [`Self::NotAllowed`], for the file the operator put in place.
    #[error(
        "The Prowlarr-based engine could not be started. The system does not let the file set in \
         {} run where it is, and loading it into memory did not work either.",
        ENGINE_PATH_VAR
    )]
    OwnFileNotAllowed(String),
    #[error("The server that has the Prowlarr-based engine could not be reached.")]
    Unreachable(String),
    #[error("The server that has the Prowlarr-based engine answered with HTTP error {0}.")]
    Status(u16),
    #[error(
        "The Prowlarr-based engine could not be downloaded, because the proxy or VPN is not \
         available or refused the connection."
    )]
    Proxy(String),
    #[error(
        "A secure connection to the server that has the Prowlarr-based engine could not be made. \
         Check this server's clock, and any proxy that inspects traffic."
    )]
    Insecure(String),
    #[error(
        "The server that has the Prowlarr-based engine redirected the download too often, or to \
         an address that cannot be used."
    )]
    Redirected(String),
    #[error("Downloading the Prowlarr-based engine took too long or stalled.")]
    Stalled(String),
    #[error("The connection was lost while downloading the Prowlarr-based engine.")]
    Interrupted(String),
    #[error("The downloaded file of the Prowlarr-based engine is damaged or incomplete.")]
    Damaged(String),
    #[error("The file of the Prowlarr-based engine could not be read: {}.", plain(.0))]
    Read(String),
    /// Like [`Self::Read`], for the file the operator put in place.
    #[error("The file set in {} could not be read: {}.", ENGINE_PATH_VAR, plain(.0))]
    OwnFileUnreadable(String),
    #[error("The file of the Prowlarr-based engine could not be written: {}.", plain(.0))]
    Write(String),
}

impl DeliveryError {
    /// Whether trying again with the same server version cannot help.
    pub fn permanent(&self) -> bool {
        match self {
            Self::NoPin
            | Self::UnsupportedPlatform(_)
            | Self::ChecksumMismatch(_)
            | Self::OwnFileMismatch(_)
            | Self::Incompatible(_) => true,
            // Running out of memory can end here too.
            Self::NotStarting(_)
            | Self::NotAllowed(_)
            | Self::OwnFileNotAllowed(_)
            | Self::Unreachable(_)
            | Self::Status(_)
            | Self::Proxy(_)
            | Self::Insecure(_)
            | Self::Redirected(_)
            | Self::Stalled(_)
            | Self::Interrupted(_)
            | Self::Damaged(_)
            | Self::Read(_)
            | Self::OwnFileUnreadable(_)
            | Self::Write(_) => false,
        }
    }

    /// What the text for people leaves out.
    pub fn cause(&self) -> Option<&str> {
        match self {
            Self::NoPin | Self::UnsupportedPlatform(_) | Self::Status(_) => None,
            Self::ChecksumMismatch(cause)
            | Self::OwnFileMismatch(cause)
            | Self::Incompatible(cause)
            | Self::NotStarting(cause)
            | Self::NotAllowed(cause)
            | Self::OwnFileNotAllowed(cause)
            | Self::Unreachable(cause)
            | Self::Proxy(cause)
            | Self::Insecure(cause)
            | Self::Redirected(cause)
            | Self::Stalled(cause)
            | Self::Interrupted(cause)
            | Self::Damaged(cause)
            | Self::Read(cause)
            | Self::OwnFileUnreadable(cause)
            | Self::Write(cause) => Some(cause),
        }
    }
}

/// The system's reason without its error number.
fn plain(reason: &str) -> &str {
    reason
        .split_once(" (os error")
        .map_or(reason, |(reason, _)| reason)
}

#[derive(Clone, Copy)]
struct Limits {
    download: u64,
    file: u64,
    /// How long the server may send nothing. A connection that died silently
    /// would otherwise hold the download until [`DOWNLOAD_TIMEOUT`].
    idle: Duration,
}

/// Keeps the engine's file in the cache directory.
pub struct Delivery {
    net: Client,
    artifact: Artifact,
    dir: PathBuf,
    offline: Option<PathBuf>,
    limits: Limits,
    changed: watch::Sender<()>,
}

/// Announces a change of the cache when dropped. Moved into blocking work,
/// which goes on to its end when the future waiting for it is dropped.
pub(super) struct AnnounceChange(pub(super) watch::Sender<()>);

impl Drop for AnnounceChange {
    fn drop(&mut self) {
        self.0.send_replace(());
    }
}

impl Delivery {
    /// `net` should be a [`Client::new`], like every other download from
    /// GitHub, and not one for the indexers category: that one's proxy is for
    /// tracker traffic. `dir` is this engine's own directory. `offline` is a
    /// file the operator put in place, used instead of `dir` and never
    /// deleted.
    pub fn new(net: Client, artifact: Artifact, dir: PathBuf, offline: Option<PathBuf>) -> Self {
        Self {
            net,
            artifact,
            dir,
            offline,
            limits: LIMITS,
            changed: watch::Sender::new(()),
        }
    }

    /// Has `changed` told when a download is done writing, whether or not
    /// anyone still waits for it.
    #[must_use]
    pub(super) fn announcing(mut self, changed: watch::Sender<()>) -> Self {
        self.changed = changed;
        self
    }

    /// A verified file on disk, downloaded only if missing or damaged.
    ///
    /// `progress` gets the bytes downloaded so far and their total, when the
    /// server says it, for every chunk that arrives: a caller that passes them
    /// on has to thin them out. Dropping the future stops the download and
    /// removes its part file.
    pub async fn ensure(
        &self,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError> {
        if let Some(path) = &self.offline {
            return match self.verify(path).await? {
                Ok(()) => Ok(path.clone()),
                Err(ToolError::ChecksumMismatch { .. }) => Err(self.mismatch(path)),
                Err(ToolError::Io(error)) => Err(self.unreadable(error)),
                Err(error) => Err(self.unreadable(error.to_string())),
            };
        }
        let target = self.dir.join(&self.artifact.file_name);
        match self.verify(&target).await? {
            Ok(()) => {
                let dir = self.dir.clone();
                self.check(move || make_private(&dir)).await?;
                return Ok(target);
            }
            Err(ToolError::ChecksumMismatch { .. }) => tracing::warn!(
                file = %self.artifact.file_name,
                "Cardigann engine: the file on disk is damaged, downloading it again"
            ),
            Err(error) => {
                if !matches!(tokio::fs::try_exists(&target).await, Ok(false)) {
                    tracing::warn!(
                        file = %self.artifact.file_name,
                        %error,
                        "Cardigann engine: could not read the file on disk, downloading it again"
                    );
                }
            }
        }
        self.download(&target, progress).await?;
        Ok(target)
    }

    /// Reading over 100 MB takes long enough to need its own thread.
    async fn check<T: Send + 'static>(
        &self,
        read: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, DeliveryError> {
        let checked = spawn_blocking(read).await;
        checked.map_err(|_| self.unreadable(STOPPED.to_owned()))
    }

    pub(super) fn mismatch(&self, path: &Path) -> DeliveryError {
        let name = path.file_name().unwrap_or_default();
        let name = name.to_string_lossy().into_owned();
        if self.offline.is_some() {
            DeliveryError::OwnFileMismatch(name)
        } else {
            DeliveryError::ChecksumMismatch(name)
        }
    }

    pub(super) fn unreadable(&self, reason: String) -> DeliveryError {
        if self.offline.is_some() {
            DeliveryError::OwnFileUnreadable(reason)
        } else {
            DeliveryError::Read(reason)
        }
    }

    pub(super) fn not_allowed(&self, reason: String) -> DeliveryError {
        if self.offline.is_some() {
            DeliveryError::OwnFileNotAllowed(reason)
        } else {
            DeliveryError::NotAllowed(reason)
        }
    }

    async fn verify(&self, path: &Path) -> Result<Result<(), ToolError>, DeliveryError> {
        let path = path.to_owned();
        let sha256 = self.artifact.sha256.clone();
        self.check(move || verify_sha256(&path, &sha256)).await
    }

    async fn download(
        &self,
        target: &Path,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<(), DeliveryError> {
        tracing::info!(file = %self.artifact.file_name, "Cardigann engine: downloading");
        // Before the request, so a disk that cannot take the file costs no
        // download.
        let dir = self.dir.clone();
        let prefix = format!("{}{PART}", self.artifact.file_name);
        let part = spawn_blocking(move || create_part(&dir, &prefix))
            .await
            .map_err(stopped)?
            .map_err(write_error)?;

        let request = self.net.get_stream(&self.artifact.url, DOWNLOAD_TIMEOUT);
        let body = self
            .unless_idle(request)
            .await?
            .map_err(|error| self.refused(&error))?;
        // The part file belongs to the thread that writes it, which removes it
        // unless it receives the end of the download.
        let (chunks, received) = mpsc::channel(QUEUED_CHUNKS);
        let artifact = self.artifact.clone();
        let target = target.to_owned();
        let limit = self.limits.file;
        let changed = AnnounceChange(self.changed.clone());
        let writer = spawn_blocking(move || {
            let _changed = changed;
            save(part, received, &artifact, &target, limit)
        });
        let sent = self.forward(body, chunks, progress).await;
        let saved = writer.await.map_err(stopped)?;
        sent.and(saved)
    }

    /// Passes the body on to [`save`].
    async fn forward(
        &self,
        mut body: BodyStream,
        chunks: mpsc::Sender<Chunk>,
        progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<(), DeliveryError> {
        let limit = self.limits.download;
        let total = body.content_length();
        if total.is_some_and(|total| total > limit) {
            return Err(too_large(limit));
        }
        let mut received = 0;
        while let Some(chunk) = self.unless_idle(body.chunk()).await?.map_err(|error| {
            let cause = error.to_string();
            if timed_out(&cause) {
                DeliveryError::Stalled(cause)
            } else {
                DeliveryError::Interrupted(cause)
            }
        })? {
            received += chunk.len() as u64;
            if received > limit {
                return Err(too_large(limit));
            }
            if chunks.send(Chunk::Data(chunk)).await.is_err() {
                // It gave up, and its own result says why.
                return Ok(());
            }
            progress(received, total);
        }
        let _ = chunks.send(Chunk::End).await;
        Ok(())
    }

    /// Why there was no answer to read a body from. [`NetError`] leaves URLs
    /// out, which matters here: GitHub redirects to a signed one.
    fn refused(&self, error: &NetError) -> DeliveryError {
        let cause = error.to_string();
        // Of a request that never got through, the client says no more than
        // whether it goes through a proxy.
        let proxied = || {
            cause.contains("client error (Connect)")
                && Url::parse(&self.artifact.url)
                    .is_ok_and(|url| self.net.describe_proxy_error(&url, error).is_some())
        };
        match error {
            // One the client did not follow.
            NetError::Status(300..=399) => DeliveryError::Redirected(cause),
            NetError::Status(status) => DeliveryError::Status(*status),
            NetError::ProxyUnavailable => DeliveryError::Proxy(cause),
            _ if timed_out(&cause) => DeliveryError::Stalled(cause),
            _ if redirected(&cause) => DeliveryError::Redirected(cause),
            // Not the proxy's doing as far as anyone can tell: the handshake
            // runs with the site, inside the tunnel.
            _ if insecure(&cause) => DeliveryError::Insecure(cause),
            _ if proxied() => DeliveryError::Proxy(cause),
            _ => DeliveryError::Unreachable(cause),
        }
    }

    /// Fails when the server is silent for too long.
    async fn unless_idle<T>(&self, answer: impl Future<Output = T>) -> Result<T, DeliveryError> {
        timeout(self.limits.idle, answer)
            .await
            .map_err(|_| DeliveryError::Stalled("the server stopped answering".to_owned()))
    }

    /// Deletes what other versions of the server left behind, keeping the
    /// current file and downloads that may still be running. Does blocking
    /// file work.
    pub fn prune(&self) {
        let files = match self.files() {
            Ok(files) => files,
            Err(error) => {
                tracing::warn!(%error, "Cardigann engine: could not look for old files");
                return;
            }
        };
        for (path, metadata) in files {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if name == self.artifact.file_name.as_str() || is_running_download(&name, &metadata) {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => tracing::info!(file = %name, "Cardigann engine: removed an old file"),
                Err(error) => tracing::warn!(
                    file = %name,
                    %error,
                    "Cardigann engine: could not remove an old file"
                ),
            }
        }
    }

    /// What [`Self::delete_cache`] would free, or `None` when there is nothing
    /// to delete. A download that may still be running does not count. Does
    /// blocking file work.
    ///
    /// Fails when the directory cannot be read, which is not the same as none.
    pub fn cache_bytes(&self) -> io::Result<Option<u64>> {
        let mut files = self.files()?;
        files.retain(|(path, metadata)| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            !is_running_download(&name, metadata)
        });
        let bytes = files.iter().map(|(_, metadata)| metadata.len()).sum();
        Ok((!files.is_empty()).then_some(bytes))
    }

    /// Deletes every version of the engine, and the directory if that empties
    /// it. A file that cannot be deleted does not keep the others; the first
    /// error is returned. Does blocking file work, and does not look for a
    /// download that is still running.
    pub fn delete_cache(&self) -> io::Result<()> {
        let paths = self.files()?.into_iter().map(|(path, _)| path);
        let deleted = delete_all(paths);
        // Fails when something else is in there, which then stays.
        let _ = std::fs::remove_dir(&self.dir);
        deleted
    }

    /// The engine's files in the cache directory, without the operator's own
    /// one in case it is there too.
    fn files(&self) -> io::Result<Vec<(PathBuf, Metadata)>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let offline = self
            .offline
            .as_ref()
            .and_then(|path| path.canonicalize().ok());
        let mut files = Vec::new();
        for entry in entries {
            let entry = entry?;
            // Does not follow links.
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            let path = entry.path();
            if metadata.is_file()
                && entry.file_name().to_string_lossy().starts_with(PREFIX)
                && (offline.is_none() || path.canonicalize().ok() != offline)
            {
                files.push((path, metadata));
            }
        }
        Ok(files)
    }
}

fn delete_all(paths: impl Iterator<Item = PathBuf>) -> io::Result<()> {
    let mut result = Ok(());
    for path in paths {
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound && result.is_ok() => {
                result = Err(error);
            }
            _ => {}
        }
    }
    result
}

enum Chunk {
    Data(Bytes),
    /// Tells a finished download from one that was dropped.
    End,
}

/// Creates the directory, private to this account, and an empty file in it
/// that is deleted when dropped.
fn create_part(dir: &Path, prefix: &str) -> io::Result<NamedTempFile> {
    std::fs::create_dir_all(dir)?;
    make_private(dir);
    // Mode 0600 on Unix.
    tempfile::Builder::new().prefix(prefix).tempfile_in(dir)
}

/// Network shares often refuse this. The checksum is what decides whether a
/// file is used, so that is no reason to do without.
#[cfg(unix)]
fn make_private(dir: &Path) {
    use std::os::unix::fs::PermissionsExt as _;

    if let Err(error) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
        tracing::warn!(%error, "Cardigann engine: could not make its directory private");
    }
}

/// Elsewhere the directory has the permissions of the one it is in.
#[cfg(not(unix))]
fn make_private(_dir: &Path) {}

/// The client passes its errors on as text only.
fn timed_out(cause: &str) -> bool {
    cause.contains("timed out")
}

fn redirected(cause: &str) -> bool {
    // The second is a redirect to something other than http and https: the
    // address asked for first is always https.
    ["error following redirect", "URL scheme is not allowed"]
        .iter()
        .any(|text| cause.contains(text))
}

/// Whether the TLS handshake failed, in the words of rustls.
fn insecure(cause: &str) -> bool {
    [
        "certificate",
        "received fatal alert",
        "received corrupt message",
        // Not just the first two words: the HTTP client says "received
        // unexpected message from connection" where there is no TLS at all.
        "received unexpected message: got",
        "received unexpected handshake message",
        "peer is incompatible",
        "peer misbehaved",
        "peer doesn't support",
        "peer sent excess",
        "cannot decrypt peer's message",
        "tls handshake eof",
    ]
    .iter()
    .any(|text| cause.contains(text))
}

/// Unpacks and hashes the download into `part`, and renames it to `target` if
/// it is the pinned file. A rename, because a running engine may have the old
/// file mapped into memory.
fn save(
    part: NamedTempFile,
    mut chunks: mpsc::Receiver<Chunk>,
    artifact: &Artifact,
    target: &Path,
    limit: u64,
) -> Result<(), DeliveryError> {
    let mut file = Unpacked {
        part,
        hasher: Sha256::new(),
        size: 0,
        limit,
    };
    // Unpacks into memory, so an error it returns is about the download and
    // never about the disk.
    let mut decoder = GzDecoder::new(Vec::new());
    loop {
        match chunks.blocking_recv() {
            Some(Chunk::Data(chunk)) => {
                for piece in chunk.chunks(UNPACK_STEP) {
                    decoder.write_all(piece).map_err(damaged)?;
                    file.write(decoder.get_ref())?;
                    decoder.get_mut().clear();
                }
            }
            Some(Chunk::End) => break,
            None => return Err(DeliveryError::Interrupted("it was stopped".to_owned())),
        }
    }
    file.write(&decoder.finish().map_err(damaged)?)?;

    if !hex(&file.hasher.finalize()).eq_ignore_ascii_case(&artifact.sha256) {
        return Err(DeliveryError::ChecksumMismatch(artifact.file_name.clone()));
    }
    match file.part.persist(target) {
        Ok(_) => Ok(()),
        // Windows does not replace a file a running engine has mapped. If that
        // one is what was downloaded, nothing is missing.
        Err(_) if verify_sha256(target, &artifact.sha256).is_ok() => Ok(()),
        Err(error) => Err(write_error(error.error)),
    }
}

struct Unpacked {
    part: NamedTempFile,
    hasher: Sha256,
    size: u64,
    limit: u64,
}

impl Unpacked {
    fn write(&mut self, data: &[u8]) -> Result<(), DeliveryError> {
        self.size += data.len() as u64;
        if self.size > self.limit {
            return Err(too_large(self.limit));
        }
        self.hasher.update(data);
        self.part.write_all(data).map_err(write_error)
    }
}

pub(super) fn hex(digest: &[u8]) -> String {
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Whether the file may belong to a download that is still running.
fn is_running_download(name: &str, metadata: &Metadata) -> bool {
    name.contains(PART) && !older_than(metadata, PART_MAX_AGE)
}

/// A time in the future counts as new: the clock may have been set back.
fn older_than(metadata: &Metadata, age: Duration) -> bool {
    metadata
        .modified()
        .is_ok_and(|modified| modified.elapsed().is_ok_and(|elapsed| elapsed > age))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature `map_err` calls"
)]
fn damaged(error: io::Error) -> DeliveryError {
    DeliveryError::Damaged(error.to_string())
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature `map_err` calls"
)]
fn write_error(error: io::Error) -> DeliveryError {
    // `tempfile` wraps the system's error in one that names the full path,
    // which people should not be shown.
    DeliveryError::Write(match error.raw_os_error() {
        Some(_) => error.to_string(),
        None => error.kind().to_string(),
    })
}

fn stopped(_error: JoinError) -> DeliveryError {
    DeliveryError::Write(STOPPED.to_owned())
}

fn too_large(limit: u64) -> DeliveryError {
    DeliveryError::Damaged(format!("it is larger than {} MB", limit / (1024 * 1024)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test: a setup failure must fail it")]
mod tests {
    use std::sync::Arc;

    use axum::Router;
    use axum::body::Body;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, copy_bidirectional};
    use tokio::net::{TcpListener, TcpStream};
    use tokio_rustls::TlsAcceptor;
    use tokio_rustls::rustls::ServerConfig;
    use tokio_rustls::rustls::crypto::ring;
    use tokio_rustls::rustls::pki_types::PrivateKeyDer;
    use tokio_stream::{StreamExt as _, iter};

    use super::*;

    const KB: usize = 1024;

    /// Serves `body` in pieces, without saying how long it is.
    async fn serve(body: Vec<u8>) -> String {
        let router = Router::new().fallback(move || {
            let pieces: Vec<_> = body
                .chunks(KB)
                .map(|piece| Ok::<_, io::Error>(piece.to_vec()))
                .collect();
            async move { Body::from_stream(iter(pieces)) }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        url
    }

    fn gzip(data: &[u8], level: Compression) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), level);
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    #[tokio::test]
    async fn an_endless_download_and_a_gzip_bomb_are_cut_off() {
        let limits = Limits {
            download: 64 * KB as u64,
            file: 256 * KB as u64,
            idle: LIMITS.idle,
        };
        let data = vec![0; 200 * KB];
        let bomb = vec![0; 300 * KB];
        let digest = hex(&Sha256::digest(&data));
        for (body, fits) in [
            (gzip(&data, Compression::best()), true),
            (gzip(&data, Compression::none()), false),
            (gzip(&bomb, Compression::best()), false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let artifact = Artifact {
                file_name: "cardigann-new.cwasm".to_owned(),
                url: serve(body).await,
                sha256: digest.clone(),
            };
            let delivery = Delivery {
                limits,
                ..Delivery::new(Client::direct(), artifact, dir.path().to_owned(), None)
            };
            let result = delivery.ensure(&|_, _| {}).await;
            if fits {
                result.unwrap();
            } else {
                let error = result.unwrap_err();
                assert!(matches!(&error, DeliveryError::Damaged(_)), "{error:?}");
                assert!(error.cause().unwrap().contains("larger than"), "{error:?}");
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }
    }

    /// Answers one TLS connection after another with a certificate nobody
    /// trusts.
    async fn untrusted_site() -> u16 {
        let certified = rcgen::generate_simple_self_signed(["localhost".to_owned()]).unwrap();
        let key = PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
        #[allow(deprecated, reason = "the ring provider the rest of the binary uses")]
        let provider = Arc::new(ring::default_provider());
        let config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certified.cert.der().clone()], key)
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                // The client hangs up.
                let _ = acceptor.accept(socket).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn a_check_that_dies_did_not_write_anything() {
        let artifact = Artifact {
            file_name: String::new(),
            url: String::new(),
            sha256: String::new(),
        };
        let mut texts = Vec::new();
        for offline in [None, Some(PathBuf::from("by-hand.cwasm"))] {
            let delivery =
                Delivery::new(Client::direct(), artifact.clone(), PathBuf::new(), offline);
            let died: Result<(), _> = delivery.check(|| panic!("secret detail")).await;
            let error = died.unwrap_err();
            texts.push(error.to_string());
        }
        assert_eq!(
            texts,
            [
                "The file of the Prowlarr-based engine could not be read: it stopped unexpectedly.",
                "The file set in CARDIGANN_ENGINE_PATH could not be read: it stopped unexpectedly.",
            ]
        );
    }

    /// Speaks no TLS at all.
    async fn plain_site() -> u16 {
        let url = Url::parse(&serve(b"hello".to_vec()).await).unwrap();
        url.port().unwrap()
    }

    /// Opens every tunnel it is asked for.
    async fn open_proxy() -> Url {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut request = [0; 1024];
                    let read = client.read(&mut request).await.unwrap();
                    let request = String::from_utf8_lossy(&request[..read]).into_owned();
                    let site = request.split(' ').nth(1).unwrap();
                    let mut site = TcpStream::connect(site).await.unwrap();
                    let _ = client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
                    let _ = copy_bidirectional(&mut client, &mut site).await;
                });
            }
        });
        Url::parse(&url).unwrap()
    }

    #[tokio::test]
    async fn a_request_that_got_no_answer_says_what_was_in_the_way() {
        const INSECURE: &str = "A secure connection to the server that has the Prowlarr-based \
             engine could not be made. Check this server's clock, and any proxy that inspects \
             traffic.";
        const STALLED: &str = "Downloading the Prowlarr-based engine took too long or stalled.";
        const UNREACHABLE: &str =
            "The server that has the Prowlarr-based engine could not be reached.";
        const PROXY: &str = "The Prowlarr-based engine could not be downloaded, because the proxy \
             or VPN is not available or refused the connection.";

        let through = |net: &Client, port: u16| {
            let artifact = Artifact {
                file_name: "cardigann-new.cwasm".to_owned(),
                url: format!("https://localhost:{port}/engine.gz"),
                sha256: String::new(),
            };
            Delivery::new(net.clone(), artifact, PathBuf::new(), None)
        };
        let direct = Client::direct();
        let proxied = Client::for_proxy(&open_proxy().await, &[]);
        let mut wrong = Vec::new();
        for port in [untrusted_site().await, plain_site().await] {
            for net in [&direct, &proxied] {
                let dir = tempfile::tempdir().unwrap();
                let delivery = Delivery {
                    dir: dir.path().to_owned(),
                    ..through(net, port)
                };
                let error = delivery.ensure(&|_, _| {}).await.unwrap_err();
                assert!(!error.permanent());
                if error.to_string() != INSECURE {
                    wrong.push(format!("{error:?}"));
                }
            }
        }
        for (cause, without, with) in [
            ("invalid peer certificate: Expired", INSECURE, INSECURE),
            ("received fatal alert: HandshakeFailure", INSECURE, INSECURE),
            (
                "received corrupt message of type Handshake(Other)",
                INSECURE,
                INSECURE,
            ),
            ("peer is incompatible: Tls12NotOffered", INSECURE, INSECURE),
            (
                "peer misbehaved: IllegalMiddleboxChangeCipherSpec",
                INSECURE,
                INSECURE,
            ),
            ("tls handshake eof", INSECURE, INSECURE),
            (
                "received unexpected message: got ApplicationData when expecting Handshake",
                INSECURE,
                INSECURE,
            ),
            (
                "received unexpected handshake message: got Finished when expecting ServerHello",
                INSECURE,
                INSECURE,
            ),
            // The HTTP client's, about an answer it did not ask for.
            (
                "received unexpected message from connection",
                UNREACHABLE,
                PROXY,
            ),
            ("operation timed out", STALLED, STALLED),
            ("dns error", UNREACHABLE, PROXY),
        ] {
            let error = NetError::Request(format!(
                "error sending request: client error (Connect): {cause}"
            ));
            for (net, wanted) in [(&direct, without), (&proxied, with)] {
                let told = through(net, 1).refused(&error).to_string();
                if told != wanted {
                    wrong.push(format!("{cause}: {told}"));
                }
            }
        }
        let unavailable = through(&proxied, 1).refused(&NetError::ProxyUnavailable);
        assert_eq!(unavailable.to_string(), PROXY);
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[tokio::test]
    async fn a_silent_server_is_given_up_on() {
        let body = gzip(&vec![7; 200 * KB], Compression::none());
        for sends_body in [true, false] {
            let body = body.clone();
            let router = Router::new().fallback(move || {
                let start = body[..KB].to_vec();
                async move {
                    if !sends_body {
                        std::future::pending::<()>().await;
                    }
                    let start = iter([Ok::<_, io::Error>(start)]);
                    Body::from_stream(start.chain(tokio_stream::pending()))
                }
            });
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let artifact = Artifact {
                file_name: "cardigann-new.cwasm".to_owned(),
                url: format!("http://{}/", listener.local_addr().unwrap()),
                sha256: String::new(),
            };
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let dir = tempfile::tempdir().unwrap();
            let delivery = Delivery {
                limits: Limits {
                    idle: Duration::from_millis(200),
                    ..LIMITS
                },
                ..Delivery::new(Client::direct(), artifact, dir.path().to_owned(), None)
            };
            let ensured = timeout(Duration::from_secs(20), delivery.ensure(&|_, _| {}));
            let error = ensured.await.unwrap().unwrap_err();
            assert!(matches!(&error, DeliveryError::Stalled(_)), "{error:?}");
            assert!(!error.permanent());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    /// Stands in for Windows, which refuses to replace a mapped file: here the
    /// rename fails because the part file is gone.
    #[test]
    fn a_failed_rename_is_fine_when_the_target_is_already_right() {
        let data = b"the engine";
        for (existing, fits) in [(&data[..], true), (b"another", false)] {
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().join("cardigann-new.cwasm");
            std::fs::write(&target, existing).unwrap();
            let part = create_part(dir.path(), "cardigann-new.cwasm.part-").unwrap();
            std::fs::remove_file(part.path()).unwrap();
            let (chunks, received) = mpsc::channel(2);
            let packed = gzip(data, Compression::fast());
            chunks.blocking_send(Chunk::Data(packed.into())).ok();
            chunks.blocking_send(Chunk::End).ok();
            let artifact = Artifact {
                file_name: "cardigann-new.cwasm".to_owned(),
                url: String::new(),
                sha256: hex(&Sha256::digest(data)),
            };
            let saved = save(part, received, &artifact, &target, LIMITS.file);
            if fits {
                saved.unwrap();
            } else {
                let error = saved.unwrap_err();
                assert!(matches!(&error, DeliveryError::Write(_)), "{error:?}");
                let text = error.to_string();
                assert!(!text.contains(&*dir.path().to_string_lossy()), "{text}");
            }
        }
    }

    #[test]
    fn deleting_goes_on_after_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        for name in ["a", "b"] {
            std::fs::write(path(name), b"x").unwrap();
        }
        // Deleting a directory as a file fails.
        std::fs::create_dir(path("stuck")).unwrap();
        delete_all([path("gone"), path("a")].into_iter()).unwrap();
        let error = delete_all([path("gone"), path("stuck"), path("b")].into_iter()).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::NotFound);
        assert!(!path("a").exists());
        assert!(!path("b").exists());
    }
}
