//! Local-disk storage (`Mydia.Storage.Local`), a thin wrapper over
//! `tokio::fs`.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use futures::StreamExt as _;
use tokio::io::{AsyncReadExt as _, AsyncSeekExt as _, AsyncWriteExt as _};
use tokio_util::io::ReaderStream;

use super::{ByteStream, Entry, StorageError, StorageErrorKind, TRASH_DIR_NAME};

const CHUNK: usize = 256 * 1024;

fn err(e: &std::io::Error, path: &Path) -> StorageError {
    StorageError::from_io(e, &path.display().to_string())
}

/// The modification time, truncated to the second.
fn mtime(meta: &std::fs::Metadata) -> DateTime<Utc> {
    meta.modified()
        .ok()
        .and_then(|t| DateTime::from_timestamp(DateTime::<Utc>::from(t).timestamp(), 0))
        .unwrap_or(DateTime::UNIX_EPOCH)
}

pub(super) async fn validate(root: &str) -> Result<(), StorageError> {
    tokio::fs::read_dir(root)
        .await
        .map(|_| ())
        .map_err(|e| err(&e, Path::new(root)))
}

pub(super) async fn stat(path: &str, rel: &str) -> Result<Entry, StorageError> {
    match tokio::fs::metadata(path).await {
        Ok(meta) if meta.is_file() => Ok(Entry {
            relative_path: rel.to_owned(),
            size: meta.len(),
            mtime: mtime(&meta),
        }),
        Ok(_) => Err(StorageError::new(
            StorageErrorKind::NotFound,
            format!("not a regular file: {path}"),
        )),
        Err(e) => Err(err(&e, Path::new(path))),
    }
}

pub(super) async fn stream_range(
    path: &str,
    offset: u64,
    length: u64,
) -> Result<ByteStream, StorageError> {
    let p = PathBuf::from(path);
    let mut file = tokio::fs::File::open(&p).await.map_err(|e| err(&e, &p))?;
    if offset > 0 {
        file.seek(SeekFrom::Start(offset))
            .await
            .map_err(|e| err(&e, &p))?;
    }
    let display = path.to_owned();
    Ok(Box::pin(
        ReaderStream::with_capacity(file.take(length), CHUNK)
            .map(move |r| r.map_err(|e| StorageError::from_io(&e, &display))),
    ))
}

pub(super) async fn put_binary(
    path: &str,
    data: Vec<u8>,
    exclusive: bool,
    mkdir: bool,
) -> Result<(), StorageError> {
    let dest = PathBuf::from(path);
    if mkdir {
        mkdir_parent(&dest).await?;
    }
    if exclusive {
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .await
            .map_err(|e| err(&e, &dest))?;
        file.write_all(&data).await.map_err(|e| err(&e, &dest))?;
        return file.flush().await.map_err(|e| err(&e, &dest));
    }
    let tmp = PathBuf::from(format!("{path}.tmp-{}", uuid::Uuid::new_v4().simple()));
    let result = async {
        tokio::fs::write(&tmp, &data).await?;
        tokio::fs::rename(&tmp, &dest).await
    }
    .await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err(&e, &dest));
    }
    Ok(())
}

async fn mkdir_parent(path: &Path) -> Result<(), StorageError> {
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|e| err(&e, dir))?;
    }
    Ok(())
}

/// Copies `from` to `to` (overwriting), creating `to`'s directory. The
/// mode is copied when the filesystem allows it (`Local.copy_file/2`).
pub(super) async fn copy_file(from: &Path, to: &Path) -> Result<(), StorageError> {
    mkdir_parent(to).await?;
    copy_contents(from, to).await.map_err(|e| err(&e, from))
}

/// Copies `from` over `to`, then gives `to` the source's mode when the
/// filesystem allows it. Use it instead of `std::fs::copy` for media, which
/// reports a refused chmod as a failed copy although every byte has landed:
/// ZFS datasets with `NFSv4` ACLs, SMB/CIFS, some NFS exports and FUSE mounts
/// refuse it with `EPERM`, and decide the mode themselves anyway.
pub(crate) async fn copy_contents(from: &Path, to: &Path) -> std::io::Result<()> {
    let (from, to) = (from.to_owned(), to.to_owned());
    tokio::task::spawn_blocking(move || copy_contents_blocking(&from, &to))
        .await
        .map_err(std::io::Error::other)?
}

#[cfg(target_os = "linux")]
fn copy_contents_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let mut source = std::fs::File::open(from)?;
    let meta = source.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the source is not a regular file",
        ));
    }
    // Read, write and execute only: a downloaded file must not bring a setuid
    // or setgid bit into the library.
    let mode = meta.permissions().mode() & 0o777;
    let mut dest = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(to)?;
    std::io::copy(&mut source, &mut dest)?;
    if let Err(error) = dest.set_permissions(std::fs::Permissions::from_mode(mode)) {
        tracing::debug!(
            from = %from.display(),
            to = %to.display(),
            %error,
            "Copied the file but could not copy its mode"
        );
    }
    Ok(())
}

/// The system copy calls of macOS (which clones on APFS) and Windows do not
/// end in a chmod that can fail the copy.
#[cfg(not(target_os = "linux"))]
fn copy_contents_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to).map(|_| ())
}

/// `File.rename/2`, falling back to copy and delete across filesystems.
pub(super) async fn rename(from: &Path, to: &Path) -> Result<(), StorageError> {
    mkdir_parent(to).await?;
    match tokio::fs::rename(from, to).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            tracing::warn!(
                from = %from.display(),
                to = %to.display(),
                "The destination is on a different filesystem, so the file is copied instead of \
                 renamed: slow for large media, and it takes the space twice while it runs. If \
                 this is the trash, point MYDIA_TRASH_DIR at a folder on the library's filesystem"
            );
            copy_file(from, to).await?;
            if let Err(e) = tokio::fs::remove_file(from).await {
                if e.kind() == std::io::ErrorKind::NotFound {
                    // Removed by someone else mid-copy: the goal state is reached.
                    return Ok(());
                }
                let _ = tokio::fs::remove_file(to).await;
                return Err(err(&e, from));
            }
            Ok(())
        }
        Err(e) => Err(err(&e, from)),
    }
}

pub(super) async fn delete(path: &str) -> Result<(), StorageError> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(&e, Path::new(path))),
    }
}

pub(super) async fn delete_tree(path: &str) -> Result<(), StorageError> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(&e, Path::new(path))),
    }
}

pub(super) async fn ls(dir: &str) -> Result<Vec<String>, StorageError> {
    let mut entries = tokio::fs::read_dir(dir)
        .await
        .map_err(|e| err(&e, Path::new(dir)))?;
    let mut names = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|e| err(&e, Path::new(dir)))?
    {
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    Ok(names)
}

pub(super) async fn list_dir(root: &str) -> Result<Vec<Entry>, StorageError> {
    let names = ls(root).await?;
    let mut out = Vec::new();
    for name in names {
        let path = Path::new(root).join(&name);
        if let Ok(meta) = tokio::fs::metadata(&path).await
            && meta.is_file()
        {
            out.push(Entry {
                relative_path: name,
                size: meta.len(),
                mtime: mtime(&meta),
            });
        }
    }
    Ok(out)
}

/// Every regular file under `root`, skipping trash directories.
pub(super) async fn list(root: &str) -> Result<Vec<Entry>, StorageError> {
    validate(root).await?;
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::from(root)];
    while let Some(dir) = stack.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let path = entry.path();
            let Ok(meta) = tokio::fs::metadata(&path).await else {
                continue;
            };
            if meta.is_dir() {
                if entry.file_name() != TRASH_DIR_NAME {
                    stack.push(path);
                }
            } else if meta.is_file() {
                let rel = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                out.push(Entry {
                    relative_path: rel,
                    size: meta.len(),
                    mtime: mtime(&meta),
                });
            }
        }
    }
    Ok(out)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[tokio::test]
    async fn copy_contents_overwrites_and_copies_the_mode() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("a.mkv"), dir.path().join("b.mkv"));
        std::fs::write(&from, "new").unwrap();
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o4640)).unwrap();
        std::fs::write(&to, "longer old content").unwrap();

        copy_contents(&from, &to).await.unwrap();

        assert_eq!(std::fs::read_to_string(&to).unwrap(), "new");
        let mode = std::fs::metadata(&to).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o640, "the setuid bit is dropped");
    }

    #[tokio::test]
    async fn copy_contents_reports_a_missing_source() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("b.mkv");
        let error = copy_contents(&dir.path().join("a.mkv"), &to)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(!to.exists());
    }

    /// procfs takes writes to this file and refuses every chmod with `EPERM`,
    /// root's too, as a ZFS dataset with `NFSv4` ACLs or an SMB mount does.
    #[tokio::test]
    async fn copy_contents_succeeds_when_the_chmod_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a.mkv");
        std::fs::write(&from, "copied").unwrap();
        let to = Path::new("/proc/self/comm");
        let refused = std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o644));
        assert_eq!(
            refused.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );

        copy_contents(&from, to).await.unwrap();

        assert_eq!(std::fs::read_to_string(to).unwrap().trim(), "copied");
    }
}
