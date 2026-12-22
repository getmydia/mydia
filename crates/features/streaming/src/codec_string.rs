//! RFC 6381 codec strings and MIME types (`Mydia.Streaming.CodecString`).
//!
//! Elixir prefers raw ffprobe profile and level integers from the file's flat
//! metadata (`video_profile_idc`, `hevc_level_idc`, `bit_depth`, ...) and
//! derives them from the display name otherwise. The analyzer declares those
//! fields but never writes them, so every real row takes the derived branch,
//! and so does this port (as `PlayableFile` carries none of them).

/// Level 4.0, `codec_string.ex` `@h264_default_level`.
const H264_LEVEL: u8 = 40;
/// Level 4.0 as `level_idc`, `@hevc_default_level`.
const HEVC_LEVEL: u8 = 120;

/// `video_codec_string/2`.
pub fn video_codec_string(codec: Option<&str>) -> Option<String> {
    let codec = codec?;
    let c = codec.to_lowercase();
    if is_h264(&c) {
        Some(h264_string(&c))
    } else if is_hevc(&c) {
        Some(format_hevc("hvc1", hevc_profile(&c)))
    } else if c.contains("vp9") {
        Some("vp09.00.31.08".to_owned())
    } else if c.contains("vp8") {
        Some("vp8".to_owned())
    } else if c.contains("av1") {
        Some("av01.0.09M.08".to_owned())
    } else {
        None
    }
}

/// `audio_codec_string/2`. DTS, `TrueHD` and PCM have no RFC 6381 string.
pub fn audio_codec_string(codec: Option<&str>) -> Option<String> {
    let c = codec?.to_lowercase();
    let s = if c.contains("aac") {
        // The Elixir "HE-AAC v2" arm is unreachable behind this one.
        if c.contains("he-aac") || c.contains("aac-he") {
            "mp4a.40.5"
        } else {
            "mp4a.40.2"
        }
    } else if c.contains("mp3") {
        "mp4a.40.34"
    } else if c.contains("ac3") && !c.contains("eac3") {
        "ac-3"
    } else if c.contains("eac3") || c.contains("dd+") {
        "ec-3"
    } else if c.contains("opus") {
        "opus"
    } else if c.contains("vorbis") {
        "vorbis"
    } else if c.contains("flac") {
        "flac"
    } else {
        return None;
    };
    Some(s.to_owned())
}

/// `video_codec_variants/2`: the strings a browser may accept, most
/// specific first, without duplicates.
pub fn video_codec_variants(codec: Option<&str>) -> Vec<String> {
    let Some(codec) = codec else {
        return Vec::new();
    };
    let c = codec.to_lowercase();
    let variants: Vec<String> = if is_h264(&c) {
        vec![
            h264_string(&c),
            "avc1.640028".into(),
            "avc1.4d4028".into(),
            "avc1".into(),
        ]
    } else if is_hevc(&c) {
        let profile = hevc_profile(&c);
        vec![
            format_hevc("hvc1", profile),
            format_hevc("hev1", profile),
            "hvc1.1.6.L93.B0".into(),
            "hev1.1.6.L93.B0".into(),
            "hvc1".into(),
            "hev1".into(),
        ]
    } else if c.contains("vp9") {
        vec!["vp09.00.31.08".into(), "vp9".into()]
    } else if c.contains("vp8") {
        vec!["vp8".into()]
    } else if c.contains("av1") {
        vec![
            "av01.0.09M.08".into(),
            "av01.0.08M.08".into(),
            "av01.0.00M.08".into(),
            "av01".into(),
        ]
    } else {
        Vec::new()
    };
    let mut seen = Vec::with_capacity(variants.len());
    for v in variants {
        if !seen.contains(&v) {
            seen.push(v);
        }
    }
    seen
}

/// `build_mime_type/3`: `video/mp4; codecs="avc1.640028, mp4a.40.2"`.
pub fn build_mime_type(container: &str, video: Option<&str>, audio: Option<&str>) -> String {
    let base = container_to_mime(container);
    let codecs: Vec<&str> = [video, audio].into_iter().flatten().collect();
    if codecs.is_empty() {
        base.to_owned()
    } else {
        format!("{base}; codecs=\"{}\"", codecs.join(", "))
    }
}

/// Exact, case-sensitive match as in Elixir; anything else is `video/mp4`.
fn container_to_mime(container: &str) -> &'static str {
    match container {
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "ts" => "video/mp2t",
        "avi" => "video/x-msvideo",
        _ => "video/mp4",
    }
}

fn is_h264(c: &str) -> bool {
    c.contains("h264") || c.contains("h.264") || c.contains("avc")
}

fn is_hevc(c: &str) -> bool {
    c.contains("hevc") || c.contains("h265") || c.contains("h.265")
}

/// `avc1.PPCCLL` from the profile name (`h264_profile_to_idc/1`).
fn h264_string(c: &str) -> String {
    let (profile, constraint): (u8, u8) = if c.contains("constrained baseline") {
        (66, 0x40)
    } else if c.contains("baseline") {
        (66, 0)
    } else if c.contains("main") {
        (77, 0)
    } else if c.contains("high 10") || c.contains("high10") {
        (110, 0)
    } else if c.contains("high 4:2:2") || c.contains("high422") {
        (122, 0)
    } else if c.contains("high 4:4:4") || c.contains("high444") {
        (244, 0)
    } else {
        (100, 0)
    };
    format!("avc1.{profile:02x}{constraint:02x}{H264_LEVEL:02x}")
}

/// `general_profile_idc` from the profile name (`hevc_profile_to_idc/1`).
fn hevc_profile(c: &str) -> u8 {
    if c.contains("main 10") || c.contains("main10") {
        2
    } else if c.contains("still") {
        3
    } else if c.contains("main") {
        1
    } else if c.contains("rext") {
        2
    } else {
        1
    }
}

/// `hvc1.P.4.L120.B0` (the compatibility field is always 4, the tier Main).
fn format_hevc(prefix: &str, profile: u8) -> String {
    format!("{prefix}.{profile}.4.L{HEVC_LEVEL}.B0")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected values are the output of `Mydia.Streaming.CodecString` at
    /// 870a9ecb0 for a metadata struct with every codec detail unset.
    #[test]
    fn video_strings_match_elixir() {
        let table: &[(&str, Option<&str>)] = &[
            ("H.264 (High)", Some("avc1.640028")),
            ("H.264 (Main)", Some("avc1.4d0028")),
            ("h264 (Constrained Baseline)", Some("avc1.424028")),
            ("H.264 (Baseline)", Some("avc1.420028")),
            ("H.264 (High 10)", Some("avc1.6e0028")),
            ("H.264 (High 4:2:2)", Some("avc1.7a0028")),
            ("H.264 (High 4:4:4 Predictive)", Some("avc1.f40028")),
            ("AVC", Some("avc1.640028")),
            ("HEVC (Main 10)", Some("hvc1.2.4.L120.B0")),
            ("HEVC (Main)", Some("hvc1.1.4.L120.B0")),
            ("HEVC (Main Still Picture)", Some("hvc1.3.4.L120.B0")),
            ("HEVC (Rext)", Some("hvc1.2.4.L120.B0")),
            ("H.265", Some("hvc1.1.4.L120.B0")),
            ("VP9", Some("vp09.00.31.08")),
            ("VP8", Some("vp8")),
            ("AV1", Some("av01.0.09M.08")),
            ("MPEG-2", None),
        ];
        for (codec, want) in table {
            assert_eq!(video_codec_string(Some(codec)).as_deref(), *want, "{codec}");
        }
        assert_eq!(video_codec_string(None), None);
    }

    #[test]
    fn video_variants_match_elixir() {
        let hevc = [
            "hvc1.2.4.L120.B0",
            "hev1.2.4.L120.B0",
            "hvc1.1.6.L93.B0",
            "hev1.1.6.L93.B0",
            "hvc1",
            "hev1",
        ];
        assert_eq!(video_codec_variants(Some("HEVC (Main 10)")), hevc);
        // The primary string already equal to a fallback is listed once.
        assert_eq!(
            video_codec_variants(Some("H.264 (High)")),
            ["avc1.640028", "avc1.4d4028", "avc1"]
        );
        assert_eq!(
            video_codec_variants(Some("H.264 (Main)")),
            ["avc1.4d0028", "avc1.640028", "avc1.4d4028", "avc1"]
        );
        assert_eq!(video_codec_variants(Some("VP9")), ["vp09.00.31.08", "vp9"]);
        assert_eq!(video_codec_variants(Some("VP8")), ["vp8"]);
        assert_eq!(
            video_codec_variants(Some("AV1")),
            ["av01.0.09M.08", "av01.0.08M.08", "av01.0.00M.08", "av01"]
        );
        assert!(video_codec_variants(Some("MPEG-2")).is_empty());
        assert!(video_codec_variants(None).is_empty());
    }

    #[test]
    fn audio_strings_match_elixir() {
        let table: &[(&str, Option<&str>)] = &[
            ("AAC", Some("mp4a.40.2")),
            ("AAC Stereo", Some("mp4a.40.2")),
            ("HE-AAC", Some("mp4a.40.5")),
            ("AAC-HE", Some("mp4a.40.5")),
            ("MP3", Some("mp4a.40.34")),
            ("AC3", Some("ac-3")),
            ("AC-3 5.1", None),
            ("EAC3", Some("ec-3")),
            ("DD+ 7.1", Some("ec-3")),
            ("DTS-HD MA", None),
            ("TrueHD", None),
            ("Opus", Some("opus")),
            ("Vorbis", Some("vorbis")),
            ("FLAC", Some("flac")),
            ("PCM", None),
            ("wma", None),
        ];
        for (codec, want) in table {
            assert_eq!(audio_codec_string(Some(codec)).as_deref(), *want, "{codec}");
        }
        assert_eq!(audio_codec_string(None), None);
    }

    #[test]
    fn mime_types_match_elixir() {
        let table = [
            ("mp4", "video/mp4"),
            ("m4v", "video/mp4"),
            ("mov", "video/mp4"),
            ("mkv", "video/x-matroska"),
            ("webm", "video/webm"),
            ("ts", "video/mp2t"),
            ("avi", "video/x-msvideo"),
            ("wmv", "video/mp4"),
            ("", "video/mp4"),
        ];
        for (container, base) in table {
            assert_eq!(
                build_mime_type(container, Some("avc1.640028"), Some("mp4a.40.2")),
                format!("{base}; codecs=\"avc1.640028, mp4a.40.2\"")
            );
            assert_eq!(build_mime_type(container, None, None), base);
            assert_eq!(
                build_mime_type(container, None, Some("opus")),
                format!("{base}; codecs=\"opus\"")
            );
        }
    }
}
