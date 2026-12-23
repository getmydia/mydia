//! The cues around a playback position, extracted without reading the whole
//! media file.

use std::ffi::OsString;
use std::time::{Duration, Instant};

use mydia_library::files::PlayableFile;

use crate::Subtitles;
use crate::cues::{self, Cue};
use crate::delivery::{cache_path, failure_reason, log_extraction, run_ffmpeg};
use crate::error::SubtitlesError;
use crate::format::Fmt;
use crate::offset;

/// How much of the track a window shows around the position.
const BEHIND_MS: i64 = 10_000;
const AHEAD_MS: i64 = 120_000;
/// How far before its range ffmpeg seeks, to find a cue already on screen.
const SEEK_LEAD_S: u64 = 10;
const RANGE_TIMEOUT: Duration = Duration::from_secs(20);

/// The cues of embedded track `index` from `from_s` to `to_s` (the end when
/// `None`), in the file's own time. ffmpeg also returns cues from before
/// `from_s`, so callers filter.
pub(crate) async fn extract_range(
    input: &str,
    index: u32,
    from_s: u64,
    to_s: Option<u64>,
) -> Result<Vec<Cue>, SubtitlesError> {
    let seek: [OsString; 4] = [
        "-ss".into(),
        from_s.saturating_sub(SEEK_LEAD_S).to_string().into(),
        "-copyts".into(),
        "-start_at_zero".into(),
    ];
    let until = to_s.map_or_else(Vec::new, |to| vec!["-to".into(), to.to_string().into()]);
    let body = run_ffmpeg(input, index, &seek, &until, Fmt::Vtt, RANGE_TIMEOUT).await?;
    Ok(cues::parse(&body))
}

/// A span of playback time.
#[derive(Debug, Clone, Copy)]
struct Span {
    start_ms: i64,
    end_ms: i64,
}

impl Span {
    fn around(at_s: u64) -> Self {
        // Far past any film, and still a time ffmpeg can seek to.
        let position = i64::from(u32::try_from(at_s).unwrap_or(u32::MAX)) * 1000;
        Self {
            start_ms: (position - BEHIND_MS).max(0),
            end_ms: position + AHEAD_MS,
        }
    }

    /// Keeps the cues on screen at some point of the span, `offset_ms` being
    /// what is still to be added to their times.
    fn retain(self, cues: &mut Vec<Cue>, offset_ms: i64) {
        cues.retain(|c| {
            c.end_ms + offset_ms > self.start_ms && c.start_ms + offset_ms < self.end_ms
        });
    }
}

impl Subtitles {
    /// The `WebVTT` cues of embedded track `index` from 10 s before playback
    /// position `at_s` to 120 s after it, shifted by the track's offset.
    pub async fn window_vtt(
        &self,
        file: &PlayableFile,
        index: u32,
        at_s: u64,
    ) -> Result<String, SubtitlesError> {
        let shown = Span::around(at_s);
        let offset = self.offset_ms(file.id, &index.to_string()).await?;
        let (input, mtime, size) = self.media_input(file).await?;
        let cached = cache_path(file.id, index, (mtime, size), Fmt::Vtt, offset);
        if let Ok(body) = tokio::fs::read_to_string(&cached).await {
            // The full track, offset already applied.
            let mut cues = cues::parse(&body);
            shown.retain(&mut cues, 0);
            return Ok(cues::render(&cues));
        }
        self.require_text_track(file, index).await?;

        // The same span in the file's own time, in whole seconds outwards.
        let offset = i64::from(offset);
        let to_ms = u64::try_from(shown.end_ms - offset).unwrap_or(0);
        if to_ms == 0 {
            return Ok(cues::render(&[]));
        }
        let from_ms = u64::try_from(shown.start_ms - offset).unwrap_or(0);
        let started = Instant::now();
        let extracted = extract_range(&input, index, from_ms / 1000, Some(to_ms.div_ceil(1000)))
            .await
            .map_err(failure_reason);
        log_extraction(
            file.id,
            index,
            "window",
            started.elapsed(),
            size,
            extracted.as_ref().err(),
        );
        let mut cues = extracted.map_err(SubtitlesError::Extraction)?;
        // Filtered first, so the shift never drops a cue and orphans the text
        // after a blank line in it.
        shown.retain(&mut cues, offset);
        Ok(offset::shift(&cues::render(&cues), "vtt", offset))
    }
}
