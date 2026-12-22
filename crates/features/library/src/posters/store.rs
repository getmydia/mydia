//! Hosted poster files (`Mydia.Media.PosterStore`): uploads and copies of a
//! folder's image live under `<generated media>/posters/` as
//! `<media item id>-<first 8 hex digits of the SHA-256>.<ext>` and are served
//! at `/generated/posters/<name>`.

use std::fmt::Write as _;
use std::path::Path;

use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{MAX_POSTER_BYTES, PosterError, detect_image_content_type};

const URL_PREFIX: &str = "/generated/posters/";

/// The file name of a hosted poster's URL; `None` for a provider's poster.
pub(crate) fn hosted_name(url: &str) -> Option<&str> {
    url.strip_prefix(URL_PREFIX)
        .filter(|name| !name.is_empty() && !name.contains('/') && *name != "." && *name != "..")
}

/// Removes the hosted file behind `url`; any other value is ignored.
pub(crate) async fn delete(base: &Path, url: Option<&str>) {
    if let Some(name) = url.and_then(hosted_name) {
        let _ = tokio::fs::remove_file(base.join("posters").join(name)).await;
    }
}

/// Stores `bytes` as a poster of `item` and returns its URL.
pub(crate) async fn write(base: &Path, item: Uuid, bytes: &[u8]) -> Result<String, PosterError> {
    if bytes.len() as u64 > MAX_POSTER_BYTES {
        return Err(PosterError::TooLarge);
    }
    let ext = match detect_image_content_type(bytes) {
        Some("image/jpeg") => "jpg",
        Some("image/png") => "png",
        Some("image/webp") => "webp",
        _ => return Err(PosterError::UnsupportedFormat),
    };
    let digest = Sha256::digest(bytes)
        .iter()
        .take(4)
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        });
    let name = format!("{item}-{digest}.{ext}");
    let dir = base.join("posters");
    tokio::fs::create_dir_all(&dir).await?;
    let path = dir.join(&name);
    // The name says what is in the file, so one that exists is already right
    // and may be being read.
    if !tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_file()) {
        let tmp = dir.join(format!(".{name}.{}.tmp", Uuid::new_v4().simple()));
        let written = async {
            tokio::fs::write(&tmp, bytes).await?;
            tokio::fs::rename(&tmp, &path).await
        }
        .await;
        if let Err(error) = written {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(error.into());
        }
    }
    Ok(format!("{URL_PREFIX}{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_name_is_hosted() {
        assert_eq!(hosted_name("/generated/posters/a.jpg"), Some("a.jpg"));
        assert_eq!(hosted_name("/generated/posters/../a.jpg"), None);
        assert_eq!(hosted_name("/generated/posters/.."), None);
        assert_eq!(hosted_name("/generated/posters/"), None);
        assert_eq!(hosted_name("/abc.jpg"), None);
    }
}
