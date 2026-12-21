//! ffprobe wrappers. The mapping functions are ports of
//! `lib/mydia/library/file_analyzer.ex` and must produce the same strings.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::{MediaError, Tool, Tools};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleTrack {
    pub track_id: String,
    pub language: String,
    pub title: String,
    /// Normalized format name: `srt`, `ass`, `vtt`, `vobsub`, `pgs`, ...
    pub format: String,
    pub embedded: bool,
}

/// What ffprobe says about a file.
#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub resolution: Option<String>,
    /// Display label, e.g. `H.264 (High)`.
    pub video_codec: Option<String>,
    /// Display label, e.g. `AAC Stereo`.
    pub audio_codec: Option<String>,
    /// ffprobe's `codec_name` for the first video stream, e.g. `h264`.
    pub video_codec_name: Option<String>,
    /// ffprobe's `codec_name` for the first audio stream, e.g. `aac`.
    pub audio_codec_name: Option<String>,
    pub hdr_format: Option<String>,
    /// Dolby Vision profile (5, 7, 8, ...), when the DOVI record is present.
    pub dolby_vision_profile: Option<i64>,
    /// DV base-layer compatibility id: 1 = HDR10 base, 4 = HLG base, 0 = none.
    pub dolby_vision_bl_compat_id: Option<i64>,
    pub bitrate: Option<i64>,
    pub duration_seconds: Option<f64>,
    pub container: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub subtitle_tracks: Vec<SubtitleTrack>,
}

fn args(items: &[&str], path: &Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = items.iter().map(OsString::from).collect();
    args.push(path.into());
    args
}

/// Runs ffprobe on `path` and maps its JSON.
pub async fn probe(tools: &Tools, path: &Path, timeout: Duration) -> Result<Probe, MediaError> {
    let args = args(
        &[
            "-v",
            "quiet",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
        ],
        path,
    );
    let output = tools
        .run(Tool::Ffprobe, &args, timeout)
        .await
        .map_err(|e| match e {
            MediaError::Failed { stderr_tail, .. } if stderr_tail.is_empty() => {
                MediaError::Probe("ffprobe produced no output".to_string())
            }
            MediaError::Failed { stderr_tail, .. } => MediaError::Probe(stderr_tail.join(" ")),
            other => other,
        })?;
    if output.is_empty() {
        return Err(MediaError::Probe("ffprobe produced no output".to_string()));
    }
    let parsed: Value =
        serde_json::from_slice(&output).map_err(|e| MediaError::Probe(e.to_string()))?;
    Ok(from_json(&parsed))
}

fn from_json(parsed: &Value) -> Probe {
    let empty = Vec::new();
    let streams = parsed
        .get("streams")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let format = parsed.get("format");

    let video = streams.iter().find(|s| codec_type(s) == Some("video"));
    let audio = streams.iter().find(|s| codec_type(s) == Some("audio"));
    let width = video.and_then(|s| s.get("width")).and_then(Value::as_i64);
    let height = video.and_then(|s| s.get("height")).and_then(Value::as_i64);
    let name = |s: Option<&Value>| {
        s.and_then(|s| s.get("codec_name"))
            .and_then(Value::as_str)
            .map(str::to_string)
    };

    Probe {
        resolution: resolution_label(width, height),
        video_codec: video.and_then(video_codec),
        audio_codec: audio.and_then(audio_codec),
        video_codec_name: name(video),
        audio_codec_name: name(audio),
        hdr_format: video.and_then(hdr_format),
        dolby_vision_profile: video.and_then(dolby_vision_profile),
        dolby_vision_bl_compat_id: video.and_then(dolby_vision_bl_compat_id),
        bitrate: bitrate(video, format),
        duration_seconds: format
            .and_then(|f| f.get("duration"))
            .and_then(Value::as_str)
            .and_then(|d| d.parse::<f64>().ok()),
        container: format.and_then(container_name),
        width,
        height,
        subtitle_tracks: subtitle_tracks(streams),
    }
}

/// How long a keyframe lookup may take (Elixir `KeyframeLocator`): the lookup
/// sits in front of session start, so a stalled mount must not hold it up.
const KEYFRAME_TIMEOUT: Duration = Duration::from_millis(1_500);

/// The timestamp of the keyframe a stream-copy seek to `t` seconds starts
/// from (`ffprobe -read_intervals T%+#1`, as Elixir's `KeyframeLocator`).
/// `None` when ffprobe landed on a packet that is not a keyframe.
pub async fn keyframe_before(
    tools: &Tools,
    path: &Path,
    t: f64,
) -> Result<Option<f64>, MediaError> {
    let interval = format!("{t}%+#1");
    let mut args: Vec<OsString> = [
        "-v",
        "error",
        "-read_intervals",
        &interval,
        // V, not v: the transcoder maps 0:V:0?, which skips attached cover art.
        "-select_streams",
        "V:0",
        "-show_entries",
        "packet=pts_time,flags",
        "-of",
        "csv=p=0",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(path.into());
    let out = tools.run(Tool::Ffprobe, &args, KEYFRAME_TIMEOUT).await?;
    Ok(parse_keyframe(&String::from_utf8_lossy(&out)))
}

/// The first packet line decides: a keyframe gives its time, anything else none.
fn parse_keyframe(output: &str) -> Option<f64> {
    for line in output.lines() {
        let mut parts = line.trim().split(',');
        let (Some(pts), Some(flags)) = (parts.next(), parts.next()) else {
            continue;
        };
        let Ok(seconds) = pts.parse::<f64>() else {
            continue;
        };
        return flags.starts_with('K').then_some(seconds);
    }
    None
}

fn codec_type(stream: &Value) -> Option<&str> {
    stream.get("codec_type").and_then(Value::as_str)
}

/// Port of file_analyzer.ex:318-387.
pub fn resolution_label(width: Option<i64>, height: Option<i64>) -> Option<String> {
    let height = height?;
    let effective = effective_height(width, height);

    let label = match effective {
        h if h >= 2000 => {
            if width.unwrap_or(0) >= 3800 {
                "4K".to_string()
            } else {
                "2160p".to_string()
            }
        }
        h if h >= 1400 => "1440p".to_string(),
        h if h >= 1000 => "1080p".to_string(),
        h if h >= 700 => "720p".to_string(),
        h if h >= 450 => "480p".to_string(),
        h if h >= 300 => "360p".to_string(),
        h => format!("{h}p"),
    };

    Some(label)
}

const STANDARD_HEIGHTS: &[i64] = &[2160, 1440, 1080, 720, 480, 360];
const HEIGHT_TOLERANCE: i64 = 24;

/// Cropped scope encodes keep the source width (1920x800) while trimming the
/// stored height. The encoded width is a fallback only when the stored height
/// is not already near a standard tier and the frame is landscape
/// (file_analyzer.ex:359-373's `width > height` guard), which leaves true
/// ultrawide sources such as 2560x1080 at their real tier and never
/// misreads a portrait video from its width.
fn effective_height(width: Option<i64>, height: i64) -> i64 {
    let Some(width) = width else {
        return height;
    };

    if width <= 0 || height <= 0 {
        return height;
    }

    let near_standard = STANDARD_HEIGHTS
        .iter()
        .any(|standard| (height - standard).abs() <= HEIGHT_TOLERANCE);

    if near_standard || width <= height {
        return height;
    }

    match width {
        w if w >= 3800 => 2160,
        w if w >= 2500 => 1440,
        w if w >= 1900 => 1080,
        w if w >= 1200 => 720,
        _ => height,
    }
}

/// Port of `file_analyzer.ex`'s `extract_video_codec` (lines 389-441).
fn video_codec(stream: &Value) -> Option<String> {
    let name = stream.get("codec_name").and_then(Value::as_str)?;
    let profile = stream.get("profile").and_then(Value::as_str);
    let long_name = stream.get("codec_long_name").and_then(Value::as_str);

    let label = match name {
        "h264" => match profile {
            Some(profile) => format!("H.264 ({profile})"),
            None => "H.264".to_string(),
        },
        "hevc" => match profile {
            Some(profile) => format!("HEVC ({profile})"),
            None => "HEVC".to_string(),
        },
        "av1" => "AV1".to_string(),
        "vp9" => "VP9".to_string(),
        "vp8" => "VP8".to_string(),
        "mpeg2video" => "MPEG-2".to_string(),
        "mpeg4" => "MPEG-4".to_string(),
        "xvid" => "XviD".to_string(),
        "divx" => "DivX".to_string(),
        other => match long_name {
            Some(long) if !long.is_empty() => {
                long.split('/').next().unwrap_or(long).trim().to_string()
            }
            _ => other.to_uppercase(),
        },
    };

    Some(label)
}

/// Port of `file_analyzer.ex`'s `extract_audio_codec` (lines 443-522). The codec
/// label and the channel label are joined with a space, and a missing channel
/// count leaves the codec alone.
fn audio_codec(stream: &Value) -> Option<String> {
    let name = stream.get("codec_name").and_then(Value::as_str)?;
    let profile = stream.get("profile").and_then(Value::as_str);
    let channels = stream.get("channels").and_then(Value::as_i64);

    let codec = match name {
        "aac" => match profile {
            Some(profile) if profile != "LC" => format!("AAC {profile}"),
            _ => "AAC".to_string(),
        },
        "ac3" => "AC3".to_string(),
        "eac3" => "DD+".to_string(),
        "dts" => match profile {
            Some(profile) if profile.contains("MA") => "DTS-HD MA".to_string(),
            Some(profile) if profile.contains("HR") => "DTS-HD HR".to_string(),
            Some(profile) if profile.contains('X') => "DTS:X".to_string(),
            _ => "DTS".to_string(),
        },
        "truehd" => match profile {
            Some(profile) if profile.contains("Atmos") => "TrueHD Atmos".to_string(),
            _ => "TrueHD".to_string(),
        },
        "flac" => "FLAC".to_string(),
        "opus" => "Opus".to_string(),
        "vorbis" => "Vorbis".to_string(),
        "mp3" => "MP3".to_string(),
        "pcm_s16le" => "PCM".to_string(),
        other => other.to_uppercase(),
    };

    let channel_label = match channels {
        Some(1) => Some("Mono".to_string()),
        Some(2) => Some("Stereo".to_string()),
        Some(6) => Some("5.1".to_string()),
        Some(8) => Some("7.1".to_string()),
        Some(n) => Some(format!("{n}ch")),
        None => None,
    };

    Some(match channel_label {
        Some(channels) => format!("{codec} {channels}"),
        None => codec,
    })
}

/// Mirrors Mydia.Library.Hdr.display/1 (lib/mydia/library/hdr.ex). The
/// transfer function determines the base and nothing else does -- a case on
/// distinct values, never an `in`-style list, because that is what made the
/// old Elixir HLG branch unreachable. Dolby Vision overrides the base via the
/// DOVI record's compatibility id, but that override lives entirely in
/// `Hdr.dv_base/3` and feeds Elixir's internal `base` field, which this crate
/// does not compute or expose. `display/1` itself gates only on whether
/// `dv_profile` is present (`Hdr.dolby_vision?/1`), unconditionally, before
/// ever consulting a base -- so every Dolby Vision variant, including profile
/// 5 (whose `IPTPQc2` base layer is not HDR10-decodable even though it signals
/// smpte2084), reports "Dolby Vision" here too.
///
/// The old bt2020-primaries-means-HDR rule is deleted, not ported: wide gamut
/// without a PQ or HLG transfer is SDR with a wide gamut.
fn hdr_format(stream: &Value) -> Option<String> {
    if dolby_vision_profile(stream).is_some() {
        return Some("Dolby Vision".to_string());
    }

    match stream.get("color_transfer").and_then(Value::as_str) {
        // HDR10+ is per-frame SEI and never appears in stream-level ffprobe
        // output, so it is invisible here. The Elixir analyzer runs a second
        // frame-level probe to promote this to "HDR10+"; this crate does not
        // scan, so it reports "HDR10", which degrades correctly since HDR10+
        // is a superset of HDR10.
        Some("smpte2084") => Some("HDR10".to_string()),
        Some("arib-std-b67") => Some("HLG".to_string()),
        _ => None,
    }
}

/// A DOVI record is identified by the presence of `dv_profile`, not by
/// matching `side_data_type`'s string (which varies across ffmpeg builds),
/// mirroring `Hdr`'s private `dovi_record/1`.
fn dovi_record(stream: &Value) -> Option<&Value> {
    stream
        .get("side_data_list")
        .and_then(Value::as_array)?
        .iter()
        .find(|d| d.get("dv_profile").is_some())
}

fn dolby_vision_profile(stream: &Value) -> Option<i64> {
    dovi_record(stream)?
        .get("dv_profile")
        .and_then(Value::as_i64)
}

fn dolby_vision_bl_compat_id(stream: &Value) -> Option<i64> {
    dovi_record(stream)?
        .get("dv_bl_signal_compatibility_id")
        .and_then(Value::as_i64)
}

fn bitrate(video: Option<&Value>, format: Option<&Value>) -> Option<i64> {
    let read = |value: Option<&Value>| {
        value.and_then(|v| v.get("bit_rate")).and_then(|b| match b {
            Value::String(s) => s.parse::<i64>().ok(),
            Value::Number(n) => n.as_i64(),
            _ => None,
        })
    };

    read(video).or_else(|| read(format))
}

/// Port of `file_analyzer.ex`'s `extract_container` / `normalize_container_name`
/// (lines 282-314). ffprobe reports comma-separated aliases (for example
/// `"mov,mp4,m4a,3gp,3g2,mj2"`); the first one is the canonical name before
/// the alias table collapses containers that share a demuxer.
fn container_name(format: &Value) -> Option<String> {
    let format_name = format.get("format_name").and_then(Value::as_str)?;
    let first = format_name.split(',').next()?.trim().to_lowercase();

    let normalized = match first.as_str() {
        "matroska" => "mkv",
        "mov" | "m4v" | "m4a" | "3gp" | "3g2" | "mj2" => "mp4",
        "mpegts" | "mpeg" => "ts",
        other => other,
    };

    Some(normalized.to_string())
}

/// Port of extractor.ex:180-187. ffprobe reports codec names ("subrip"); the
/// contract's SubtitleTrack.format carries format names ("srt").
fn normalize_subtitle_format(codec_name: &str) -> String {
    match codec_name {
        "subrip" | "mov_text" => "srt",
        "ssa" => "ass",
        "webvtt" => "vtt",
        "dvd_subtitle" => "vobsub",
        "hdmv_pgs_subtitle" => "pgs",
        other => other,
    }
    .to_string()
}

/// Port of extractor.ex:210-233. Used only as the title fallback for a track
/// that carries no title tag. Unlisted codes are upcased, which is what the
/// Elixir catch-all clause does.
fn language_name(code: &str) -> String {
    match code {
        "eng" | "en" => "English",
        "spa" | "es" => "Spanish",
        "fra" | "fr" => "French",
        "deu" | "de" => "German",
        "ita" | "it" => "Italian",
        "por" | "pt" => "Portuguese",
        "jpn" | "ja" => "Japanese",
        "kor" | "ko" => "Korean",
        "chi" | "zh" => "Chinese",
        "rus" | "ru" => "Russian",
        "ara" | "ar" => "Arabic",
        "und" => "Unknown",
        other => return other.to_uppercase(),
    }
    .to_string()
}

fn subtitle_tracks(streams: &[Value]) -> Vec<SubtitleTrack> {
    streams
        .iter()
        .filter(|s| codec_type(s) == Some("subtitle"))
        .map(|s| {
            let tags = s.get("tags");
            let tag = |name: &str| {
                tags.and_then(|t| t.get(name))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            };

            let index = s.get("index").and_then(Value::as_i64).unwrap_or(0);
            let language = tag("language").unwrap_or_else(|| "und".to_string());

            SubtitleTrack {
                track_id: index.to_string(),
                title: tag("title").unwrap_or_else(|| language_name(&language)),
                language,
                format: normalize_subtitle_format(
                    s.get("codec_name")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown"),
                ),
                embedded: true,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_lines() {
        assert_eq!(parse_keyframe("27.5,K__\n"), Some(27.5));
        assert_eq!(parse_keyframe("27.5,___\n"), None);
        assert_eq!(parse_keyframe("noise\n3.0,K_\n"), Some(3.0));
        assert_eq!(parse_keyframe(""), None);
    }

    #[test]
    fn resolution_labels_match_the_elixir_analyzer() {
        let label = |w, h| resolution_label(Some(w), Some(h));
        assert_eq!(label(3840, 2160).as_deref(), Some("4K"));
        assert_eq!(label(3000, 2160).as_deref(), Some("2160p"));
        assert_eq!(label(1920, 1080).as_deref(), Some("1080p"));
        assert_eq!(label(1280, 720).as_deref(), Some("720p"));
        assert_eq!(label(1920, 800).as_deref(), Some("1080p"));
        assert_eq!(label(320, 240).as_deref(), Some("240p"));
    }
}
