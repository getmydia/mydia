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
    parse_probe_output(&out)
}

fn parse_probe_output(out: &[u8]) -> Result<Value, AnalysisError> {
    let scrubbed = scrub_json_strings(out);
    serde_json::from_slice(&scrubbed).map_err(|_| AnalysisError::InvalidJson)
}

/// `StreamInfo.scrub_utf8/1` over a whole ffprobe answer: each JSON string
/// whose bytes are not valid UTF-8 is reinterpreted as latin1 (every byte
/// becomes its own code point), while valid UTF-8 strings stay as they are.
fn scrub_json_strings(out: &[u8]) -> Vec<u8> {
    let mut scrubbed = Vec::with_capacity(out.len());
    let mut i = 0;
    while i < out.len() {
        if out[i] != b'"' {
            scrubbed.push(out[i]);
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        let mut closed = false;
        while i < out.len() {
            match out[i] {
                b'\\' => i = (i + 2).min(out.len()),
                b'"' => {
                    i += 1;
                    closed = true;
                    break;
                }
                _ => i += 1,
            }
        }
        let token = &out[start..i];
        if !closed {
            scrubbed.extend_from_slice(token);
            continue;
        }
        let content = &out[start + 1..i - 1];
        match decode_json_string(content) {
            Some(decoded) if std::str::from_utf8(&decoded).is_err() => {
                let latin1: String = decoded.iter().map(|&b| char::from(b)).collect();
                push_json_string(&mut scrubbed, &latin1);
            }
            _ => scrubbed.extend_from_slice(token),
        }
    }
    scrubbed
}

fn decode_json_string(content: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(content.len());
    let mut i = 0;
    while i < content.len() {
        let b = content[i];
        if b != b'\\' {
            decoded.push(b);
            i += 1;
            continue;
        }
        i += 1;
        let escape = *content.get(i)?;
        i += 1;
        match escape {
            b'"' => decoded.push(b'"'),
            b'\\' => decoded.push(b'\\'),
            b'/' => decoded.push(b'/'),
            b'b' => decoded.push(0x08),
            b'f' => decoded.push(0x0C),
            b'n' => decoded.push(b'\n'),
            b'r' => decoded.push(b'\r'),
            b't' => decoded.push(b'\t'),
            b'u' => {
                let first = hex4(content.get(i..i + 4)?)?;
                i += 4;
                let scalar = if (0xD800..=0xDBFF).contains(&first) {
                    if content.get(i..i + 2)? != b"\\u" {
                        return None;
                    }
                    i += 2;
                    let second = hex4(content.get(i..i + 4)?)?;
                    i += 4;
                    if !(0xDC00..=0xDFFF).contains(&second) {
                        return None;
                    }
                    0x10000 + (((u32::from(first) - 0xD800) << 10) | (u32::from(second) - 0xDC00))
                } else if (0xDC00..=0xDFFF).contains(&first) {
                    return None;
                } else {
                    u32::from(first)
                };
                let ch = char::from_u32(scalar)?;
                let mut buf = [0u8; 4];
                decoded.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            _ => return None,
        }
    }
    Some(decoded)
}

fn hex4(bytes: &[u8]) -> Option<u16> {
    if bytes.len() != 4 {
        return None;
    }
    let mut value: u16 = 0;
    for &b in bytes {
        let digit = match b {
            b'0'..=b'9' => u16::from(b - b'0'),
            b'a'..=b'f' => u16::from(b - b'a' + 10),
            b'A'..=b'F' => u16::from(b - b'A' + 10),
            _ => return None,
        };
        value = value * 16 + digit;
    }
    Some(value)
}

fn push_json_string(out: &mut Vec<u8>, value: &str) {
    out.push(b'"');
    for ch in value.chars() {
        match ch {
            '"' => out.extend_from_slice(b"\\\""),
            '\\' => out.extend_from_slice(b"\\\\"),
            '\u{08}' => out.extend_from_slice(b"\\b"),
            '\u{0C}' => out.extend_from_slice(b"\\f"),
            '\n' => out.extend_from_slice(b"\\n"),
            '\r' => out.extend_from_slice(b"\\r"),
            '\t' => out.extend_from_slice(b"\\t"),
            c if (c as u32) < 0x20 => {
                out.extend_from_slice(format!("\\u{:04x}", c as u32).as_bytes());
            }
            c => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    out.push(b'"');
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
    fn non_utf8_tag_values_decode_as_latin1_while_valid_utf8_stays() {
        let mut raw = b"{\"streams\":[{\"codec_type\":\"video\",\"codec_name\":\"hevc\",\
            \"tags\":{\"title\":\"caf"
            .to_vec();
        raw.push(0xE9);
        raw.extend_from_slice(b"\",\"language\":\"");
        raw.extend_from_slice("日本語".as_bytes());
        raw.extend_from_slice(
            b"\"}}],\"format\":{\"format_name\":\"matroska\",\"tags\":{\"title\":\"Caf",
        );
        raw.push(0xE9);
        raw.extend_from_slice(b"\"}}}");

        let data = parse_probe_output(&raw).unwrap();
        assert_eq!(data["streams"][0]["tags"]["title"], json!("café"));
        assert_eq!(data["streams"][0]["tags"]["language"], json!("日本語"));
        assert_eq!(data["format"]["tags"]["title"], json!("Café"));

        let r = parse_probe(&data);
        assert_eq!(r.container.as_deref(), Some("mkv"));
        assert_eq!(r.streams[0]["title"], json!("café"));
        assert_eq!(r.streams[0]["language"], json!("日本語"));
    }

    #[test]
    fn json_string_escapes_decode_before_scrubbing() {
        let mut raw = b"{\"tags\":{\"title\":\"caf\\u00e9\\n".to_vec();
        raw.extend_from_slice(&[0xE9]);
        raw.extend_from_slice(b"\"}}");
        let data = parse_probe_output(&raw).unwrap();
        assert_eq!(data["tags"]["title"], json!("caf\u{c3}\u{a9}\n\u{e9}"));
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
