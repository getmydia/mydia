//! ffmpeg and ffprobe calls shared by the generators (`Mydia.Library.Ffmpeg`
//! and the generators' private helpers). Every process goes through
//! `mydia_media::Tools`, so none outlives the job that started it.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use mydia_library::storage::redact_text;
use mydia_media::{MediaError, Tool, Tools};

/// Budget for one ffmpeg run (Elixir's `System.cmd/3` has none; a stuck
/// process must not hold the `media` queue forever).
pub(crate) const FFMPEG_TIMEOUT: Duration = Duration::from_mins(10);
/// Budget for one ffprobe run.
pub(crate) const FFPROBE_TIMEOUT: Duration = Duration::from_mins(1);

/// Why generating a file failed. The texts are Elixir's error atoms.
#[derive(Debug, thiserror::Error)]
pub enum GenError {
    /// The media file row is gone, or its file is not on disk.
    #[error("file_not_found")]
    FileNotFound,
    /// The media file has no resolvable location (no library or relative
    /// path).
    #[error("library_path_not_preloaded")]
    NoLocation,
    #[error("ffmpeg_not_found")]
    FfmpegNotFound,
    #[error("no_video_stream")]
    NoVideoStream,
    #[error("corrupted_video")]
    CorruptedVideo,
    #[error("invalid_duration")]
    InvalidDuration,
    #[error("video_too_short")]
    VideoTooShort,
    #[error("no_frames_to_extract")]
    NoFramesToExtract,
    #[error("no_segments_possible")]
    NoSegmentsPossible,
    #[error("output_not_created")]
    OutputNotCreated,
    /// ffmpeg or ffprobe exited unsuccessfully or ran out of time; carries
    /// the last stderr lines.
    #[error("ffmpeg_error: {0}")]
    Tool(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Library(String),
    /// A storage read or presign failed (Elixir's `%Storage.Error{}`).
    #[error("{0}")]
    Storage(String),
}

impl From<MediaError> for GenError {
    fn from(err: MediaError) -> Self {
        match err {
            MediaError::ToolMissing(_) => GenError::FfmpegNotFound,
            MediaError::Io(err) => GenError::Io(err),
            MediaError::Failed { stderr_tail, .. } => {
                GenError::Tool(redact_text(&stderr_tail.join("\n")))
            }
            other => GenError::Tool(redact_text(&other.to_string())),
        }
    }
}

/// Arguments as `OsString`s; paths keep their bytes.
pub(crate) struct Args(Vec<OsString>);

impl Args {
    pub(crate) fn new() -> Self {
        Args(Vec::new())
    }

    pub(crate) fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.0.push(arg.into());
        self
    }

    pub(crate) fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.0.extend(args.into_iter().map(Into::into));
        self
    }

    pub(crate) fn path(self, path: &Path) -> Self {
        self.arg(path.as_os_str())
    }
}

/// Runs ffmpeg to completion (`Ffmpeg.run/1`).
pub(crate) async fn ffmpeg(tools: &Tools, args: Args) -> Result<(), GenError> {
    tools.run(Tool::Ffmpeg, &args.0, FFMPEG_TIMEOUT).await?;
    Ok(())
}

/// Runs ffmpeg and checks that it wrote `output` (`run_and_verify/2`).
pub(crate) async fn ffmpeg_to(tools: &Tools, args: Args, output: &Path) -> Result<(), GenError> {
    ffmpeg(tools, args).await?;
    if output.exists() {
        Ok(())
    } else {
        Err(GenError::OutputNotCreated)
    }
}

/// Runs ffprobe and returns its standard output.
pub(crate) async fn ffprobe(tools: &Tools, args: Args) -> Result<String, GenError> {
    let out = tools.run(Tool::Ffprobe, &args.0, FFPROBE_TIMEOUT).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The container duration in seconds (`ThumbnailGenerator.get_duration/1`).
/// stderr joins stdout at the pipe level (`run_ffprobe/1`'s
/// `stderr_to_stdout: true`), so a warning before the number fails the parse
/// as it does in Elixir.
pub(crate) async fn duration(tools: &Tools, input: &str) -> Result<f64, GenError> {
    let args = Args::new()
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(input);
    let out = tools
        .run_merged(Tool::Ffprobe, &args.0, FFPROBE_TIMEOUT)
        .await?;
    parse_float_prefix(String::from_utf8_lossy(&out).trim()).ok_or(GenError::InvalidDuration)
}

/// Elixir's `Float.parse/1`: the longest leading float, if any.
pub(crate) fn parse_float_prefix(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut end = 0;
    if matches!(bytes.first(), Some(b'+' | b'-')) {
        end = 1;
    }
    let digits = |from: usize| {
        bytes[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let int = digits(end);
    if int == 0 {
        return None;
    }
    end += int;
    if bytes.get(end) == Some(&b'.') {
        let frac = digits(end + 1);
        if frac > 0 {
            end += 1 + frac;
        }
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(bytes.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let n = digits(exp);
        if n > 0 {
            end = exp + n;
        }
    }
    text[..end].parse().ok()
}

/// `HH:MM:SS.ss` as the generators pass to `-ss` (`format_time/1`: the
/// seconds part is not zero-padded, as in Elixir).
pub(crate) fn format_time(seconds: f64) -> String {
    let (hours, minutes) = hours_minutes(seconds);
    #[allow(clippy::cast_precision_loss, reason = "hours and minutes are small")]
    let secs = seconds - (hours * 3600 + minutes * 60) as f64;
    format!("{hours:02}:{minutes:02}:{secs:.2}")
}

/// `HH:MM:SS.mmm` for `WebVTT` cues (`SpriteGenerator.format_vtt_time/1`).
pub(crate) fn format_vtt_time(seconds: f64) -> String {
    let (hours, minutes) = hours_minutes(seconds);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Elixir's trunc/1 of a media timestamp"
    )]
    let whole = seconds.trunc() as i64;
    let secs = whole - hours * 3600 - minutes * 60;
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Elixir's trunc/1 of a fraction times 1000"
    )]
    let millis = ((seconds - seconds.trunc()) * 1000.0).trunc() as i64;
    format!("{hours:02}:{minutes:02}:{secs:02}.{millis:03}")
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "Elixir's trunc/1 of a media timestamp"
)]
fn hours_minutes(seconds: f64) -> (i64, i64) {
    let hours = (seconds / 3600.0).trunc() as i64;
    let minutes = ((seconds.trunc() as i64) % 3600) / 60;
    (hours, minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_format_as_elixir() {
        assert_eq!(format_time(0.0), "00:00:0.00");
        assert_eq!(format_time(2.4), "00:00:2.40");
        assert_eq!(format_time(3725.5), "01:02:5.50");
        assert_eq!(format_vtt_time(0.0), "00:00:00.000");
        assert_eq!(format_vtt_time(65.25), "00:01:05.250");
        assert_eq!(format_vtt_time(3725.5), "01:02:05.500");
    }

    #[test]
    fn tool_errors_redact_presigned_urls() {
        let error = GenError::from(MediaError::Failed {
            exit_code: 1,
            stderr_tail: vec![
                "Error opening input file http://s3.local/media/film.mkv?X-Amz-Signature=SECRET."
                    .to_owned(),
            ],
        });
        let text = error.to_string();
        assert!(text.contains("http://s3.local/media/film.mkv"), "{text}");
        assert!(!text.contains("X-Amz-Signature"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
    }

    #[test]
    fn float_prefix_as_float_parse() {
        assert_eq!(parse_float_prefix("12.000000"), Some(12.0));
        assert_eq!(parse_float_prefix("7"), Some(7.0));
        assert_eq!(parse_float_prefix("1.5e2x"), Some(150.0));
        assert_eq!(parse_float_prefix("3.x"), Some(3.0));
        assert_eq!(parse_float_prefix("N/A"), None);
        assert_eq!(parse_float_prefix(""), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn duration_reads_stderr_merged_into_stdout_like_elixir() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("ffprobe");
        let write = |body: &str| {
            std::fs::write(&script, body).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        let tools = Tools::new(script.clone(), script.clone());

        write("#!/bin/sh\nprintf 'warning: corrupt index\\n' >&2\nprintf '12.0\\n'\n");
        assert!(matches!(
            duration(&tools, "film.mkv").await,
            Err(GenError::InvalidDuration)
        ));

        write("#!/bin/sh\nprintf '12.0\\n'\n");
        assert_eq!(duration(&tools, "film.mkv").await.ok(), Some(12.0));
    }
}
