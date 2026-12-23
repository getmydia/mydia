//! `Mydia.Streaming.Codec.normalize_video_codec/1` and
//! `normalize_audio_codec/1`: the canonical codec names stored in
//! `media_files.codec` and `media_files.audio_codec`. `\b` is ASCII, as in
//! Elixir's (non-unicode) regexes.

use std::sync::LazyLock;

use regex::Regex;

#[expect(
    clippy::expect_used,
    reason = "static patterns, exercised by the unit tests"
)]
fn compile(patterns: &[(&str, &'static str)]) -> Vec<(Regex, &'static str)> {
    patterns
        .iter()
        .map(|(p, c)| {
            let p = p.replace(r"\b", r"(?-u:\b)");
            (Regex::new(&format!("(?i){p}")).expect("static pattern"), *c)
        })
        .collect()
}

static VIDEO: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    compile(&[
        (r"\b(?:hevc|h\.?265|x\.?265)\b", "hevc"),
        (r"\b(?:h\.?264|x\.?264|avc1?)\b", "h264"),
        (r"\bvp0?9\b", "vp9"),
        (r"\bav0?1\b", "av1"),
        (r"\b(?:mpeg-?4|xvid|divx)\b", "mpeg4"),
        (r"\bwmv[23]?\b", "wmv3"),
        (r"\bvp0?8\b", "vp8"),
        (r"\bmpeg-?2\b", "mpeg2"),
        (r"\bvc-?1\b", "vc1"),
        (r"\btheora\b", "theora"),
    ])
});

static AUDIO: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    compile(&[
        (r"\b(?:truehd|mlp)\b", "truehd"),
        (r"\bdts[- ]?(?:hd|ma|x|hdma)\b", "dts-hd"),
        (r"\bdts\b", "dts"),
        (
            r"(?:\be-?ac-?3\b|\bddp|\bdd\+|\bdolby\s*digital\s*plus\b)",
            "eac3",
        ),
        (r"\b(?:ac-?3|dolby\s*digital|dd5?\.?1?)\b", "ac3"),
        (r"\baac\b", "aac"),
        (r"\bmp3\b", "mp3"),
        (r"\bopus\b", "opus"),
        (r"\bvorbis\b", "vorbis"),
        (r"\bflac\b", "flac"),
        (r"\bpcm\b", "pcm"),
        (r"\balac\b", "alac"),
        (r"\bwma\b", "wma"),
    ])
});

fn normalize(codec: Option<&str>, patterns: &[(Regex, &'static str)]) -> Option<String> {
    let codec = codec?;
    Some(
        patterns
            .iter()
            .find(|(re, _)| re.is_match(codec))
            .map_or_else(|| codec.to_lowercase(), |(_, c)| (*c).to_owned()),
    )
}

/// `Codec.normalize_video_codec/1`: `H.264 (High)` → `h264`.
pub fn normalize_video_codec(codec: Option<&str>) -> Option<String> {
    normalize(codec, &VIDEO)
}

/// `Codec.normalize_audio_codec/1`: `DD+ 5.1` → `eac3`.
pub fn normalize_audio_codec(codec: Option<&str>) -> Option<String> {
    normalize(codec, &AUDIO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_labels_normalize() {
        for (label, want) in [
            ("H.264 (High)", "h264"),
            ("HEVC (Main 10)", "hevc"),
            ("x265", "hevc"),
            ("AV1", "av1"),
            ("VP9", "vp9"),
            ("MPEG-2", "mpeg2"),
            ("MPEG-4", "mpeg4"),
            ("XviD", "mpeg4"),
            ("ProRes", "prores"),
        ] {
            assert_eq!(
                normalize_video_codec(Some(label)).as_deref(),
                Some(want),
                "{label}"
            );
        }
        assert_eq!(normalize_video_codec(None), None);
    }

    #[test]
    fn audio_labels_normalize() {
        for (label, want) in [
            ("DD+ 5.1", "eac3"),
            ("AC3 5.1", "ac3"),
            ("TrueHD Atmos 7.1", "truehd"),
            ("DTS-HD MA 7.1", "dts-hd"),
            ("DTS 5.1", "dts"),
            ("DTS:X", "dts"),
            ("AAC Stereo", "aac"),
            ("AAC HE-AAC Stereo", "aac"),
            ("Opus Stereo", "opus"),
            ("FLAC Mono", "flac"),
            ("PCM Stereo", "pcm"),
            ("6ch", "6ch"),
        ] {
            assert_eq!(
                normalize_audio_codec(Some(label)).as_deref(),
                Some(want),
                "{label}"
            );
        }
    }
}
