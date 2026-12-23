//! Subtitle text conversion (`Mydia.Subtitles.Format`). SRT and VTT convert
//! in-house, a pair of the same format is only normalised, every other pair
//! goes through ffmpeg temp files.

use std::ffi::OsString;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mydia_media::{Tool, Tools};
use regex::{Captures, Regex};

use crate::error::SubtitlesError;

/// Bitmap formats, which cannot become text.
pub const IMAGE_FORMATS: [&str; 6] = [
    "pgs",
    "vobsub",
    "dvd_subtitle",
    "hdmv_pgs_subtitle",
    "dvb_subtitle",
    "xsub",
];

/// A format the delivery routes can produce (`Subtitle.supported_formats/0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fmt {
    Srt,
    Ass,
    Vtt,
}

impl Fmt {
    /// The formats, in the order Elixir lists them.
    pub const SUPPORTED: [&'static str; 3] = ["srt", "ass", "vtt"];

    /// Parses a requested format; anything else is
    /// [`SubtitlesError::UnsupportedFormat`].
    pub fn parse(text: &str) -> Result<Fmt, SubtitlesError> {
        match text {
            "srt" => Ok(Fmt::Srt),
            "ass" => Ok(Fmt::Ass),
            "vtt" => Ok(Fmt::Vtt),
            other => Err(SubtitlesError::UnsupportedFormat(other.to_owned())),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Fmt::Srt => "srt",
            Fmt::Ass => "ass",
            Fmt::Vtt => "vtt",
        }
    }

    /// The ffmpeg muxer name (`webvtt`, where Elixir passes the invalid `vtt`).
    pub fn muxer(self) -> &'static str {
        match self {
            Fmt::Vtt => "webvtt",
            other => other.as_str(),
        }
    }
}

/// Whether `format` carries bitmaps rather than text.
pub fn is_image_format(format: &str) -> bool {
    IMAGE_FORMATS.contains(&format)
}

#[expect(
    clippy::expect_used,
    reason = "static patterns, exercised by the tests"
)]
fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex")
}

/// Converts `raw` from format `from` to `to`.
pub async fn convert(raw: &str, from: &str, to: &str) -> Result<String, SubtitlesError> {
    if is_image_format(from) || is_image_format(to) {
        return Err(SubtitlesError::ImageSubtitle);
    }
    if from == to {
        return Ok(normalize(raw));
    }
    match (from, to) {
        ("srt", "vtt") => Ok(srt_to_vtt(raw)),
        ("vtt", "srt") => Ok(vtt_to_srt(raw)),
        _ => ffmpeg_convert(raw, from, to).await,
    }
}

/// Strips a BOM and turns CRLF into LF.
pub fn normalize(content: &str) -> String {
    strip_bom(content).replace("\r\n", "\n")
}

fn strip_bom(content: &str) -> &str {
    content.strip_prefix('\u{feff}').unwrap_or(content)
}

fn srt_to_vtt(content: &str) -> String {
    let normalized = normalize(content);
    let dotted = re(r"(\d{2}:\d{2}:\d{2}),(\d{3})").replace_all(&normalized, "$1.$2");
    format!("WEBVTT\n\n{}", dotted.trim_start())
}

fn vtt_to_srt(content: &str) -> String {
    let normalized = normalize(content);
    let blocks = re(r"\n{2,}")
        .split(&normalized)
        .filter(|block| !block.is_empty())
        .filter(|block| !is_metadata_block(block))
        .map(strip_cue_identifier)
        .enumerate()
        .map(|(i, cue)| format!("{}\n{}", i + 1, rewrite_timing_line(&cue)))
        .collect::<Vec<_>>();
    format!("{}\n", blocks.join("\n\n"))
}

/// WEBVTT header, NOTE comments and STYLE/REGION blocks carry no cue.
fn is_metadata_block(block: &str) -> bool {
    let trimmed = block.trim_start();
    ["WEBVTT", "NOTE", "STYLE", "REGION"]
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
        || !block.contains("-->")
}

/// A VTT cue may carry an identifier line above its timing line.
fn strip_cue_identifier(cue: &str) -> String {
    let lines: Vec<&str> = cue.split('\n').collect();
    let at = lines.iter().position(|l| l.contains("-->")).unwrap_or(0);
    lines[at..].join("\n")
}

/// Rewrites VTT timestamps to SRT only on the timing line (hours default to
/// `00`, as VTT makes them optional).
fn rewrite_timing_line(cue: &str) -> String {
    let stamp = re(r"(?:(\d{2}):)?(\d{2}:\d{2})\.(\d{3})");
    cue.split('\n')
        .map(|line| {
            if line.contains("-->") {
                stamp
                    .replace_all(line, |c: &Captures<'_>| {
                        let hours = c.get(1).map_or("00", |m| m.as_str());
                        format!("{hours}:{},{}", &c[2], &c[3])
                    })
                    .into_owned()
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

async fn ffmpeg_convert(raw: &str, from: &str, to: &str) -> Result<String, SubtitlesError> {
    let tools = Tools::from_env()?;
    let id = format!(
        "{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir();
    let input = dir.join(format!("mydia-subconv-{id}.{from}"));
    let output = dir.join(format!("mydia-subconv-{id}.{to}"));
    let result = async {
        tokio::fs::write(&input, raw).await?;
        let args: Vec<OsString> = vec![
            "-v".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            input.clone().into(),
            output.clone().into(),
        ];
        tools
            .run(Tool::Ffmpeg, &args, Duration::from_mins(1))
            .await?;
        let bytes = tokio::fs::read(&output).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
    .await;
    let _ = tokio::fs::remove_file(&input).await;
    let _ = tokio::fs::remove_file(&output).await;
    result
}

/// Why [`detect`] refused content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetectError {
    /// A recognized format this server does not store (`{:unsupported_subtitle_format, "sub"}`).
    Unsupported(&'static str),
    /// Not subtitle content (`:unrecognized_subtitle_content`).
    Unrecognized,
}

/// `Format.detect/1`: the format read from the first 4096 bytes (after a
/// BOM), byte by byte: `ass` (also for SSA), `vtt` or `srt`.
pub fn detect(content: &[u8]) -> Result<&'static str, DetectError> {
    use std::sync::LazyLock;

    use regex::bytes::Regex as BytesRegex;

    #[expect(
        clippy::expect_used,
        reason = "static patterns, exercised by the tests"
    )]
    fn bre(pattern: &str) -> BytesRegex {
        BytesRegex::new(pattern).expect("static regex")
    }
    static ASS: LazyLock<BytesRegex> =
        LazyLock::new(|| bre(r"(?m-u)^\[(?:Script Info|V4\+ Styles|V4 Styles)\]"));
    static SRT: LazyLock<BytesRegex> =
        LazyLock::new(|| bre(r"(?m-u)^\d+\s*\n\d{2}:\d{2}:\d{2},\d{3}\s*-->"));
    static MICRODVD: LazyLock<BytesRegex> = LazyLock::new(|| bre(r"(?m-u)^\{\d+\}\{\d+\}"));

    let body = content.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(content);
    let head = &body[..body.len().min(4096)];
    if ASS.is_match(head) {
        Ok("ass")
    } else if head.starts_with(b"WEBVTT") {
        Ok("vtt")
    } else if SRT.is_match(head) {
        Ok("srt")
    } else if MICRODVD.is_match(head) {
        Err(DetectError::Unsupported("sub"))
    } else {
        Err(DetectError::Unrecognized)
    }
}
