//! Subtitle bodies in a requested format (`Mydia.Subtitles.Delivery`).
//!
//! Sidecars are read from disk and converted. Embedded text tracks are
//! extracted with ffmpeg and cached under the system temp directory, keyed
//! by file mtime, size and the track's offset (so changing an offset never
//! serves a stale body).
//!
//! An extraction reads the whole media file, so it runs in its own task:
//! callers of one cache path share its result, success or failure, and it
//! finishes and is cached even when every caller has hung up.

use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mydia_db::types::DbUuid;
use mydia_library::files::PlayableFile;
use mydia_media::{MediaError, Tool, Tools};
use regex::Regex;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::{subtitle_track_settings, subtitles};
use crate::error::SubtitlesError;
use crate::flight;
use crate::format::{self, Fmt};
use crate::offset;
use crate::tracks::TrackId;

const CACHE_ROOT: &str = "mydia-subtitles";
pub(crate) const EXTRACT_TIMEOUT: Duration = Duration::from_mins(10);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
/// Full extractions started in this process (tests count them to check the
/// single flight).
static EXTRACTIONS_STARTED: AtomicUsize = AtomicUsize::new(0);

/// The number of full extractions started by this process so far.
#[doc(hidden)]
pub fn extractions_started() -> usize {
    EXTRACTIONS_STARTED.load(Ordering::Relaxed)
}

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
        let bytes = self.read_stored_path(&row.file_path).await?;
        let raw = String::from_utf8_lossy(&bytes).into_owned();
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
        let offset = self.offset_ms(file.id, &index.to_string()).await?;
        let (input, mtime, size) = self.media_input(file).await?;
        let cached = cache_path(file.id, index, (mtime, size), format, offset);
        if let Ok(body) = tokio::fs::read_to_string(&cached).await {
            return Ok(body);
        }
        self.require_text_track(file, index).await?;
        let extraction = FullExtraction {
            file_id: file.id,
            index,
            format,
            offset_ms: offset,
            input,
            source_bytes: size,
            cached,
        };
        // Shared and detached: callers of this cache path get one outcome.
        flight::share(&extraction.cached.clone(), extraction.run())
            .await
            .map_err(SubtitlesError::Extraction)
    }

    /// Fails unless `index` is an embedded text track of `file`.
    pub(crate) async fn require_text_track(
        &self,
        file: &PlayableFile,
        index: u32,
    ) -> Result<(), SubtitlesError> {
        let tracks = self.try_tracks(file).await?;
        let track = tracks
            .iter()
            .find(|t| t.track_id == TrackId::Embedded(index))
            .ok_or(SubtitlesError::SubtitleNotFound)?;
        if !track.deliverable {
            return Err(SubtitlesError::ImageSubtitle);
        }
        Ok(())
    }
}

/// One whole-file extraction of an embedded track into the cache.
struct FullExtraction {
    file_id: Uuid,
    index: u32,
    format: Fmt,
    offset_ms: i32,
    input: String,
    source_bytes: u64,
    cached: PathBuf,
}

impl FullExtraction {
    async fn run(self) -> Result<String, String> {
        // A run that ended since the caller looked may have written it.
        if let Ok(body) = tokio::fs::read_to_string(&self.cached).await {
            return Ok(body);
        }
        EXTRACTIONS_STARTED.fetch_add(1, Ordering::Relaxed);
        let started = Instant::now();
        let extracted = extract(&self.input, self.index, self.format)
            .await
            .map_err(failure_reason);
        log_extraction(
            self.file_id,
            self.index,
            "full",
            started.elapsed(),
            self.source_bytes,
            extracted.as_ref().err(),
        );
        let shifted = offset::shift(&extracted?, self.format.as_str(), i64::from(self.offset_ms));
        write_cache(&self.cached, &shifted).await;
        Ok(shifted)
    }
}

/// What to log of a failed extraction.
pub(crate) fn failure_reason(error: SubtitlesError) -> String {
    match error {
        // Its message hides ffmpeg's own.
        SubtitlesError::Extraction(reason) => reason,
        other => other.to_string(),
    }
}

/// Logged by whoever ran ffmpeg, since no caller may be left to hear of it.
pub(crate) fn log_extraction(
    file_id: Uuid,
    track: u32,
    kind: &str,
    elapsed: Duration,
    source_bytes: u64,
    failure: Option<&String>,
) {
    let elapsed_ms = u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX);
    let Some(reason) = failure else {
        tracing::info!(
            %file_id,
            track,
            kind,
            elapsed_ms,
            source_bytes,
            "subtitle extracted"
        );
        return;
    };
    tracing::warn!(
        %file_id,
        track,
        kind,
        elapsed_ms,
        source_bytes,
        %reason,
        "subtitle extraction failed"
    );
}

/// The whole of track `index`.
async fn extract(input: &str, index: u32, format: Fmt) -> Result<String, SubtitlesError> {
    run_ffmpeg(input, index, &[], &[], format, EXTRACT_TIMEOUT).await
}

/// `-v error -y <before> -i IN -map 0:<idx> <after> -f <srt|ass|webvtt> <out>`.
pub(crate) fn ffmpeg_args(
    input: &str,
    index: u32,
    before_input: &[OsString],
    after_map: &[OsString],
    format: Fmt,
    out: &Path,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec!["-v".into(), "error".into(), "-y".into()];
    args.extend_from_slice(before_input);
    args.extend([
        "-i".into(),
        OsString::from(input),
        "-map".into(),
        format!("0:{index}").into(),
    ]);
    args.extend_from_slice(after_map);
    args.extend(["-f".into(), format.muxer().into(), out.into()]);
    args
}

/// One ffmpeg run of [`ffmpeg_args`] into a temporary file, and its body.
pub(crate) async fn run_ffmpeg(
    input: &str,
    index: u32,
    before_input: &[OsString],
    after_map: &[OsString],
    format: Fmt,
    timeout: Duration,
) -> Result<String, SubtitlesError> {
    let tools = Tools::from_env()?;
    let out = std::env::temp_dir().join(format!(
        "mydia-subextract-{}-{}.{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed),
        format.as_str()
    ));
    let args = ffmpeg_args(input, index, before_input, after_map, format, &out);
    // Removed however this ends, the future being dropped mid-extraction
    // included (ffmpeg is killed with it).
    let _remove = RemoveOnDrop(out.clone());
    tools
        .run(Tool::Ffmpeg, &args, timeout)
        .await
        .map_err(without_urls)?;
    let bytes = tokio::fs::read(&out).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// ffmpeg names its input when it fails. A URL there is presigned, and a
/// `data:` list holds one, so neither may reach a log or an error.
pub(crate) fn without_urls(error: MediaError) -> MediaError {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(clippy::expect_used, reason = "constant pattern")]
        Regex::new(r"(?:https?://|data:text/plain)\S*").expect("static regex")
    });
    match error {
        MediaError::Failed {
            exit_code,
            stderr_tail,
        } => MediaError::Failed {
            exit_code,
            stderr_tail: stderr_tail
                .iter()
                .map(|line| URL.replace_all(line, "<input>").into_owned())
                .collect(),
        },
        other => other,
    }
}

/// Deletes a temporary file when dropped.
struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes a temporary file and renames it, so no reader sees a partial body.
pub(crate) async fn write_cache(path: &Path, body: &str) {
    let Some(dir) = path.parent() else { return };
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}-{}",
        path.display(),
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _remove = RemoveOnDrop(tmp.clone());
    let written = async {
        tokio::fs::create_dir_all(dir).await?;
        tokio::fs::write(&tmp, body).await?;
        tokio::fs::rename(&tmp, path).await
    }
    .await;
    if let Err(error) = written {
        tracing::warn!(%error, "failed to cache extracted subtitle");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_names_no_url_and_no_list() {
        let failed = without_urls(MediaError::Failed {
            exit_code: 1,
            stderr_tail: vec![
                "[concat @ 0x1] Impossible to open 'https://store.invalid/a.mkv?sig=abc'".into(),
                "data:text/plain;base64,ZmZjb25jYXQ=: Invalid data found".into(),
            ],
        })
        .to_string();
        assert!(
            failed.ends_with(
                "[concat @ 0x1] Impossible to open '<input> | <input> Invalid data found"
            ),
            "{failed}"
        );
    }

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
