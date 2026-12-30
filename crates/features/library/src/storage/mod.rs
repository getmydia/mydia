//! Library storage (Elixir `Mydia.Storage`): local directories and
//! S3-compatible buckets behind one call shape.
//!
//! A library root is local unless it is `s3://<backend name>/<prefix>`.
//! Backends come from the `storage_backends` table and from YAML
//! `storage_backends:` / `STORAGE_BACKEND_<N>_*` (the database wins by name;
//! see [`backends`]). Read code resolves a [`Source`] through [`Storage`]
//! and asks it for a stat, a byte range or an [`Source::input`] for ffmpeg
//! (an absolute path, or a presigned URL for an object). Every call returns
//! a [`StorageError`]; only [`StorageErrorKind::NotFound`] means missing.

pub(crate) mod api;
pub mod backends;
mod error;
mod local;
pub mod respond;
mod s3;

pub(crate) use local::copy_contents;

use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::Stream;
use mydia_config::Config;
use mydia_core::clock::Clock;
use mydia_db::Db;

pub use backends::{BackendConfig, BackendInput, BackendView, StorageBackends};
pub use error::{StorageError, StorageErrorKind};

/// The directory (or key segment) the trash lives under
/// (`TrashStore.dir_name/0`). Listings and scans skip it.
pub const TRASH_DIR_NAME: &str = ".mydia-trash";

/// A stream of bytes read from storage.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, StorageError>> + Send>>;

/// One file in a storage location (`Mydia.Storage.Entry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub relative_path: String,
    pub size: u64,
    pub mtime: DateTime<Utc>,
}

/// A parsed library root (`Mydia.Storage.Location`): a local directory, or
/// a prefix inside a named S3 backend. `uri` is the root as stored.
#[derive(Clone)]
pub enum Location {
    Local {
        root: String,
    },
    S3 {
        backend: Arc<BackendConfig>,
        /// Empty, or ends with `/`.
        prefix: String,
        uri: String,
    },
}

impl fmt::Debug for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Location::Local { root } => f.debug_struct("Local").field("root", root).finish(),
            Location::S3 { backend, uri, .. } => f
                .debug_struct("S3")
                .field("backend", &backend.name)
                .field("uri", uri)
                .finish(),
        }
    }
}

impl Location {
    pub fn local(root: impl Into<String>) -> Self {
        Location::Local { root: root.into() }
    }

    pub fn s3(
        backend: Arc<BackendConfig>,
        prefix: impl Into<String>,
        uri: impl Into<String>,
    ) -> Self {
        Location::S3 {
            backend,
            prefix: prefix.into(),
            uri: uri.into(),
        }
    }

    /// The root as stored (a directory or `s3://...`).
    pub fn uri(&self) -> &str {
        match self {
            Location::Local { root } => root,
            Location::S3 { uri, .. } => uri,
        }
    }

    pub fn is_s3(&self) -> bool {
        matches!(self, Location::S3 { .. })
    }

    /// The same location narrowed to `rel_dir` (`Location.child/2`).
    #[must_use]
    pub fn child(&self, rel_dir: &str) -> Location {
        if matches!(rel_dir, "" | "." | "/") {
            return self.clone();
        }
        match self {
            Location::Local { root } => Location::Local {
                root: join(root, rel_dir),
            },
            Location::S3 {
                backend,
                prefix,
                uri,
            } => {
                let rel = rel_dir.trim_matches('/');
                Location::S3 {
                    backend: backend.clone(),
                    prefix: format!("{prefix}{rel}/"),
                    uri: join(uri, rel),
                }
            }
        }
    }

    /// The object key of `relative_path` (`Location.key/2`; S3 only).
    fn key(prefix: &str, relative_path: &str) -> String {
        format!("{prefix}{relative_path}")
    }

    /// Lists every file under the location, skipping the trash
    /// (`Storage.list/1`).
    pub async fn list(&self) -> Result<Vec<Entry>, StorageError> {
        match self {
            Location::Local { root } => local::list(root).await,
            Location::S3 {
                backend, prefix, ..
            } => s3::list(backend, prefix, false).await,
        }
    }

    /// The files directly inside the location (`Storage.list_dir/1`).
    pub async fn list_dir(&self) -> Result<Vec<Entry>, StorageError> {
        match self {
            Location::Local { root } => local::list_dir(root).await,
            Location::S3 {
                backend, prefix, ..
            } => s3::list(backend, prefix, true).await,
        }
    }

    /// Checks the location can be listed (`Storage.validate/1`).
    pub async fn validate(&self) -> Result<(), StorageError> {
        match self {
            Location::Local { root } => local::validate(root).await,
            Location::S3 {
                backend, prefix, ..
            } => s3::validate(backend, prefix).await,
        }
    }

    /// Names directly inside `rel_dir` (`Storage.ls`). A listing failure is
    /// an error, never an empty list.
    pub async fn ls(&self, rel_dir: &str) -> Result<Vec<String>, StorageError> {
        match self {
            Location::Local { root } => local::ls(&join(root, rel_dir)).await,
            Location::S3 {
                backend, prefix, ..
            } => s3::ls(backend, &dir_prefix(prefix, rel_dir)).await,
        }
    }

    /// Deletes everything under `rel_dir`, never the location itself
    /// (`Storage.delete_prefix/2`).
    pub async fn delete_prefix(&self, rel_dir: &str) -> Result<(), StorageError> {
        let segments: Vec<&str> = rel_dir.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() || segments.iter().any(|s| matches!(*s, "." | "..")) {
            return Err(StorageError::new(
                StorageErrorKind::Misconfigured,
                "refusing to delete a whole storage location",
            ));
        }
        match self {
            Location::Local { root } => local::delete_tree(&join(root, rel_dir)).await,
            Location::S3 {
                backend, prefix, ..
            } => s3::delete_prefix(backend, &dir_prefix(prefix, rel_dir)).await,
        }
    }
}

fn dir_prefix(prefix: &str, rel_dir: &str) -> String {
    if matches!(rel_dir, "" | "." | "/") {
        prefix.to_owned()
    } else {
        format!("{prefix}{}/", rel_dir.trim_matches('/'))
    }
}

/// One file inside a [`Location`] (`Mydia.Storage.Source`). `path` is the
/// absolute path of a local file or the `s3://` display path of an object:
/// use it for names and logs, never to open the file.
#[derive(Debug, Clone)]
pub struct Source {
    pub location: Location,
    pub relative_path: String,
    pub path: String,
}

impl Source {
    pub fn new(location: Location, relative_path: impl Into<String>) -> Self {
        let relative_path = relative_path.into();
        let path = join(location.uri(), &relative_path);
        Self {
            location,
            relative_path,
            path,
        }
    }

    /// A local file by absolute path (`Storage.at/1` on a local path).
    pub fn local_file(path: &str) -> Self {
        let stored = mydia_core::paths::to_stored(std::path::Path::new(path));
        let path = stored.as_str();
        let (dir, base) = match path.rfind('/') {
            Some(0) => ("/", &path[1..]),
            Some(i) => (&path[..i], &path[i + 1..]),
            None => (".", path),
        };
        Source::new(Location::local(dir), base)
    }

    pub fn is_s3(&self) -> bool {
        self.location.is_s3()
    }

    /// The local path, `None` for an object.
    pub fn local_path(&self) -> Option<PathBuf> {
        match &self.location {
            Location::Local { .. } => Some(mydia_core::paths::to_native(&self.path)),
            Location::S3 { .. } => None,
        }
    }

    fn key(&self) -> Option<(&Arc<BackendConfig>, String)> {
        match &self.location {
            Location::S3 {
                backend, prefix, ..
            } => Some((backend, Location::key(prefix, &self.relative_path))),
            Location::Local { .. } => None,
        }
    }

    /// Size and mtime; a directory is `NotFound` (`Storage.stat/1`).
    pub async fn stat(&self) -> Result<Entry, StorageError> {
        match self.key() {
            None => local::stat(&self.path, &self.relative_path).await,
            Some((backend, key)) => s3::stat(backend, &key, &self.relative_path, &self.path).await,
        }
    }

    /// Whether [`stat`](Self::stat) succeeds.
    pub async fn exists(&self) -> bool {
        self.stat().await.is_ok()
    }

    /// What to hand ffmpeg or ffprobe: the absolute path, or a presigned GET
    /// URL valid for 12 hours (`Storage.input/1`). Checks the file exists.
    /// Never log a presigned URL; see [`redact`].
    pub async fn input(&self) -> Result<String, StorageError> {
        self.stat().await?;
        match self.key() {
            None => Ok(self.path.clone()),
            Some((backend, key)) => s3::presign(backend, &key, &self.path).await,
        }
    }

    /// Exactly `length` bytes from `offset` as a stream (`Storage.stream_range/5`).
    /// A local file that ends early ends the stream; an object body shorter
    /// than promised ends with a `Provider` error. Retries are off for objects:
    /// a retry would replay bytes the caller already consumed.
    pub async fn stream_range(&self, offset: u64, length: u64) -> Result<ByteStream, StorageError> {
        match self.key() {
            None => local::stream_range(&self.path, offset, length).await,
            Some((backend, key)) => {
                s3::stream_range(backend, &key, &self.path, offset, length).await
            }
        }
    }

    /// `length` bytes from `offset` in memory (`Storage.read_range/3`).
    pub async fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, StorageError> {
        use futures::StreamExt as _;
        let mut stream = self.stream_range(offset, length).await?;
        let mut out = Vec::with_capacity(usize::try_from(length).unwrap_or(0).min(1 << 20));
        while let Some(chunk) = stream.next().await {
            out.extend_from_slice(&chunk?);
        }
        Ok(out)
    }

    /// The whole file in memory (`Storage.read/1`).
    pub async fn read(&self) -> Result<Vec<u8>, StorageError> {
        let size = self.stat().await?.size;
        if size == 0 {
            return Ok(Vec::new());
        }
        self.read_range(0, size).await
    }

    /// Writes `data` (`Storage.put_binary/3`). `exclusive` refuses an
    /// existing file with `Exists`; otherwise an existing file is replaced
    /// atomically. `mkdir` creates missing local parent directories.
    pub async fn put_binary(
        &self,
        data: Vec<u8>,
        exclusive: bool,
        mkdir: bool,
    ) -> Result<(), StorageError> {
        match self.key() {
            None => local::put_binary(&self.path, data, exclusive, mkdir).await,
            Some((backend, key)) => {
                if exclusive {
                    match self.stat().await {
                        Ok(_) => {
                            return Err(StorageError::new(
                                StorageErrorKind::Exists,
                                format!("already exists: {}", self.path),
                            ));
                        }
                        Err(e) if e.is_not_found() => {}
                        Err(e) => return Err(e),
                    }
                }
                s3::put(backend, &key, data.into(), exclusive, &self.path).await
            }
        }
    }

    /// Uploads (or copies) a local file here (`Storage.put_file/3`).
    pub async fn put_file(&self, local: &std::path::Path) -> Result<(), StorageError> {
        match self.key() {
            None => local::copy_file(local, std::path::Path::new(&self.path)).await,
            Some((backend, key)) => s3::put_file(backend, &key, local, &self.path).await,
        }
    }

    /// Deletes the file; one already gone is `Ok` (`Storage.delete/1`).
    pub async fn delete(&self) -> Result<(), StorageError> {
        match self.key() {
            None => local::delete(&self.path).await,
            Some((backend, key)) => s3::delete(backend, &key, &self.path).await,
        }
    }

    /// Downloads the file to a local path, creating its directory
    /// (`Storage.download/2`). A partial file is removed on failure.
    pub async fn download(&self, to: &std::path::Path) -> Result<(), StorageError> {
        use futures::StreamExt as _;
        use tokio::io::AsyncWriteExt as _;
        let size = self.stat().await?.size;
        let display = to.display().to_string();
        if let Some(dir) = to.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .map_err(|e| StorageError::from_io(&e, &dir.display().to_string()))?;
        }
        let mut file = tokio::fs::File::create(to)
            .await
            .map_err(|e| StorageError::from_io(&e, &display))?;
        let result: Result<(), StorageError> = async {
            if size > 0 {
                let mut stream = self.stream_range(0, size).await?;
                while let Some(chunk) = stream.next().await {
                    file.write_all(&chunk?)
                        .await
                        .map_err(|e| StorageError::from_io(&e, &display))?;
                }
            }
            file.flush()
                .await
                .map_err(|e| StorageError::from_io(&e, &display))
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(to).await;
        }
        result
    }
}

fn same_backend(a: &Location, b: &Location) -> bool {
    match (a, b) {
        (Location::Local { .. }, Location::Local { .. }) => true,
        (Location::S3 { backend: x, .. }, Location::S3 { backend: y, .. }) => x.name == y.name,
        _ => false,
    }
}

/// Copies `from` to `to` across any pair of backends (`Storage.copy/2`).
pub async fn copy(from: &Source, to: &Source) -> Result<(), StorageError> {
    if same_backend(&from.location, &to.location) {
        match (from.key(), to.key()) {
            (None, None) => {
                local::copy_file(
                    std::path::Path::new(&from.path),
                    std::path::Path::new(&to.path),
                )
                .await
            }
            (Some((backend, from_key)), Some((_, to_key))) => {
                s3::copy(backend, &from_key, &to_key, &from.path).await
            }
            _ => unreachable_pair(),
        }
    } else {
        transfer(from, to).await
    }
}

/// Copy then delete (`Storage.move/2`): a rename on one local filesystem,
/// a copy and delete otherwise. When the source delete fails the copy is
/// removed and the error returned.
pub async fn rename(from: &Source, to: &Source) -> Result<(), StorageError> {
    if same_backend(&from.location, &to.location) {
        match (from.key(), to.key()) {
            (None, None) => {
                local::rename(
                    std::path::Path::new(&from.path),
                    std::path::Path::new(&to.path),
                )
                .await
            }
            (Some(_), Some(_)) => {
                copy(from, to).await?;
                if let Err(e) = from.delete().await {
                    let _ = to.delete().await;
                    return Err(e);
                }
                Ok(())
            }
            _ => unreachable_pair(),
        }
    } else {
        transfer(from, to).await?;
        if let Err(e) = from.delete().await {
            let _ = to.delete().await;
            return Err(e);
        }
        Ok(())
    }
}

fn unreachable_pair() -> Result<(), StorageError> {
    Err(StorageError::new(
        StorageErrorKind::Misconfigured,
        "mismatched storage locations",
    ))
}

/// Between backends a local side is used in place; S3 to S3 goes through a
/// local temporary file.
async fn transfer(from: &Source, to: &Source) -> Result<(), StorageError> {
    if let Some(local) = from.local_path() {
        return to.put_file(&local).await;
    }
    if let Some(local) = to.local_path() {
        return from.download(&local).await;
    }
    let tmp = std::env::temp_dir().join(format!("mydia-transfer-{}", uuid::Uuid::new_v4()));
    let result = async {
        from.download(&tmp).await?;
        to.put_file(&tmp).await
    }
    .await;
    let _ = tokio::fs::remove_file(&tmp).await;
    result
}

/// `Path.join/2` on stored paths: one `/` between, a trailing `/` on `a` and
/// a leading `/` on `b` ignored; an empty `b` is `a`.
pub fn join(a: &str, b: &str) -> String {
    let b = b.trim_start_matches('/');
    if b.is_empty() {
        return a.to_owned();
    }
    let a_trim = a.trim_end_matches('/');
    if a_trim.is_empty() && a.starts_with('/') {
        return format!("/{b}");
    }
    format!("{a_trim}/{b}")
}

/// `Location.s3_path?/1`.
pub fn is_s3_path(path: &str) -> bool {
    path.starts_with("s3://")
}

/// `Location.parse_s3/1`: `(backend name, normalized prefix)`, the prefix
/// empty or ending with `/`.
pub fn parse_s3(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("s3://")?;
    let (name, prefix) = match rest.split_once('/') {
        Some((name, prefix)) => (name, prefix),
        None => (rest, ""),
    };
    if name.is_empty() {
        return None;
    }
    let joined = prefix
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("/");
    let prefix = if joined.is_empty() {
        String::new()
    } else {
        format!("{joined}/")
    };
    Some((name.to_owned(), prefix))
}

/// Strips the query string (presigned credentials) from a URL
/// (`Storage.redact/1`). Anything else passes through.
pub fn redact(text: &str) -> String {
    if text.starts_with("http") {
        match text.split_once('?') {
            Some((base, _)) => base.to_owned(),
            None => text.to_owned(),
        }
    } else {
        text.to_owned()
    }
}

/// Removes every URL query string from free text such as ffmpeg stderr
/// (`Storage.redact_text/1`).
pub fn redact_text(text: &str) -> String {
    static URL_QUERY: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        #[expect(clippy::unwrap_used, reason = "constant pattern")]
        regex::Regex::new(r#"(https?://[^\s'"?]+)\?[^\s'"]*"#).unwrap()
    });
    URL_QUERY.replace_all(text, "$1").into_owned()
}

/// Resolves stored paths and library roots to locations and sources, with
/// the backends from the database and the config (`Mydia.Storage` facade).
#[derive(Clone)]
pub struct Storage {
    backends: StorageBackends,
}

impl Storage {
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: &Config) -> Self {
        Self {
            backends: StorageBackends::new(db, clock, config),
        }
    }

    /// Over an existing backend service.
    pub fn from_backends(backends: StorageBackends) -> Self {
        Self { backends }
    }

    pub fn backends(&self) -> &StorageBackends {
        &self.backends
    }

    /// The location of a library root (`Storage.location/1`).
    pub async fn location(&self, root: &str) -> Result<Location, StorageError> {
        if !is_s3_path(root) {
            return Ok(Location::local(root));
        }
        let (name, prefix) = parse_s3(root).ok_or_else(|| malformed(root))?;
        let backend = self.backend(&name, root).await?;
        Ok(Location::s3(backend, prefix, root.trim_end_matches('/')))
    }

    /// The file `relative_path` under a library root (`Storage.source/1`).
    pub async fn source(&self, root: &str, relative_path: &str) -> Result<Source, StorageError> {
        Ok(Source::new(self.location(root).await?, relative_path))
    }

    /// Resolves a stored path: an absolute local path or `s3://<backend>/<key>`
    /// (`Storage.at/1`). An S3 source made here is rooted at the bucket, so
    /// its relative path is the key.
    pub async fn at(&self, path: &str) -> Result<Source, StorageError> {
        if !is_s3_path(path) {
            return Ok(Source::local_file(path));
        }
        let (name, prefix) = parse_s3(path).ok_or_else(|| malformed(path))?;
        let key = prefix.trim_end_matches('/');
        if key.is_empty() {
            return Err(StorageError::new(
                StorageErrorKind::Misconfigured,
                format!("storage path {path} names no object"),
            ));
        }
        let backend = self.backend(&name, path).await?;
        Ok(Source::new(
            Location::s3(backend, "", format!("s3://{name}")),
            key,
        ))
    }

    /// Names directly inside the directory at a stored path (`Storage.ls/1`).
    pub async fn ls(&self, dir: &str) -> Result<Vec<String>, StorageError> {
        if !is_s3_path(dir) {
            return local::ls(dir).await;
        }
        let rest = &dir["s3://".len()..];
        let (name, key) = rest.split_once('/').unwrap_or((rest, ""));
        let backend = self.backend(name, dir).await?;
        let key = key.trim_matches('/');
        let prefix = if key.is_empty() {
            String::new()
        } else {
            format!("{key}/")
        };
        s3::ls(&backend, &prefix).await
    }

    /// False for a missing file and for any lookup or storage error
    /// (`Storage.path_exists?/1`).
    pub async fn path_exists(&self, path: &str) -> bool {
        match self.at(path).await {
            Ok(source) => source.exists().await,
            Err(_) => false,
        }
    }

    /// Checks the backend's credentials and bucket by validating the bucket
    /// root (`Storage.test_connection/1`).
    pub async fn test_connection(backend: &BackendConfig) -> Result<(), StorageError> {
        Location::s3(
            Arc::new(backend.clone()),
            "",
            format!("s3://{}", backend.name),
        )
        .validate()
        .await
    }

    async fn backend(&self, name: &str, path: &str) -> Result<Arc<BackendConfig>, StorageError> {
        match self.backends.config_by_name(name).await {
            Ok(Some(backend)) => Ok(Arc::new(backend)),
            Ok(None) => Err(StorageError::new(
                StorageErrorKind::Misconfigured,
                format!("unknown storage backend in {path}"),
            )),
            Err(e) => Err(StorageError::new(
                StorageErrorKind::Provider,
                format!("could not read storage backends: {e}"),
            )),
        }
    }
}

fn malformed(path: &str) -> StorageError {
    StorageError::new(
        StorageErrorKind::Misconfigured,
        format!("malformed storage path {path}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_s3_normalizes_prefixes() {
        assert_eq!(
            parse_s3("s3://media"),
            Some(("media".into(), String::new()))
        );
        assert_eq!(
            parse_s3("s3://media//movies//a/"),
            Some(("media".into(), "movies/a/".into()))
        );
        assert_eq!(parse_s3("s3://"), None);
        assert_eq!(parse_s3("s3:///x"), None);
        assert_eq!(parse_s3("/local"), None);
    }

    #[test]
    fn join_like_elixir_path_join() {
        assert_eq!(
            join("s3://media/movies", "a/b.mkv"),
            "s3://media/movies/a/b.mkv"
        );
        assert_eq!(join("/media/", "/x"), "/media/x");
        assert_eq!(join("/", "x"), "/x");
        assert_eq!(join("/media", ""), "/media");
    }

    #[test]
    fn redact_strips_queries() {
        assert_eq!(redact("https://h/b/k?X-Amz-Signature=1"), "https://h/b/k");
        assert_eq!(
            redact_text("open 'http://h:9000/b/k.mkv?X-Amz-Credential=a&b=c' failed"),
            "open 'http://h:9000/b/k.mkv' failed"
        );
    }

    #[test]
    fn local_file_splits_dir_and_base() {
        let s = Source::local_file("/media/movies/a.mkv");
        assert_eq!(s.location.uri(), "/media/movies");
        assert_eq!(s.relative_path, "a.mkv");
        assert_eq!(s.path, "/media/movies/a.mkv");
    }
}
