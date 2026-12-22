//! Content-addressed storage of generated files (`Mydia.Library.GeneratedMedia`):
//! `<base>/<type dir>/<xx>/<xx>/<md5 hex>.<ext>`, the layout the thumbnail
//! routes (`Library::trickplay_file`) read.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use md5::{Digest as _, Md5};

use super::tools::GenError;

/// A `GeneratedMedia` content type the job writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Cover,
    Sprite,
    Vtt,
    Preview,
}

impl Kind {
    fn directory(self) -> &'static str {
        match self {
            Kind::Cover => "covers",
            Kind::Sprite => "sprites",
            Kind::Vtt => "vtt",
            Kind::Preview => "previews",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Kind::Cover | Kind::Sprite => "jpg",
            Kind::Vtt => "vtt",
            Kind::Preview => "mp4",
        }
    }
}

/// The generated-media store under one base directory.
#[derive(Debug, Clone)]
pub struct Store {
    base: PathBuf,
}

impl Store {
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Store { base: base.into() }
    }

    /// Where content with `checksum` of `kind` lives (`get_path/2`).
    pub fn path(&self, kind: Kind, checksum: &str) -> PathBuf {
        let tier = |range: std::ops::Range<usize>| checksum.get(range).unwrap_or_default();
        self.base
            .join(kind.directory())
            .join(tier(0..2))
            .join(tier(2..4))
            .join(format!("{checksum}.{}", kind.extension()))
    }

    /// Stores `content` and returns its lowercase MD5 hex (`store/2`). The
    /// file is written beside its final name and renamed into place, so a
    /// reader never sees part of it.
    pub async fn store(&self, kind: Kind, content: &[u8]) -> Result<String, GenError> {
        let checksum = Md5::digest(content)
            .iter()
            .fold(String::with_capacity(32), |mut s, b| {
                let _ = write!(s, "{b:02x}");
                s
            });
        let path = self.path(kind, &checksum);
        let dir = path.parent().unwrap_or(&self.base).to_owned();
        tokio::fs::create_dir_all(&dir).await?;
        let tmp = dir.join(format!(".{checksum}.{}.tmp", uuid::Uuid::new_v4()));
        tokio::fs::write(&tmp, content).await?;
        if let Err(err) = tokio::fs::rename(&tmp, &path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(err.into());
        }
        Ok(checksum)
    }

    /// Stores the file at `source` (`store_file/2`).
    pub async fn store_file(&self, kind: Kind, source: &Path) -> Result<String, GenError> {
        let content = tokio::fs::read(source).await?;
        self.store(kind, &content).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_tiered_by_checksum() {
        let store = Store::new("/data/generated");
        assert_eq!(
            store.path(Kind::Cover, "abc123def456"),
            Path::new("/data/generated/covers/ab/c1/abc123def456.jpg")
        );
        assert_eq!(
            store.path(Kind::Vtt, "abc123"),
            Path::new("/data/generated/vtt/ab/c1/abc123.vtt")
        );
        assert_eq!(
            store.path(Kind::Preview, "abc123"),
            Path::new("/data/generated/previews/ab/c1/abc123.mp4")
        );
    }

    #[tokio::test]
    async fn stores_by_md5() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let store = Store::new(dir.path());
        let sum = store
            .store(Kind::Sprite, b"hello")
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(sum, "5d41402abc4b2a76b9719d911017c592");
        let bytes = std::fs::read(store.path(Kind::Sprite, &sum)).unwrap_or_default();
        assert_eq!(bytes, b"hello");
    }
}
