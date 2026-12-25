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
    tokio::fs::copy(from, to)
        .await
        .map(|_| ())
        .map_err(|e| err(&e, from))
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
