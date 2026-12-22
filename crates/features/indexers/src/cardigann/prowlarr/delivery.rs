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
use tokio::sync::mpsc;
use tokio::task::{JoinError, spawn_blocking};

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
    /// Carries the file's name.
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
}

/// Keeps the engine's file in the cache directory.
pub struct Delivery {
    net: Client,
    artifact: Artifact,
    dir: PathBuf,
    offline: Option<PathBuf>,
    limits: Limits,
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
        }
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
                Err(ToolError::ChecksumMismatch { .. }) => {
                    Err(DeliveryError::ChecksumMismatch(path.display().to_string()))
                }
                Err(error) => Err(DeliveryError::Write(format!("{}: {error}", path.display()))),
            };
        }
        let target = self.dir.join(&self.artifact.file_name);
        match self.verify(&target).await? {
            Ok(()) => return Ok(target),
            Err(ToolError::ChecksumMismatch { .. }) => tracing::warn!(
                file = %self.artifact.file_name,
                "Cardigann engine: the file on disk is damaged, downloading it again"
            ),
            // Mostly a missing file. One that cannot be read is no better.
            Err(_) => {}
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

        let body = self
            .net
            .get_stream(&self.artifact.url, DOWNLOAD_TIMEOUT)
            .await?;
        // The part file belongs to the thread that writes it, which removes it
        // unless it receives the end of the download.
        let (chunks, received) = mpsc::channel(QUEUED_CHUNKS);
        let artifact = self.artifact.clone();
        let target = target.to_owned();
        let limit = self.limits.file;
        let writer = spawn_blocking(move || save(part, received, &artifact, &target, limit));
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
        while let Some(chunk) = body.chunk().await? {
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
            if name == self.artifact.file_name.as_str()
                || (name.contains(PART) && !older_than(&metadata, PART_MAX_AGE))
            {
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
    /// to delete. Does blocking file work.
    pub fn cache_bytes(&self) -> Option<u64> {
        let files = self.files().ok()?;
        (!files.is_empty()).then(|| files.iter().map(|(_, metadata)| metadata.len()).sum())
    }

    /// Deletes every version of the engine, and the directory if that empties
    /// it. Does blocking file work.
    pub fn delete_cache(&self) -> io::Result<()> {
        for (path, _) in self.files()? {
            std::fs::remove_file(path)?;
        }
        // Fails when something else is in there, which then stays.
        let _ = std::fs::remove_dir(&self.dir);
        Ok(())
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

enum Chunk {
    Data(Bytes),
    /// Tells a finished download from one that was dropped.
    End,
}

/// Creates the directory, private to this account, and an empty file in it
/// that is deleted when dropped.
fn create_part(dir: &Path, prefix: &str) -> io::Result<NamedTempFile> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        // Network shares often refuse this. The checksum is what decides
        // whether a file is used, so that is no reason to do without.
        if let Err(error) = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)) {
            tracing::debug!(%error, "Cardigann engine: could not make its directory private");
        }
    }
    // Mode 0600 on Unix.
    tempfile::Builder::new().prefix(prefix).tempfile_in(dir)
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
            None => return Err(DeliveryError::Download("it was stopped".to_owned())),
        }
    }
    file.write(&decoder.finish().map_err(damaged)?)?;

    if !hex(&file.hasher.finalize()).eq_ignore_ascii_case(&artifact.sha256) {
        return Err(DeliveryError::ChecksumMismatch(artifact.file_name.clone()));
    }
    file.part
        .persist(target)
        .map_err(|error| write_error(error.error))?;
    Ok(())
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
    DeliveryError::Write(error.to_string())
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
    use tokio_stream::iter;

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
}
