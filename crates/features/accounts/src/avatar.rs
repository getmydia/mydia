//! Uploaded profile pictures (Elixir's `Mydia.Accounts.Avatar`): stored under
//! `<generated media>/avatars/` and served at `/generated/avatars/<name>`.
//!
//! The type comes from the file's own signature, never from the name the
//! browser sent, so a stored avatar is always one of the four raster formats.

use std::path::{Path, PathBuf};

use mydia_db::types::DbUuid;
use rand::RngCore as _;
use sea_orm::EntityTrait as _;
use uuid::Uuid;

use crate::entities::users;
use crate::{Accounts, AccountsError, ProfileUpdate, User};

/// `allow_upload(:avatar, max_file_size: 5_000_000)`.
pub const MAX_AVATAR_BYTES: usize = 5_000_000;
/// Where uploaded avatars are served.
pub(crate) const AVATAR_URL_PREFIX: &str = "/generated/avatars/";

pub(crate) const TOO_LARGE: &str = "Image is too large (maximum 5MB)";
const BAD_TYPE: &str = "Unacceptable file type. Please upload a JPG, PNG, WebP, or GIF.";

/// The extension of the image format `bytes` starts with.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("webp")
    } else {
        None
    }
}

/// The content type of a stored avatar, or `None` when `name` is not the name
/// of one (`avatar-<user id>-<ms>-<hex>.<ext>`): no separators, no dot files.
pub(crate) fn content_type(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.rsplit_once('.')?;
    let safe =
        stem.starts_with("avatar-") && stem.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !safe {
        return None;
    }
    match ext {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// The file of an uploaded avatar `user` owns; `None` for an external URL or
/// a file named after someone else.
fn owned_file(dir: &Path, user: Uuid, url: Option<&str>) -> Option<PathBuf> {
    let name = url?.strip_prefix(AVATAR_URL_PREFIX)?;
    (content_type(name).is_some() && name.starts_with(&format!("avatar-{user}-")))
        .then(|| dir.join(name))
}

impl Accounts {
    pub(crate) fn avatar_dir(&self) -> PathBuf {
        self.generated_base
            .get()
            .cloned()
            .unwrap_or_else(mydia_config::generated_media_base)
            .join("avatars")
    }

    /// Stores `bytes` as the user's avatar and deletes the uploaded one it
    /// replaces (`Avatar.store_avatar/3`).
    pub async fn store_avatar(&self, id: Uuid, bytes: &[u8]) -> Result<User, AccountsError> {
        if bytes.len() > MAX_AVATAR_BYTES {
            return Err(AccountsError::invalid("", TOO_LARGE));
        }
        let ext = image_extension(bytes).ok_or_else(|| AccountsError::invalid("", BAD_TYPE))?;
        if users::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .is_none()
        {
            return Err(AccountsError::NotFound);
        }
        let mut suffix = [0u8; 4];
        rand::rng().fill_bytes(&mut suffix);
        let name = format!(
            "avatar-{id}-{}-{:08x}.{ext}",
            self.clock.now().timestamp_millis(),
            u32::from_be_bytes(suffix)
        );
        let dir = self.avatar_dir();
        let path = dir.join(&name);
        tokio::fs::create_dir_all(&dir).await?;
        if let Err(error) = tokio::fs::write(&path, bytes).await {
            remove(&path).await;
            return Err(error.into());
        }
        let update = ProfileUpdate {
            display_name: None,
            avatar_url: Some(format!("{AVATAR_URL_PREFIX}{name}")),
        };
        let updated = self.update_profile(id, update).await;
        if updated.is_err() {
            remove(&path).await;
        }
        updated
    }

    /// `Avatar.delete_avatar_file/1`: removes the user's uploaded file behind
    /// `url`; a missing file is not an error.
    pub(crate) async fn delete_avatar_file(&self, id: Uuid, url: Option<&str>) {
        if let Some(path) = owned_file(&self.avatar_dir(), id, url) {
            remove(&path).await;
        }
    }
}

async fn remove(path: &Path) {
    if let Err(error) = tokio::fs::remove_file(path).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "Could not delete an avatar file");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_type_comes_from_the_signature() {
        assert_eq!(image_extension(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(image_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_extension(b"GIF89a.."), Some("gif"));
        assert_eq!(image_extension(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_extension(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(image_extension(b"<svg onload=alert(1)>"), None);
        assert_eq!(image_extension(b""), None);
    }

    #[test]
    fn only_avatar_names_are_served() {
        assert_eq!(content_type("avatar-a1-2-ff.webp"), Some("image/webp"));
        for name in [
            "../mydia.db",
            "avatar-1/../x.png",
            "avatar-1.svg",
            "avatar-1.png.html",
            "avatar-..png",
            "poster.png",
            ".png",
            "avatar-1",
        ] {
            assert_eq!(content_type(name), None, "{name}");
        }
    }

    #[test]
    fn only_the_users_own_upload_is_deleted() {
        let (me, other) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let dir = Path::new("avatars");
        let url = |id: Uuid| format!("{AVATAR_URL_PREFIX}avatar-{id}-1-ab.png");
        assert!(owned_file(dir, me, Some(&url(me))).is_some());
        assert_eq!(owned_file(dir, me, Some(&url(other))), None);
        assert_eq!(owned_file(dir, me, Some("https://example.com/a.png")), None);
        assert_eq!(owned_file(dir, me, None), None);
    }
}
