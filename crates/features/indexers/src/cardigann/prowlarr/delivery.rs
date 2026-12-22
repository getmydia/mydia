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

use super::Artifact;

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

/// Why there is no engine to load.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DeliveryError {
    #[error("this build has no published Cardigann engine")]
    NoPin,
    #[error("there is no Cardigann engine for {0}")]
    UnsupportedPlatform(String),
    /// Carries the file's name, never its path.
    #[error("{0} does not match the checksum in this build")]
    ChecksumMismatch(String),
    #[error("the Cardigann engine does not run on this server: {0}")]
    Incompatible(String),
    #[error("could not download the Cardigann engine: {0}")]
    Download(String),
    /// Reading an existing file counts too.
    #[error("could not use the Cardigann engine's file: {0}")]
    Write(String),
}

impl DeliveryError {
    /// Whether trying again with the same server version cannot help.
    pub fn permanent(&self) -> bool {
        match self {
            Self::NoPin
            | Self::UnsupportedPlatform(_)
            | Self::ChecksumMismatch(_)
            | Self::Incompatible(_) => true,
            Self::Download(_) | Self::Write(_) => false,
        }
    }
}

/// [`NetError`] leaves URLs out, which matters here: GitHub redirects to a
/// signed one.
impl From<NetError> for DeliveryError {
    fn from(error: NetError) -> Self {
        Self::Download(error.to_string())
    }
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
            let name = || {
                let name = path.file_name().unwrap_or_default();
                name.to_string_lossy().into_owned()
            };
            return match self.verify(path).await? {
                Ok(()) => Ok(path.clone()),
                Err(ToolError::ChecksumMismatch { .. }) => {
                    Err(DeliveryError::ChecksumMismatch(name()))
                }
                Err(error) => Err(DeliveryError::Write(format!("{}: {error}", name()))),
            };
        }
        let target = self.dir.join(&self.artifact.file_name);
        match self.verify(&target).await? {
            Ok(()) => {
                let dir = self.dir.clone();
                spawn_blocking(move || make_private(&dir))
                    .await
                    .map_err(stopped)?;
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

    /// Hashing over 100 MB takes long enough to need its own thread.
    async fn verify(&self, path: &Path) -> Result<Result<(), ToolError>, DeliveryError> {
        let path = path.to_owned();
        let sha256 = self.artifact.sha256.clone();
        spawn_blocking(move || verify_sha256(&path, &sha256))
            .await
            .map_err(stopped)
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
        let body = self.unless_idle(request).await?;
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
        while let Some(chunk) = self.unless_idle(body.chunk()).await? {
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

    /// Fails when the server is silent for too long.
    async fn unless_idle<T>(
        &self,
        answer: impl Future<Output = Result<T, NetError>>,
    ) -> Result<T, DeliveryError> {
        match timeout(self.limits.idle, answer).await {
            Ok(answer) => Ok(answer?),
            Err(_) => Err(DeliveryError::Download(
                "the server stopped answering".to_owned(),
            )),
        }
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
            None => return Err(DeliveryError::Download("it was stopped".to_owned())),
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

fn hex(digest: &[u8]) -> String {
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
    DeliveryError::Download(format!("the file arrived damaged: {error}"))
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

#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature `map_err` calls"
)]
fn stopped(error: JoinError) -> DeliveryError {
    DeliveryError::Write(error.to_string())
}

fn too_large(limit: u64) -> DeliveryError {
    DeliveryError::Download(format!("it is larger than {} MB", limit / (1024 * 1024)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test: a setup failure must fail it")]
mod tests {
    use axum::Router;
    use axum::body::Body;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tokio::net::TcpListener;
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
                assert!(error.to_string().contains("larger than"), "{error}");
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }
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
            assert!(matches!(&error, DeliveryError::Download(_)), "{error:?}");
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
