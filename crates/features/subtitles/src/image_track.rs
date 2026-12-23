//! Embedded bitmap tracks (PGS, `VobSub`, ...) copied out of their container
//! into a subtitle-only Matroska file the native player loads beside an HLS
//! stream (`Mydia.Subtitles.ImageTrack`).
//!
//! The first request starts the copy in the background and answers
//! [`ImageTrackState::Pending`]; the player polls. A failed copy leaves a
//! `.failed` marker so polls do not re-read a source that already failed. The
//! copy lives in a directory the caller picks (see [`image_dir`]), is renamed
//! into place when complete, and is evicted after seven days untouched.

use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use mydia_library::files::PlayableFile;
use mydia_media::{Tool, Tools};

use crate::Subtitles;
use crate::delivery::{cache_dir, without_urls};
use crate::format::is_image_format;
use crate::tracks::TrackId;

const STALE_AFTER: Duration = Duration::from_hours(7 * 24);
const SWEEP_EVERY: Duration = Duration::from_hours(6);
const COPY_TIMEOUT: Duration = Duration::from_hours(6);

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static IN_FLIGHT: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);
/// ffmpeg copies started in this process (tests count them to check the
/// single flight).
static COPIES_STARTED: AtomicUsize = AtomicUsize::new(0);

/// Where one bitmap track stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageTrackState {
    /// The copy, ready to serve.
    Ready(PathBuf),
    /// Being copied; ask again later.
    Pending,
    /// Not a bitmap track of a local file, or the copy failed.
    Failed,
}

/// The number of ffmpeg copies started by this process so far.
#[doc(hidden)]
pub fn copies_started() -> usize {
    COPIES_STARTED.load(Ordering::Relaxed)
}

/// The directory that holds `file`'s bitmap-track copies:
/// `<cache>/<file id>/<hash of mtime and size>`, so every session shares one
/// copy and a replaced source gets a fresh one.
pub fn image_dir(file: &PlayableFile) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    (file.mtime, file.size).hash(&mut hasher);
    cache_dir()
        .join(file.id.to_string())
        .join(format!("img-{:x}", hasher.finish()))
}

fn copy_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("subs_{index}.mks"))
}

fn failed_marker(copy: &Path) -> PathBuf {
    let mut name: OsString = copy.as_os_str().to_owned();
    name.push(".failed");
    PathBuf::from(name)
}

impl Subtitles {
    /// The copy of embedded bitmap stream `index` of `file` in `dir`
    /// (normally [`image_dir`]). Starts the copy when there is none.
    pub async fn image_track(
        &self,
        file: &PlayableFile,
        index: u32,
        dir: &Path,
    ) -> ImageTrackState {
        let copy = copy_path(dir, index);
        if tokio::fs::try_exists(&copy).await.unwrap_or(false) {
            touch(&copy);
            return ImageTrackState::Ready(copy);
        }
        if tokio::fs::try_exists(failed_marker(&copy))
            .await
            .unwrap_or(false)
        {
            return ImageTrackState::Failed;
        }
        let Ok((source, _, _)) = self.media_input(file).await else {
            return ImageTrackState::Failed;
        };
        let tracks = self.embedded_tracks(file).await;
        let is_image = tracks
            .iter()
            .any(|t| t.track_id == TrackId::Embedded(index) && is_image_format(&t.format));
        if !is_image {
            return ImageTrackState::Failed;
        }
        tokio::spawn(copy_once(source, index, copy));
        ImageTrackState::Pending
    }
}

fn touch(path: &Path) {
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// Releases the in-flight slot when the copy ends, however it ends.
struct Slot(PathBuf);

impl Drop for Slot {
    fn drop(&mut self) {
        IN_FLIGHT
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// Runs the copy unless one is running for `copy` (the single flight), or it
/// has just finished or failed.
async fn copy_once(source: String, index: u32, copy: PathBuf) {
    let fresh = IN_FLIGHT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(copy.clone());
    if !fresh {
        return;
    }
    let _slot = Slot(copy.clone());
    // Re-checked under the slot: the copy that held it may just have ended.
    if copy.exists() || failed_marker(&copy).exists() {
        return;
    }
    COPIES_STARTED.fetch_add(1, Ordering::Relaxed);
    if let Err(reason) = run_copy(&source, index, &copy).await {
        tracing::warn!(path = %copy.display(), %reason, "image subtitle copy failed");
        let reason: String = reason.chars().take(500).collect();
        let _ = tokio::fs::write(failed_marker(&copy), reason).await;
    }
}

/// `ffmpeg -v error -y -i SRC -map 0:IDX -c copy -f matroska TMP`, then a
/// rename, so a half-written file is never served.
async fn run_copy(source: &str, index: u32, copy: &Path) -> Result<(), String> {
    let dir = copy.parent().ok_or("no parent directory")?;
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| e.to_string())?;
    let tmp = PathBuf::from(format!(
        "{}.tmp-{}",
        copy.display(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        OsString::from(source),
        "-map".into(),
        format!("0:{index}").into(),
        "-c".into(),
        "copy".into(),
        "-f".into(),
        "matroska".into(),
        tmp.clone().into(),
    ];
    let result = async {
        let tools = Tools::from_env().map_err(|e| e.to_string())?;
        tools
            .run(Tool::Ffmpeg, &args, COPY_TIMEOUT)
            .await
            .map_err(|e| without_urls(e).to_string())?;
        tokio::fs::rename(&tmp, copy)
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
    result
}

#[expect(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "names are the ones this module writes"
)]
fn is_copy_file(name: &str) -> bool {
    name.ends_with(".mks") || name.ends_with(".mks.failed") || name.contains(".mks.tmp-")
}

/// Removes copies, failure markers and abandoned temp files not modified for
/// seven days before `now`, under `root` (`<root>/<file>/<stamp>/`), and the
/// stamp directories this empties.
pub async fn evict_stale_in(root: &Path, now: SystemTime) {
    let Some(cutoff) = now.checked_sub(STALE_AFTER) else {
        return;
    };
    let Ok(mut files) = tokio::fs::read_dir(root).await else {
        return;
    };
    while let Ok(Some(file_dir)) = files.next_entry().await {
        let Ok(mut stamps) = tokio::fs::read_dir(file_dir.path()).await else {
            continue;
        };
        while let Ok(Some(stamp)) = stamps.next_entry().await {
            let Ok(kind) = stamp.file_type().await else {
                continue;
            };
            if kind.is_dir() {
                evict_dir(&stamp.path(), cutoff).await;
                let _ = tokio::fs::remove_dir(stamp.path()).await;
            } else {
                evict_entry(&stamp.path(), cutoff).await;
            }
        }
    }
}

/// [`evict_stale_in`] over the subtitle cache.
pub async fn evict_stale(now: SystemTime) {
    evict_stale_in(&cache_dir(), now).await;
}

async fn evict_dir(dir: &Path, cutoff: SystemTime) {
    let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        evict_entry(&entry.path(), cutoff).await;
    }
}

async fn evict_entry(path: &Path, cutoff: SystemTime) {
    let named = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_copy_file);
    if !named {
        return;
    }
    let old = tokio::fs::metadata(path)
        .await
        .ok()
        .and_then(|m| m.modified().ok())
        .is_some_and(|m| m < cutoff);
    if old {
        let _ = tokio::fs::remove_file(path).await;
    }
}

/// The sweep `SubtitlesFeature::start` spawns: now, then every few hours.
pub(crate) fn spawn_sweep() {
    tokio::spawn(async {
        loop {
            evict_stale(SystemTime::now()).await;
            tokio::time::sleep(SWEEP_EVERY).await;
        }
    });
}
