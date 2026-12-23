//! The cues around a playback position, extracted without reading the whole
//! media file.

use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mydia_library::files::PlayableFile;
use mydia_media::{Tool, Tools};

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
/// How far past its range the list reads, for packets slightly out of order.
const OUTPOINT_MARGIN_S: u64 = 5;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const WINDOW_TIMEOUT: Duration = Duration::from_secs(20);

/// The cues of embedded track `index` from `from_s` to `to_s` (the end when
/// `None`), in the file's own time. ffmpeg also returns cues from before
/// `from_s`, so callers filter.
pub(crate) async fn extract_range(
    input: &str,
    index: u32,
    from_s: u64,
    to_s: Option<u64>,
    timeout: Duration,
) -> Result<Vec<Cue>, SubtitlesError> {
    let range = range_input(input, from_s, to_s).await;
    let body = run_ffmpeg(
        &range.input,
        index,
        &range.before,
        &range.after,
        Fmt::Vtt,
        timeout,
    )
    .await?;
    Ok(cues::parse(&body))
}

/// The input of one ranged ffmpeg run and the options around it.
struct RangeInput {
    input: String,
    before: Vec<OsString>,
    after: Vec<OsString>,
}

/// The plain command reads the file until a cue past `to_s` turns up, which on
/// a sparse track is its end. ffmpeg's concat demuxer ends the input at
/// `outpoint` on any stream's packet, so most files are read through a
/// one-entry list. MP4 is read directly: its sample table already bounds the
/// read, to less than the list does.
async fn range_input(input: &str, from_s: u64, to_s: Option<u64>) -> RangeInput {
    let mut before: Vec<OsString> = vec![
        "-ss".into(),
        from_s.saturating_sub(SEEK_LEAD_S).to_string().into(),
        "-copyts".into(),
        "-start_at_zero".into(),
    ];
    let after = to_s.map_or_else(Vec::new, |to| vec!["-to".into(), to.to_string().into()]);
    let list = match to_s {
        Some(to) => concat_list(input, to).await,
        None => None,
    };
    let input = match list {
        Some(list) => {
            let options = [
                "-f",
                "concat",
                "-safe",
                "0",
                "-protocol_whitelist",
                "file,data",
            ];
            before.extend(options.map(OsString::from));
            format!("data:text/plain;base64,{}", STANDARD.encode(list))
        }
        None => input.to_owned(),
    };
    RangeInput {
        input,
        before,
        after,
    }
}

/// The list that stops reading `input` just past `to_s`, or `None` when the
/// plain command must read it.
async fn concat_list(input: &str, to_s: u64) -> Option<String> {
    // The list names local files, one to a line.
    if !Path::new(input).is_absolute() || input.contains(['\n', '\r']) {
        return None;
    }
    // `outpoint` is in the file's own timestamps.
    let outpoint =
        container_start(input).await? + Duration::from_secs(to_s + OUTPOINT_MARGIN_S).as_secs_f64();
    let quoted = input.replace('\'', "'\\''");
    // Without a `duration` the list cannot be seeked.
    Some(format!(
        "ffconcat version 1.0\nfile 'file:{quoted}'\noutpoint {outpoint:.6}\nduration 1000000\n"
    ))
}

/// The start time of a container worth listing: `None` for MP4, and when
/// ffprobe cannot tell.
async fn container_start(input: &str) -> Option<f64> {
    let args: Vec<OsString> = [
        "-v",
        "error",
        "-show_entries",
        "format=start_time,format_name",
        "-of",
        "json",
        input,
    ]
    .map(OsString::from)
    .into();
    let tools = Tools::from_env().ok()?;
    let out = tools.run(Tool::Ffprobe, &args, PROBE_TIMEOUT).await.ok()?;
    let probed: serde_json::Value = serde_json::from_slice(&out).ok()?;
    let format = probed.get("format")?;
    if format.get("format_name")?.as_str()?.contains("mp4") {
        return None;
    }
    format.get("start_time")?.as_str()?.parse().ok()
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
        let extracted = extract_range(
            &input,
            index,
            from_ms / 1000,
            Some(to_ms.div_ceil(1000)),
            WINDOW_TIMEOUT,
        )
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

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::path::PathBuf;

    use mydia_media::synth::{Synth, require_ffmpeg, video};

    use super::*;
    use crate::delivery::ffmpeg_args;

    const LIMIT: Duration = Duration::from_mins(1);

    /// A 300 s video with a cue at each of `starts`, and its subtitle stream.
    fn fixture(dir: &Path, container: &str, starts: &[u32]) -> (PathBuf, u32) {
        let mut srt = String::new();
        for (n, t) in starts.iter().enumerate() {
            let (m, s) = (t / 60, t % 60);
            write!(
                srt,
                "{}\n00:{m:02}:{s:02},000 --> 00:{m:02}:{s:02},900\ncue {t}\n\n",
                n + 1
            )
            .expect("write to a string");
        }
        let synth = Synth {
            seconds: 300,
            width: 160,
            height: 90,
            container,
            audio: None,
            subtitle_srt: Some(&srt),
            ..Synth::default()
        };
        (video(dir, "film", &synth), 1)
    }

    fn starts(cues: &[Cue]) -> Vec<i64> {
        cues.iter().map(|c| c.start_ms / 1000).collect()
    }

    /// Whether ffmpeg is given a list to read rather than the file itself.
    fn is_list(range: &RangeInput) -> bool {
        range.before.iter().any(|a| a == "concat")
    }

    #[tokio::test]
    async fn a_file_name_needing_quotes_is_still_read_through_the_list() {
        if require_ffmpeg().is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (path, index) = fixture(dir.path(), "mkv", &[1, 100, 290]);
        let named = dir.path().join("it's a \"film\" #1 100%.mkv");
        std::fs::rename(path, &named).expect("rename");
        let input = named.to_str().expect("utf-8 path");

        assert!(is_list(&range_input(input, 90, Some(120)).await));
        let cues = extract_range(input, index, 90, Some(120), LIMIT)
            .await
            .expect("extract");
        assert!(starts(&cues).contains(&100), "{cues:?}");
    }

    #[tokio::test]
    async fn an_mp4_is_read_directly() {
        if require_ffmpeg().is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (path, index) = fixture(dir.path(), "mp4", &[1, 100, 290]);
        let input = path.to_str().expect("utf-8 path");

        assert!(!is_list(&range_input(input, 90, Some(120)).await));
        let cues = extract_range(input, index, 90, Some(120), LIMIT)
            .await
            .expect("extract");
        assert!(starts(&cues).contains(&100), "{cues:?}");
    }

    #[tokio::test]
    async fn an_input_that_cannot_be_listed_is_read_directly() {
        for input in ["https://example.invalid/film.mkv", "/films/two\nlines.mkv"] {
            assert!(
                !is_list(&range_input(input, 90, Some(120)).await),
                "{input}"
            );
        }
    }

    /// The bytes ffmpeg reports having read, over every file it opened.
    async fn bytes_read(input: &str, index: u32, from_s: u64, to_s: u64) -> u64 {
        let tools = require_ffmpeg().expect("checked by the caller");
        let range = range_input(input, from_s, Some(to_s)).await;
        let out = Path::new(input).with_extension("out.vtt");
        let mut args = ffmpeg_args(
            &range.input,
            index,
            &range.before,
            &range.after,
            Fmt::Vtt,
            &out,
        );
        args[1] = "debug".into();
        let log = tools
            .run_merged(Tool::Ffmpeg, &args, LIMIT)
            .await
            .expect("ffmpeg");
        String::from_utf8_lossy(&log)
            .lines()
            .filter_map(|line| line.split_once("Statistics: ")?.1.split_once(" bytes read"))
            .filter_map(|(bytes, _)| bytes.parse::<u64>().ok())
            .sum()
    }

    #[tokio::test]
    async fn a_sparse_track_is_not_read_to_the_end() {
        if require_ffmpeg().is_none() {
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let (path, index) = fixture(dir.path(), "mkv", &[1, 290]);
        let size = std::fs::metadata(&path).expect("metadata").len();
        let input = path.to_str().expect("utf-8 path");

        // The first 135 s of 300, with no cue after them until 290 s.
        let read = bytes_read(input, index, 10, 130).await;
        assert!(read > 0, "ffmpeg reported nothing read");
        assert!(read < size * 7 / 10, "read {read} of {size} bytes");
    }
}
