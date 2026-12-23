//! Subtitle files inside an HLS session directory
//! (`Mydia.Streaming.SessionSubtitles`): `subs_<track>.vtt`, written lazily.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use mydia_library::files::PlayableFile;

use crate::Subtitles;
use crate::error::SubtitlesError;
use crate::format::Fmt;
use crate::tracks::TrackId;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
type Gate = tokio::sync::Mutex<()>;
static GATES: LazyLock<Mutex<HashMap<PathBuf, Weak<Gate>>>> = LazyLock::new(Mutex::default);

/// One gate per target path: concurrent callers wait and then find the file
/// (`SingleFlight.run(.., :wait, ..)`).
fn gate(path: &Path) -> Arc<Gate> {
    let mut gates = GATES.lock().unwrap_or_else(PoisonError::into_inner);
    gates.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = gates.get(path).and_then(Weak::upgrade) {
        return existing;
    }
    let fresh = Arc::new(Gate::new(()));
    gates.insert(path.to_owned(), Arc::downgrade(&fresh));
    fresh
}

impl Subtitles {
    /// Makes sure `dir/subs_<track>.vtt` exists and returns its path. A text
    /// track is delivered as `WebVTT` (with its stored offset) and written
    /// atomically; a bitmap track is [`SubtitlesError::ImageSubtitle`]. Two
    /// callers asking for the same file at once share one extraction.
    pub async fn session_vtt(
        &self,
        file: &PlayableFile,
        track: &str,
        dir: &Path,
    ) -> Result<PathBuf, SubtitlesError> {
        let id = TrackId::parse(track).ok_or(SubtitlesError::SubtitleNotFound)?;
        let path = dir.join(format!("subs_{id}.vtt"));
        if path.is_file() {
            return Ok(path);
        }
        let gate = gate(&path);
        let _held = gate.lock().await;
        if path.is_file() {
            return Ok(path);
        }
        let tracks = self.try_tracks(file).await?;
        let found = tracks
            .iter()
            .find(|t| t.track_id == id)
            .ok_or(SubtitlesError::SubtitleNotFound)?;
        if !found.deliverable {
            return Err(SubtitlesError::ImageSubtitle);
        }
        let body = self.deliver(file, &id.to_string(), Fmt::Vtt).await?;
        tokio::fs::create_dir_all(dir).await?;
        let tmp = dir.join(format!(
            "subs_{id}.vtt.tmp-{}",
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let written = async {
            tokio::fs::write(&tmp, body).await?;
            tokio::fs::rename(&tmp, &path).await
        }
        .await;
        if let Err(e) = written {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e.into());
        }
        Ok(path)
    }
}
