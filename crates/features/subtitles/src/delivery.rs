//! Subtitle bodies in a requested format (`Mydia.Subtitles.Delivery`).
//!
//! Sidecars are read from disk and converted. Embedded text tracks are
//! extracted with ffmpeg and cached under the system temp directory, keyed
//! by file mtime, size and the track's offset (so changing an offset never
//! serves a stale body).

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mydia_db::types::DbUuid;
use mydia_library::files::PlayableFile;
use mydia_media::{Tool, Tools};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::{subtitle_track_settings, subtitles};
use crate::error::SubtitlesError;
use crate::format::{self, Fmt};
use crate::offset;
use crate::tracks::TrackId;

const CACHE_ROOT: &str = "mydia-subtitles";
const EXTRACT_TIMEOUT: Duration = Duration::from_mins(1);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The root of the extracted-subtitle cache.
pub fn cache_dir() -> PathBuf {
    std::env::temp_dir().join(CACHE_ROOT)
}

/// `<cache>/<file>/<track>-<hash(mtime, size, offset)>.<fmt>`.
pub fn cache_path(
    file_id: Uuid,
    track: u32,
    stamp: (Option<std::time::SystemTime>, u64),
    format: Fmt,
    offset_ms: i32,
) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    (stamp.0, stamp.1, offset_ms).hash(&mut hasher);
    cache_dir().join(file_id.to_string()).join(format!(
        "{track}-{:x}.{}",
        hasher.finish(),
        format.as_str()
    ))
}

impl Subtitles {
    /// The stored offset of a track in milliseconds, `0` when none.
    pub async fn offset_ms(&self, file_id: Uuid, track_ref: &str) -> Result<i32, SubtitlesError> {
        let row = subtitle_track_settings::Entity::find()
            .filter(subtitle_track_settings::Column::MediaFileId.eq(DbUuid(file_id)))
            .filter(subtitle_track_settings::Column::TrackRef.eq(track_ref))
            .one(self.db.conn())
            .await?;
        Ok(row.map_or(0, |r| r.offset_ms))
    }

    /// `track` (an embedded index or a sidecar UUID) of `file` in `format`,
    /// shifted by the track's stored offset.
    pub async fn deliver(
        &self,
        file: &PlayableFile,
        track: &str,
        format: Fmt,
    ) -> Result<String, SubtitlesError> {
        match TrackId::parse(track).ok_or(SubtitlesError::SubtitleNotFound)? {
            TrackId::External(id) => self.deliver_external(file, id, format).await,
            TrackId::Embedded(index) => self.deliver_embedded(file, index, format).await,
        }
    }

    async fn deliver_external(
        &self,
        file: &PlayableFile,
        id: Uuid,
        format: Fmt,
    ) -> Result<String, SubtitlesError> {
        let row = subtitles::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(SubtitlesError::SubtitleNotFound)?;
        if row.media_file_id.0 != file.id {
            return Err(SubtitlesError::Unauthorized);
        }
        let raw = match tokio::fs::read(&row.file_path).await {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(SubtitlesError::FileNotFound);
            }
            Err(e) => return Err(e.into()),
        };
        let converted = format::convert(&raw, &row.format, format.as_str()).await?;
        let offset = self.offset_ms(file.id, &id.to_string()).await?;
        Ok(offset::shift(
            &converted,
            format.as_str(),
            i64::from(offset),
        ))
    }

    async fn deliver_embedded(
        &self,
        file: &PlayableFile,
        index: u32,
        format: Fmt,
    ) -> Result<String, SubtitlesError> {
        let path = local_media(file)?;
        let offset = self.offset_ms(file.id, &index.to_string()).await?;
        let stat = std::fs::metadata(&path).map_err(|_| SubtitlesError::MediaFileNotFound)?;
        let cached = cache_path(
            file.id,
            index,
            (stat.modified().ok(), stat.len()),
            format,
            offset,
        );
        if let Ok(body) = tokio::fs::read_to_string(&cached).await {
            return Ok(body);
        }
        let tracks = self.try_tracks(file).await?;
        let track = tracks
            .iter()
            .find(|t| t.track_id == TrackId::Embedded(index))
            .ok_or(SubtitlesError::SubtitleNotFound)?;
        if !track.deliverable {
            return Err(SubtitlesError::ImageSubtitle);
        }
        let text = extract(&path, index, format).await?;
        let shifted = offset::shift(&text, format.as_str(), i64::from(offset));
        write_cache(&cached, &shifted).await;
        Ok(shifted)
    }
}

/// The local file behind `file`, or [`SubtitlesError::MediaFileNotFound`].
fn local_media(file: &PlayableFile) -> Result<PathBuf, SubtitlesError> {
    match &file.local_path {
        Some(path) if path.is_file() => Ok(path.clone()),
        _ => Err(SubtitlesError::MediaFileNotFound),
    }
}

/// `ffmpeg -v error -y -i IN -map 0:<idx> -f <srt|ass|webvtt> <tmp>`.
async fn extract(media: &Path, index: u32, format: Fmt) -> Result<String, SubtitlesError> {
    let tools = Tools::from_env()?;
    let out = std::env::temp_dir().join(format!(
        "mydia-subextract-{}-{}.{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed),
        format.as_str()
    ));
    let args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        media.into(),
        "-map".into(),
        format!("0:{index}").into(),
        "-f".into(),
        format.muxer().into(),
        out.clone().into(),
    ];
    // Removed however this ends, a caller hanging up mid-extraction
    // included (ffmpeg is killed with its future).
    let _remove = RemoveOnDrop(out.clone());
    tools.run(Tool::Ffmpeg, &args, EXTRACT_TIMEOUT).await?;
    let bytes = tokio::fs::read(&out).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Deletes a temporary file when dropped.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

async fn write_cache(path: &Path, body: &str) {
    let Some(dir) = path.parent() else { return };
    let written = async {
        tokio::fs::create_dir_all(dir).await?;
        tokio::fs::write(path, body).await
    }
    .await;
    if let Err(error) = written {
        tracing::warn!(%error, "failed to cache extracted subtitle");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn temp_output_is_removed_when_the_caller_hangs_up() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("mydia-subextract-test.vtt");
        std::fs::write(&path, "WEBVTT").expect("write");
        let (started, ready) = tokio::sync::oneshot::channel();
        let guarded = path.clone();
        let task = tokio::spawn(async move {
            let _remove = RemoveOnDrop(guarded);
            let _ = started.send(());
            std::future::pending::<()>().await;
        });
        ready.await.expect("task started");
        assert!(path.exists());
        task.abort();
        assert!(task.await.is_err_and(|e| e.is_cancelled()));
        assert!(!path.exists());
    }
}
