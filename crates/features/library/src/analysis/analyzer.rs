//! `Mydia.Library.FileAnalyzer`: ffprobe a local file and map its JSON into
//! a [`FileAnalysisResult`].

use mydia_media::{MediaError, Tool, Tools};
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use super::hdr::{Hdr, leading_int};
use super::stream_info;

/// Elixir's default `ffprobe_timeout_ms`.
pub const FFPROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// Why an analysis failed, with Elixir's reason atoms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnalysisError {
    FileNotFound,
    PathNotResolved,
    FfprobeNotFound,
    FfprobeFailed,
    FfprobeTimeout,
    InvalidJson,
    UnexpectedError,
}

impl AnalysisError {
    /// `inspect/1` of the Elixir reason, as `last_analysis_error` stores it.
    pub fn elixir_text(&self) -> &'static str {
        match self {
            Self::FileNotFound => ":file_not_found",
            Self::PathNotResolved => ":path_not_resolved",
            Self::FfprobeNotFound => ":ffprobe_not_found",
            Self::FfprobeFailed => ":ffprobe_failed",
            Self::FfprobeTimeout => ":ffprobe_timeout",
            Self::InvalidJson => ":invalid_json",
            Self::UnexpectedError => ":unexpected_error",
        }
    }
}

impl std::fmt::Display for AnalysisError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.elixir_text())
    }
}

/// `%FileAnalysisResult{}`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FileAnalysisResult {
    pub resolution: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    /// Display label, e.g. `H.264 (High)`.
    pub codec: Option<String>,
    /// Display label, e.g. `DD+ 5.1`.
    pub audio_codec: Option<String>,
    pub bitrate: Option<i64>,
    pub hdr: Hdr,
    pub size: Option<i64>,
    pub duration: Option<f64>,
    pub container: Option<String>,
    /// Every video, audio and subtitle stream as stored maps.
    pub streams: Vec<Map<String, Value>>,
}

/// `FileAnalyzer.analyze/1` on a local path: the stream probe, the HDR10+
/// frame probe for a plain HDR10 result, and the file size.
pub async fn analyze(
    tools: Option<&Tools>,
    path: &Path,
) -> Result<FileAnalysisResult, AnalysisError> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|_| AnalysisError::FileNotFound)?;
    let size = i64::try_from(meta.len()).ok();
    analyze_input(tools, &path.to_string_lossy(), size).await
}

/// `FileAnalyzer.analyze/1` on an ffprobe input: a local path or a presigned
/// `s3://` URL (`Storage.input/1`). `size` is the stat'd size when known.
pub async fn analyze_input(
    tools: Option<&Tools>,
    input: &str,
    size: Option<i64>,
) -> Result<FileAnalysisResult, AnalysisError> {
    let tools = tools.ok_or(AnalysisError::FfprobeNotFound)?;
    let data = run_ffprobe(
        tools,
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ],
        input,
    )
    .await?;
    let mut result = parse_probe(&data);
    if result.hdr.needs_frame_probe()
        && let Ok(side) = frame_side_data(tools, input).await
    {
        result.hdr = Hdr::from_ffprobe(&serde_json::json!({"color_transfer": "smpte2084"}), &side);
    }
    result.size = size;
    Ok(result)
}

async fn frame_side_data(tools: &Tools, input: &str) -> Result<Vec<Value>, AnalysisError> {
    let data = run_ffprobe(
        tools,
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-select_streams",
            "v:0",
            "-read_intervals",
            "%+#5",
            "-show_frames",
            "-show_entries",
            "frame=side_data_list",
        ],
        input,
    )
    .await?;
    Ok(match data.get("frames") {
        Some(Value::Array(frames)) => frames
            .iter()
            .flat_map(|f| match f.get("side_data_list") {
                Some(Value::Array(list)) => list.clone(),
                Some(Value::Null) | None => vec![],
                Some(other) => vec![other.clone()],
            })
            .collect(),
        _ => vec![],
    })
}

async fn run_ffprobe(tools: &Tools, args: &[&str], input: &str) -> Result<Value, AnalysisError> {
    let mut command: Vec<OsString> = args.iter().map(OsString::from).collect();
    command.push(OsString::from(input));
    let out = tools
        .run(Tool::Ffprobe, &command, FFPROBE_TIMEOUT)
        .await
        .map_err(|e| match e {
            MediaError::ToolMissing(_) => AnalysisError::FfprobeNotFound,
            MediaError::Timeout => AnalysisError::FfprobeTimeout,
            MediaError::Failed { .. } => AnalysisError::FfprobeFailed,
            MediaError::Probe(_) | MediaError::Io(_) => AnalysisError::UnexpectedError,
        })?;
    // SIMPLIFIED(job:Mydia.Jobs.FileAnalysis): non-UTF-8 ffprobe output is
    // decoded lossily (U+FFFD) where Elixir reinterprets each invalid tag value
    // as latin1 (`StreamInfo.scrub_utf8/1`); a full port decodes per value.
    // Container tags may carry bytes that are not UTF-8 (Elixir scrubs
    // them per value); a lossy decode keeps the rest of the answer.
    let text = String::from_utf8_lossy(&out);
    serde_json::from_str(&text).map_err(|_| AnalysisError::InvalidJson)
}

/// `FileAnalyzer.parse_probe/1`: ffprobe's JSON to a result (size unset).
pub fn parse_probe(data: &Value) -> FileAnalysisResult {
    let empty = Vec::new();
    let streams = data
        .get("streams")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let format = data
        .get("format")
        .cloned()
        .unwrap_or(Value::Object(Map::new()));
    let kind = |s: &&Value| {
        s.get("codec_type")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let video = streams.iter().find(|s| kind(s).as_deref() == Some("video"));
    let audio = streams.iter().find(|s| kind(s).as_deref() == Some("audio"));
    let width = video.and_then(|v| v.get("width")).and_then(Value::as_i64);
    let height = video.and_then(|v| v.get("height")).and_then(Value::as_i64);
    FileAnalysisResult {
        resolution: video.and_then(|_| mydia_media::resolution_label(width, height)),
        width,
        height,
        codec: video.and_then(video_codec),
        audio_codec: audio
            .and_then(stream_info::from_ffprobe_stream)
            .and_then(|m| stream_info::audio_label(&m)),
        bitrate: bitrate(video, &format),
        hdr: Hdr::from_ffprobe(video.unwrap_or(&Value::Object(Map::new())), &[]),
        size: None,
        duration: duration(&format),
        container: container(&format),
        streams: streams
            .iter()
            .filter_map(stream_info::from_ffprobe_stream)
            .collect(),
    }
}

fn video_codec(stream: &Value) -> Option<String> {
    let name = stream.get("codec_name").and_then(Value::as_str)?;
    let profile = stream.get("profile").and_then(Value::as_str);
    let long = stream.get("codec_long_name").and_then(Value::as_str);
    Some(match name {
        "h264" => profile.map_or_else(|| "H.264".to_owned(), |p| format!("H.264 ({p})")),
        "hevc" => profile.map_or_else(|| "HEVC".to_owned(), |p| format!("HEVC ({p})")),
        "av1" => "AV1".to_owned(),
        "vp9" => "VP9".to_owned(),
        "vp8" => "VP8".to_owned(),
        "mpeg2video" => "MPEG-2".to_owned(),
        "mpeg4" => "MPEG-4".to_owned(),
        "xvid" => "XviD".to_owned(),
        "divx" => "DivX".to_owned(),
        other => match long {
            Some(l) if !l.is_empty() => l.split('/').next().unwrap_or(l).trim().to_owned(),
            _ => other.to_uppercase(),
        },
    })
}

fn bitrate(video: Option<&Value>, format: &Value) -> Option<i64> {
    let parse = |v: &Value| match v {
        Value::String(s) => leading_int(s),
        Value::Number(n) => n.as_i64(),
        _ => None,
    };
    match video
        .and_then(|v| v.get("bit_rate"))
        .filter(|v| !v.is_null())
    {
        Some(b) => parse(b),
        None => format
            .get("bit_rate")
            .filter(|v| !v.is_null())
            .and_then(parse),
    }
}

fn duration(format: &Value) -> Option<f64> {
    match format.get("duration")? {
        Value::String(s) => float_prefix(s),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `Float.parse/1`: the longest leading float.
fn float_prefix(s: &str) -> Option<f64> {
    (1..=s.len())
        .rev()
        .filter(|&i| s.is_char_boundary(i))
        .find_map(|i| {
            let head = &s[..i];
            (head
                .bytes()
                .all(|b| b.is_ascii_digit() || b"+-.eE".contains(&b)))
            .then(|| head.parse::<f64>().ok())
            .flatten()
        })
}

fn container(format: &Value) -> Option<String> {
    let name = format.get("format_name")?.as_str()?;
    let first = name.split(',').next().unwrap_or(name).trim().to_lowercase();
    Some(
        match first.as_str() {
            "matroska" => "mkv",
            "mov" | "m4v" | "m4a" | "3gp" | "3g2" | "mj2" => "mp4",
            "mpegts" | "mpeg" => "ts",
            other => other,
        }
        .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::hdr::HdrBase;
    use serde_json::json;

    #[test]
    fn parse_probe_maps_a_hdr_movie() {
        let data = json!({
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "hevc", "profile": "Main 10",
                 "width": 1920, "height": 800, "color_transfer": "smpte2084"},
                {"index": 1, "codec_type": "audio", "codec_name": "eac3", "channels": 6},
                {"index": 2, "codec_type": "attachment", "codec_name": "ttf"}
            ],
            "format": {"format_name": "matroska,webm", "duration": "5400.250000",
                       "bit_rate": "12000000"}
        });
        let r = parse_probe(&data);
        assert_eq!(r.resolution.as_deref(), Some("1080p"));
        assert_eq!(r.codec.as_deref(), Some("HEVC (Main 10)"));
        assert_eq!(r.audio_codec.as_deref(), Some("DD+ 5.1"));
        assert_eq!(r.bitrate, Some(12_000_000));
        assert_eq!(r.hdr.base, Some(HdrBase::Hdr10));
        assert_eq!(r.duration, Some(5400.25));
        assert_eq!(r.container.as_deref(), Some("mkv"));
        assert_eq!(r.streams.len(), 2);
        assert_eq!((r.width, r.height), (Some(1920), Some(800)));
    }

    #[test]
    fn missing_sections_give_nothing() {
        let r = parse_probe(&json!({}));
        assert_eq!(r, FileAnalysisResult::default());
        let r = parse_probe(&json!({"format": {"format_name": "mov,mp4,m4a", "duration": "N/A"}}));
        assert_eq!(r.container.as_deref(), Some("mp4"));
        assert_eq!(r.duration, None);
    }

    #[test]
    fn other_codecs_use_the_long_name() {
        assert_eq!(
            video_codec(&json!({"codec_name": "prores", "codec_long_name": "Apple ProRes / x"}))
                .as_deref(),
            Some("Apple ProRes")
        );
        assert_eq!(
            video_codec(&json!({"codec_name": "foo"})).as_deref(),
            Some("FOO")
        );
        assert_eq!(float_prefix("12.5abc"), Some(12.5));
    }
}
