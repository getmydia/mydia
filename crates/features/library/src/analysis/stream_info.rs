//! `Mydia.Library.Structs.StreamInfo.from_ffprobe_stream/1` + `to_map/1`:
//! one ffprobe stream as the string-keyed map stored in
//! `metadata.streams` (nil fields dropped, `false` kept).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use super::hdr::{leading_int, to_int};

#[expect(
    clippy::expect_used,
    reason = "static pattern, exercised by the unit tests"
)]
static PIX_DEPTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"p(\d+)(?:le|be)?$").expect("static pattern"));

/// The stored map for a video, audio or subtitle stream; `None` for
/// attachment, data and anything else.
pub fn from_ffprobe_stream(stream: &Value) -> Option<Map<String, Value>> {
    let Some(kind @ ("video" | "audio" | "subtitle")) =
        stream.get("codec_type").and_then(Value::as_str)
    else {
        return None;
    };
    let tags = normalize_tags(stream.get("tags"));
    let disposition = stream.get("disposition");
    let mut m = Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(v) = value.filter(|v| !v.is_null()) {
            m.insert(key.to_owned(), v);
        }
    };
    let int = |key: &str| to_int(stream.get(key)).map(Value::from);
    let text = |v: Option<&Value>| v.and_then(Value::as_str).map(|s| Value::from(s.to_owned()));
    let raw = |key: &str| stream.get(key).cloned();

    put("index", int("index"));
    put("type", Some(Value::from(kind)));
    put("codec", text(stream.get("codec_name")));
    put("codec_long", text(stream.get("codec_long_name")));
    put("profile", text(stream.get("profile")));
    put("level", int("level"));
    put("language", text(tags.get("language")));
    put("title", text(tags.get("title")));
    put("bitrate", int("bit_rate"));
    put("is_default", Some(flag(disposition, "default")));
    put("is_forced", Some(flag(disposition, "forced")));
    put(
        "is_hearing_impaired",
        Some(flag(disposition, "hearing_impaired")),
    );
    put("is_commentary", Some(flag(disposition, "comment")));
    put("width", int("width"));
    put("height", int("height"));
    put(
        "frame_rate",
        parse_rational(match stream.get("avg_frame_rate") {
            Some(Value::Null) | None => stream.get("r_frame_rate"),
            some => some,
        })
        .map(Value::from),
    );
    put("pixel_format", raw("pix_fmt"));
    put("bit_depth", bit_depth(stream).map(Value::from));
    put("color_space", raw("color_space"));
    put("color_transfer", raw("color_transfer"));
    put("color_primaries", raw("color_primaries"));
    put(
        "dolby_vision_profile",
        side_data_int(stream, "dv_profile").map(Value::from),
    );
    put(
        "dolby_vision_bl_compat_id",
        side_data_int(stream, "dv_bl_signal_compatibility_id").map(Value::from),
    );
    put("aspect_ratio", raw("display_aspect_ratio"));
    put("channels", int("channels"));
    put("channel_layout", raw("channel_layout"));
    put("sample_rate", int("sample_rate"));
    Some(m)
}

/// `StreamInfo.audio_label/1`, e.g. `TrueHD Atmos 7.1`; over the stored
/// map of one stream.
pub fn audio_label(stream: &Map<String, Value>) -> Option<String> {
    let codec = stream.get("codec").and_then(Value::as_str);
    let profile = stream.get("profile").and_then(Value::as_str);
    let channels = stream.get("channels").and_then(Value::as_i64);
    let codec = codec.map(|c| codec_label(c, profile));
    let channels = channels.map(|n| match n {
        1 => "Mono".to_owned(),
        2 => "Stereo".to_owned(),
        6 => "5.1".to_owned(),
        8 => "7.1".to_owned(),
        n => format!("{n}ch"),
    });
    match (codec, channels) {
        (None, None) => None,
        (Some(c), None) => Some(c),
        (None, Some(ch)) => Some(ch),
        (Some(c), Some(ch)) => Some(format!("{c} {ch}")),
    }
}

fn codec_label(codec: &str, profile: Option<&str>) -> String {
    match (codec, profile) {
        ("aac", Some(p)) if p != "LC" => format!("AAC {p}"),
        ("aac", _) => "AAC".to_owned(),
        ("ac3", _) => "AC3".to_owned(),
        ("eac3", _) => "DD+".to_owned(),
        ("dts", Some(p)) if p.contains("MA") => "DTS-HD MA".to_owned(),
        ("dts", Some(p)) if p.contains("HR") => "DTS-HD HR".to_owned(),
        ("dts", Some(p)) if p.contains('X') => "DTS:X".to_owned(),
        ("dts", _) => "DTS".to_owned(),
        ("truehd", Some(p)) if p.contains("Atmos") => "TrueHD Atmos".to_owned(),
        ("truehd", _) => "TrueHD".to_owned(),
        ("flac", _) => "FLAC".to_owned(),
        ("opus", _) => "Opus".to_owned(),
        ("vorbis", _) => "Vorbis".to_owned(),
        ("mp3", _) => "MP3".to_owned(),
        ("pcm_s16le", _) => "PCM".to_owned(),
        (other, _) => other.to_uppercase(),
    }
}

fn normalize_tags(tags: Option<&Value>) -> Map<String, Value> {
    match tags {
        Some(Value::Object(t)) => t
            .iter()
            .map(|(k, v)| (k.to_lowercase(), v.clone()))
            .collect(),
        _ => Map::new(),
    }
}

fn flag(disposition: Option<&Value>, key: &str) -> Value {
    Value::Bool(
        disposition
            .filter(|d| d.is_object())
            .and_then(|d| d.get(key))
            .is_some_and(|v| v.as_i64() == Some(1) || v.as_f64() == Some(1.0)),
    )
}

fn parse_rational(value: Option<&Value>) -> Option<f64> {
    let s = value?.as_str()?;
    let (n, d) = s.split_once('/')?;
    if d.contains('/') {
        return None;
    }
    let num: i64 = full_int(n)?;
    let den: i64 = full_int(d)?;
    if den == 0 {
        return None;
    }
    #[expect(clippy::cast_precision_loss, reason = "frame rate rationals are small")]
    let rate = num as f64 / den as f64;
    Some((rate * 1000.0).round() / 1000.0)
}

/// `Integer.parse/1` with nothing left over.
fn full_int(s: &str) -> Option<i64> {
    let v = leading_int(s)?;
    let digits = s.trim_start_matches(['+', '-']);
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then_some(v)
}

fn bit_depth(stream: &Value) -> Option<i64> {
    if let Some(d) = to_int(stream.get("bits_per_raw_sample")) {
        return Some(d);
    }
    let pix = stream.get("pix_fmt")?.as_str()?;
    match PIX_DEPTH.captures(pix) {
        Some(c) => c.get(1)?.as_str().parse().ok(),
        None => pix.starts_with("yuv").then_some(8),
    }
}

fn side_data_int(stream: &Value, key: &str) -> Option<i64> {
    let list = match stream.get("side_data_list") {
        Some(Value::Array(list)) => list.clone(),
        Some(single @ Value::Object(_)) => vec![single.clone()],
        _ => return None,
    };
    list.iter()
        .find_map(|d| d.get(key).and_then(|v| to_int(Some(v))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_video_stream_maps_like_elixir() {
        let stream = json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc",
            "codec_long_name": "H.265 / HEVC (High Efficiency Video Coding)",
            "profile": "Main 10", "level": 153, "width": 3840, "height": 2160,
            "avg_frame_rate": "24000/1001", "pix_fmt": "yuv420p10le",
            "color_space": "bt2020nc", "color_transfer": "smpte2084",
            "color_primaries": "bt2020", "display_aspect_ratio": "16:9",
            "disposition": {"default": 1, "forced": 0},
            "tags": {"LANGUAGE": "eng", "title": "Main"},
            "side_data_list": [{"dv_profile": 8, "dv_bl_signal_compatibility_id": 1}]
        });
        assert_eq!(
            Value::Object(from_ffprobe_stream(&stream).unwrap()),
            json!({
                "index": 0, "type": "video", "codec": "hevc",
                "codec_long": "H.265 / HEVC (High Efficiency Video Coding)",
                "profile": "Main 10", "level": 153, "language": "eng", "title": "Main",
                "is_default": true, "is_forced": false, "is_hearing_impaired": false,
                "is_commentary": false, "width": 3840, "height": 2160,
                "frame_rate": 23.976, "pixel_format": "yuv420p10le", "bit_depth": 10,
                "color_space": "bt2020nc", "color_transfer": "smpte2084",
                "color_primaries": "bt2020", "dolby_vision_profile": 8,
                "dolby_vision_bl_compat_id": 1, "aspect_ratio": "16:9"
            })
        );
    }

    #[test]
    fn audio_streams_and_labels() {
        let stream = json!({"index": "1", "codec_type": "audio", "codec_name": "truehd",
            "profile": "Dolby TrueHD + Dolby Atmos", "channels": 8,
            "channel_layout": "7.1", "sample_rate": "48000", "bit_rate": "4000000"});
        let m = from_ffprobe_stream(&stream).unwrap();
        assert_eq!(m["sample_rate"], json!(48000));
        assert_eq!(m["bitrate"], json!(4_000_000));
        assert_eq!(m["index"], json!(1));
        assert_eq!(audio_label(&m).as_deref(), Some("TrueHD Atmos 7.1"));
        let aac = from_ffprobe_stream(&json!({"codec_type": "audio", "codec_name": "aac",
            "profile": "LC", "channels": 2}))
        .unwrap();
        assert_eq!(audio_label(&aac).as_deref(), Some("AAC Stereo"));
        assert_eq!(audio_label(&Map::new()), None);
    }

    #[test]
    fn attachments_are_dropped_and_depth_falls_back_to_pix_fmt() {
        assert!(from_ffprobe_stream(&json!({"codec_type": "attachment"})).is_none());
        let v = from_ffprobe_stream(&json!({"codec_type": "video", "pix_fmt": "yuv420p",
            "r_frame_rate": "25/1"}))
        .unwrap();
        assert_eq!(v["bit_depth"], json!(8));
        assert_eq!(v["frame_rate"], json!(25.0));
        let bad = from_ffprobe_stream(&json!({"codec_type": "video",
            "avg_frame_rate": "0/0", "bits_per_raw_sample": "12"}))
        .unwrap();
        assert!(!bad.contains_key("frame_rate"));
        assert_eq!(bad["bit_depth"], json!(12));
    }
}
