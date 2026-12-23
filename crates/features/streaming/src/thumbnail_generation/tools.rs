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

/// Why generating a file failed. [`GenError::elixir`] is Elixir's `inspect/1`
/// of the reason the generators return (`{:error, reason}`), which the job
/// records in `oban_jobs.errors` and logs (`Storage.redact_text/1` inspects a
/// non-binary term).
#[derive(Debug)]
pub enum GenError {
    /// The media file row is gone, or its file is not on disk.
    FileNotFound,
    /// The media file has no resolvable location (no library or relative
    /// path).
    NoLocation,
    FfmpegNotFound,
    FfprobeNotFound,
    NoVideoStream,
    CorruptedVideo,
    InvalidDuration,
    VideoTooShort,
    NoFramesToExtract,
    NoSegmentsPossible,
    OutputNotCreated,
    /// A tool exceeded its budget (Elixir has none).
    Timeout,
    /// ffmpeg or ffprobe exited unsuccessfully; carries the exit code and
    /// the last stderr lines (`{:ffmpeg_error, code, output}` or
    /// `{:ffprobe_error, code, output}`).
    Tool {
        tag: &'static str,
        code: i32,
        output: String,
    },
    /// A storage failure (`%Mydia.Storage.Error{kind, message}`).
    Storage {
        kind: &'static str,
        message: String,
    },
    Io(std::io::Error),
    Library(String),
}

impl GenError {
    /// Elixir's `inspect/1` of the reason (`{:error, reason}`).
    #[must_use]
    pub fn elixir(&self) -> String {
        match self {
            Self::FileNotFound => ":file_not_found".to_owned(),
            Self::NoLocation => ":library_path_not_preloaded".to_owned(),
            Self::FfmpegNotFound => ":ffmpeg_not_found".to_owned(),
            Self::FfprobeNotFound => ":ffprobe_not_found".to_owned(),
            Self::NoVideoStream => ":no_video_stream".to_owned(),
            Self::CorruptedVideo => ":corrupted_video".to_owned(),
            Self::InvalidDuration => ":invalid_duration".to_owned(),
            Self::VideoTooShort => ":video_too_short".to_owned(),
            Self::NoFramesToExtract => ":no_frames_to_extract".to_owned(),
            Self::NoSegmentsPossible => ":no_segments_possible".to_owned(),
            Self::OutputNotCreated => ":output_not_created".to_owned(),
            Self::Timeout => ":timeout".to_owned(),
            Self::Tool { tag, code, output } => {
                format!("{{:{tag}, {code}, {}}}", inspect_string(output))
            }
            Self::Storage { kind, message } => {
                format!(
                    "%Mydia.Storage.Error{{kind: :{kind}, message: {}}}",
                    inspect_string(message)
                )
            }
            Self::Io(err) => inspect_string(&err.to_string()),
            Self::Library(message) => inspect_string(message),
        }
    }

    fn from_media(tool: Tool, err: MediaError) -> Self {
        match err {
            MediaError::ToolMissing(_) => match tool {
                Tool::Ffmpeg => GenError::FfmpegNotFound,
                Tool::Ffprobe => GenError::FfprobeNotFound,
            },
            MediaError::Io(err) => GenError::Io(err),
            MediaError::Timeout => GenError::Timeout,
            MediaError::Failed {
                exit_code,
                stderr_tail,
            } => GenError::Tool {
                tag: match tool {
                    Tool::Ffmpeg => "ffmpeg_error",
                    Tool::Ffprobe => "ffprobe_error",
                },
                code: exit_code,
                output: redact_text(&stderr_tail.join("\n")),
            },
            MediaError::Probe(message) => GenError::Library(redact_text(&message)),
        }
    }
}

impl From<std::io::Error> for GenError {
    fn from(err: std::io::Error) -> Self {
        GenError::Io(err)
    }
}

impl std::fmt::Display for GenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.elixir())
    }
}

impl std::error::Error for GenError {}

/// Elixir's `inspect/1` of a binary.
fn inspect_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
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
    tools
        .run(Tool::Ffmpeg, &args.0, FFMPEG_TIMEOUT)
        .await
        .map_err(|err| GenError::from_media(Tool::Ffmpeg, err))?;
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
    let out = tools
        .run(Tool::Ffprobe, &args.0, FFPROBE_TIMEOUT)
        .await
        .map_err(|err| GenError::from_media(Tool::Ffprobe, err))?;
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
        .await
        .map_err(|err| GenError::from_media(Tool::Ffprobe, err))?;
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
    #[expect(clippy::cast_precision_loss, reason = "hours and minutes are small")]
    let secs = seconds - (hours * 3600 + minutes * 60) as f64;
    format!("{hours:02}:{minutes:02}:{secs:.2}")
}

/// `HH:MM:SS.mmm` for `WebVTT` cues (`SpriteGenerator.format_vtt_time/1`).
pub(crate) fn format_vtt_time(seconds: f64) -> String {
    let (hours, minutes) = hours_minutes(seconds);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Elixir's trunc/1 of a media timestamp"
    )]
    let whole = seconds.trunc() as i64;
    let secs = whole - hours * 3600 - minutes * 60;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Elixir's trunc/1 of a fraction times 1000"
    )]
    let millis = ((seconds - seconds.trunc()) * 1000.0).trunc() as i64;
    format!("{hours:02}:{minutes:02}:{secs:02}.{millis:03}")
}

#[expect(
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
    fn errors_render_as_elixir_terms() {
        assert_eq!(GenError::FileNotFound.elixir(), ":file_not_found");
        assert_eq!(GenError::NoLocation.elixir(), ":library_path_not_preloaded");
        assert_eq!(GenError::FfmpegNotFound.elixir(), ":ffmpeg_not_found");
        assert_eq!(GenError::FfprobeNotFound.elixir(), ":ffprobe_not_found");
        assert_eq!(GenError::NoVideoStream.elixir(), ":no_video_stream");
        assert_eq!(GenError::CorruptedVideo.elixir(), ":corrupted_video");
        assert_eq!(GenError::InvalidDuration.elixir(), ":invalid_duration");
        assert_eq!(GenError::VideoTooShort.elixir(), ":video_too_short");
        assert_eq!(
            GenError::NoFramesToExtract.elixir(),
            ":no_frames_to_extract"
        );
        assert_eq!(
            GenError::NoSegmentsPossible.elixir(),
            ":no_segments_possible"
        );
        assert_eq!(GenError::OutputNotCreated.elixir(), ":output_not_created");
        assert_eq!(GenError::Timeout.elixir(), ":timeout");
        let tool = GenError::Tool {
            tag: "fpcalc_error",
            code: 2,
            output: "bad \"file\"\n".into(),
        };
        assert_eq!(tool.elixir(), r#"{:fpcalc_error, 2, "bad \"file\"\n"}"#);
        let storage = GenError::Storage {
            kind: "provider",
            message: "boom".into(),
        };
        assert_eq!(
            storage.elixir(),
            r#"%Mydia.Storage.Error{kind: :provider, message: "boom"}"#
        );
    }

    #[test]
    fn tool_errors_redact_presigned_urls() {
        let error = GenError::from_media(
            Tool::Ffmpeg,
            MediaError::Failed {
                exit_code: 7,
                stderr_tail: vec![
                    "Error opening input file http://s3.local/media/film.mkv?X-Amz-Signature=SECRET."
                        .to_owned(),
                ],
            },
        );
        assert_eq!(
            error.elixir(),
            r#"{:ffmpeg_error, 7, "Error opening input file http://s3.local/media/film.mkv"}"#
        );
        let text = error.to_string();
        assert!(text.contains("http://s3.local/media/film.mkv"), "{text}");
        assert!(!text.contains("X-Amz-Signature"), "{text}");
        assert!(!text.contains("SECRET"), "{text}");
        let probe = GenError::from_media(
            Tool::Ffprobe,
            MediaError::Failed {
                exit_code: 1,
                stderr_tail: vec!["probe failed".to_owned()],
            },
        );
        assert_eq!(probe.elixir(), r#"{:ffprobe_error, 1, "probe failed"}"#);
        assert_eq!(
            GenError::from_media(Tool::Ffprobe, MediaError::ToolMissing("ffprobe")).elixir(),
            ":ffprobe_not_found"
        );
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
