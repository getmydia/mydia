//! What a client can decode (`Mydia.Streaming.DeviceProfile`,
//! `CodecProfile`, `ProfileCondition`).
//!
//! The profile arrives per request in the `X-Mydia-Device-Profile` header
//! (p2p: the request's own field) as base64url JSON. It is never stored.
//! Anything malformed or over the caps is the browser default, never an
//! error, and one bad codec profile or condition rejects the whole payload
//! (a dropped constraint would widen direct play).

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use mydia_library::StreamInfo;
use mydia_library::StreamKind;
use serde_json::{Map, Value};

const MAX_ENTRIES: usize = 64;
const MAX_ENTRY_LENGTH: usize = 64;
const MAX_ENCODED_BYTES: usize = 4096;
const MAX_CONDITIONS: usize = 32;

/// The HDR vocabulary of `Hdr.profile_format_strings/0`.
const HDR_TOKENS: [&str; 4] = ["dolby_vision", "hdr10+", "hdr10", "hlg"];

/// `Base.url_decode64(value, padding: false)`: no `=`, and (unlike the
/// `base64` default) non-canonical trailing bits are accepted.
const URL_SAFE_LENIENT: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// What a client can decode: four allowlists and per-codec conditions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceProfile {
    /// Exact match, lowercase.
    pub containers: Vec<String>,
    /// Substring match against ffprobe display strings, lowercase.
    pub video_codecs: Vec<String>,
    pub audio_codecs: Vec<String>,
    /// Exact match; see [`crate::compat::Hdr::tokens`].
    pub hdr_formats: Vec<String>,
    pub codec_profiles: Vec<CodecProfile>,
}

impl DeviceProfile {
    /// The lists `Compatibility` hardcoded before profiles existed. A client
    /// that declares nothing claims every HDR token, so HDR is never
    /// transcoded on its behalf.
    pub fn browser_default() -> Self {
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        Self {
            containers: own(&["mp4", "webm", "m4v"]),
            video_codecs: own(&["h264", "h.264", "avc", "avc1", "vp9", "vp09", "av1", "av01"]),
            audio_codecs: own(&["aac", "mp3", "opus", "vorbis"]),
            hdr_formats: own(&HDR_TOKENS),
            codec_profiles: Vec::new(),
        }
    }

    /// `DeviceProfile.decode_header/1` with the caller's
    /// `|| DeviceProfile.browser_default()`: an absent, oversized,
    /// non-base64url, non-JSON, non-object or otherwise invalid header is
    /// the browser default.
    pub fn parse(header: Option<&str>) -> Self {
        header
            .and_then(Self::decode_header)
            .unwrap_or_else(Self::browser_default)
    }

    fn decode_header(value: &str) -> Option<Self> {
        if value.len() > MAX_ENCODED_BYTES {
            return None;
        }
        let json = URL_SAFE_LENIENT.decode(value).ok()?;
        let map: Value = serde_json::from_slice(&json).ok()?;
        Self::from_value(&map)
    }

    /// `from_map/1`.
    fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let list = |key: &str| string_list(map, key, true);
        let mut profile = Self {
            containers: list("containers")?,
            video_codecs: list("videoCodecs")?,
            audio_codecs: list("audioCodecs")?,
            hdr_formats: list("hdrFormats")?,
            codec_profiles: Vec::new(),
        };
        for token in &mut profile.hdr_formats {
            if token == "hdr10plus" {
                "hdr10+".clone_into(token);
            }
        }
        profile.codec_profiles = match map.get("codecProfiles") {
            None => Vec::new(),
            Some(Value::Array(entries)) if entries.len() <= MAX_ENTRIES => entries
                .iter()
                .map(CodecProfile::from_value)
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        Some(profile)
    }

    /// Exact match, case-insensitive.
    pub fn container_allowed(&self, container: &str) -> bool {
        self.containers.contains(&container.to_lowercase())
    }

    /// Substring match, case-insensitive. No codec is not allowed.
    pub fn video_codec_allowed(&self, codec: Option<&str>) -> bool {
        codec.is_some_and(|c| contains_any(&self.video_codecs, c))
    }

    /// A video with no audio track is playable, so none is allowed.
    pub fn audio_codec_allowed_or_absent(&self, codec: Option<&str>) -> bool {
        codec.is_none_or(|c| contains_any(&self.audio_codecs, c))
    }

    /// Whether `stream` satisfies every codec profile attached to `codec`.
    /// A codec with none is unconstrained.
    pub fn codec_conditions_met(
        &self,
        kind: StreamKind,
        codec: Option<&str>,
        stream: Option<&StreamInfo>,
    ) -> bool {
        self.codec_profiles
            .iter()
            .filter(|p| p.applies(kind, codec))
            .all(|p| p.satisfied(stream))
    }
}

fn contains_any(list: &[String], value: &str) -> bool {
    let value = value.to_lowercase();
    list.iter().any(|entry| value.contains(entry.as_str()))
}

/// An optional `[string]` key: absent (or missing) is the empty list. A
/// present key must be a list of at most 64 non-empty strings of at most
/// 64 characters (an empty entry would match every codec). Lowercased.
fn string_list(map: &Map<String, Value>, key: &str, lower: bool) -> Option<Vec<String>> {
    let Some(value) = map.get(key) else {
        return Some(Vec::new());
    };
    if value.is_null() {
        return Some(Vec::new());
    }
    let entries = value.as_array()?;
    if entries.len() > MAX_ENTRIES {
        return None;
    }
    entries
        .iter()
        .map(|entry| {
            let s = entry.as_str()?;
            if s.is_empty() || s.chars().count() > MAX_ENTRY_LENGTH {
                return None;
            }
            Some(if lower {
                s.to_lowercase()
            } else {
                s.to_owned()
            })
        })
        .collect()
}

/// The constraints attached to one codec a client claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodecProfile {
    pub kind: StreamKind,
    /// Lowercase, matched as a substring of the stream's codec.
    pub codec: String,
    pub conditions: Vec<ProfileCondition>,
}

impl CodecProfile {
    fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let kind = match map.get("type")?.as_str()?.trim().to_lowercase().as_str() {
            "video" => StreamKind::Video,
            "audio" => StreamKind::Audio,
            _ => return None,
        };
        let codec = map.get("codec")?.as_str()?.trim().to_lowercase();
        if codec.is_empty() || codec.chars().count() > MAX_ENTRY_LENGTH {
            return None;
        }
        let conditions = match map.get("conditions") {
            None => Vec::new(),
            Some(Value::Array(entries)) if entries.len() <= MAX_CONDITIONS => entries
                .iter()
                .map(ProfileCondition::from_value)
                .collect::<Option<Vec<_>>>()?,
            Some(_) => return None,
        };
        Some(Self {
            kind,
            codec,
            conditions,
        })
    }

    fn applies(&self, kind: StreamKind, actual: Option<&str>) -> bool {
        self.kind == kind && actual.is_some_and(|a| a.to_lowercase().contains(&self.codec))
    }

    fn satisfied(&self, stream: Option<&StreamInfo>) -> bool {
        self.conditions.iter().all(|c| c.satisfied(stream))
    }
}

/// What a condition reads from a stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Property {
    VideoBitDepth,
    VideoProfile,
    VideoLevel,
    Width,
    Height,
    VideoFramerate,
    AudioChannels,
    AudioSampleRate,
    AudioProfile,
}

impl Property {
    fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_lowercase().as_str() {
            "videobitdepth" => Self::VideoBitDepth,
            "videoprofile" => Self::VideoProfile,
            "videolevel" => Self::VideoLevel,
            "width" => Self::Width,
            "height" => Self::Height,
            "videoframerate" => Self::VideoFramerate,
            "audiochannels" => Self::AudioChannels,
            "audiosamplerate" => Self::AudioSampleRate,
            "audioprofile" => Self::AudioProfile,
            _ => return None,
        })
    }

    /// Compared as numbers; the rest as case-insensitive text ("Main 10").
    fn numeric(self) -> bool {
        !matches!(self, Self::VideoProfile | Self::AudioProfile)
    }

    /// The stream value, from the per-stream metadata (never the flat
    /// `FileMetadata` codec-detail fields, which are never written).
    #[expect(
        clippy::cast_precision_loss,
        reason = "Elixir compares every number as a float too"
    )]
    fn resolve(self, stream: &StreamInfo) -> Option<Actual> {
        let int = |v: Option<i64>| v.map(|v| Actual::Number(v as f64));
        match self {
            Self::VideoBitDepth => int(stream.bit_depth),
            Self::VideoProfile | Self::AudioProfile => stream.profile.clone().map(Actual::Text),
            Self::VideoLevel => int(stream.level),
            Self::Width => int(stream.width),
            Self::Height => int(stream.height),
            Self::VideoFramerate => stream.frame_rate.map(Actual::Number),
            Self::AudioChannels => int(stream.channels),
            Self::AudioSampleRate => int(stream.sample_rate),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    Equals,
    NotEquals,
    LessThanEqual,
    GreaterThanEqual,
    EqualsAny,
}

impl Comparison {
    fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_lowercase().as_str() {
            "equals" => Self::Equals,
            "notequals" => Self::NotEquals,
            "lessthanequal" => Self::LessThanEqual,
            "greaterthanequal" => Self::GreaterThanEqual,
            "equalsany" => Self::EqualsAny,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Actual {
    Number(f64),
    Text(String),
}

/// One constraint on a codec a client claims to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileCondition {
    pub property: Property,
    pub comparison: Comparison,
    pub value: String,
    /// An unresolvable property fails a required condition, which is the
    /// only safe direction. Anything but an explicit `false` is required.
    pub required: bool,
}

impl ProfileCondition {
    fn from_value(value: &Value) -> Option<Self> {
        let map = value.as_object()?;
        let property = Property::parse(map.get("property")?.as_str()?)?;
        let comparison = Comparison::parse(map.get("condition")?.as_str()?)?;
        let value = map.get("value")?.as_str()?;
        if value.is_empty() {
            return None;
        }
        Some(Self {
            property,
            comparison,
            value: value.to_owned(),
            required: map.get("isRequired") != Some(&Value::Bool(false)),
        })
    }

    /// `satisfied?/2`. No stream, or a property it lacks, passes only an
    /// optional condition.
    fn satisfied(&self, stream: Option<&StreamInfo>) -> bool {
        match stream.and_then(|s| self.property.resolve(s)) {
            None => !self.required,
            Some(actual) => self.compare(&actual),
        }
    }

    fn compare(&self, actual: &Actual) -> bool {
        if self.property.numeric() {
            self.compare_numeric(actual)
        } else {
            self.compare_text(actual)
        }
    }

    #[expect(
        clippy::float_cmp,
        reason = "Elixir compares the parsed floats with == and !="
    )]
    fn compare_numeric(&self, actual: &Actual) -> bool {
        // A malformed condition must not widen direct play.
        let Some(actual) = number(actual) else {
            return !self.required;
        };
        if self.comparison == Comparison::EqualsAny {
            return split_any(&self.value)
                .iter()
                .any(|v| parse_number(v) == Some(actual));
        }
        let Some(expected) = parse_number(&self.value) else {
            return !self.required;
        };
        match self.comparison {
            Comparison::Equals => actual == expected,
            Comparison::NotEquals => actual != expected,
            Comparison::LessThanEqual => actual <= expected,
            Comparison::GreaterThanEqual => actual >= expected,
            Comparison::EqualsAny => unreachable!("handled above"),
        }
    }

    fn compare_text(&self, actual: &Actual) -> bool {
        let actual = match actual {
            Actual::Text(s) => normalize(s),
            Actual::Number(n) => normalize(&n.to_string()),
        };
        match self.comparison {
            Comparison::EqualsAny => split_any(&self.value)
                .iter()
                .any(|v| normalize(v) == actual),
            Comparison::Equals => normalize(&self.value) == actual,
            Comparison::NotEquals => normalize(&self.value) != actual,
            // Ordering a free-text profile name is meaningless.
            Comparison::LessThanEqual | Comparison::GreaterThanEqual => !self.required,
        }
    }
}

fn number(actual: &Actual) -> Option<f64> {
    match actual {
        Actual::Number(n) => Some(*n),
        Actual::Text(s) => parse_number(s),
    }
}

fn normalize(s: &str) -> String {
    s.trim().to_lowercase()
}

/// `"8|10"` into `["8", "10"]`, trimmed, empties dropped.
fn split_any(value: &str) -> Vec<&str> {
    value
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// `Float.parse(String.trim(s))` accepted only when nothing is left over:
/// `[+-]digits[.digits][e[+-]digits]`. (Rust's own parser would also take
/// `.5`, `5.`, `inf` and `nan`.)
fn parse_number(s: &str) -> Option<f64> {
    let s = s.trim();
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i > start
    };
    if !digits(&mut i) {
        return None;
    }
    if b.get(i) == Some(&b'.') {
        i += 1;
        if !digits(&mut i) {
            return None;
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if !digits(&mut i) {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    s.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn header(value: &Value) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
    }

    fn video(bit_depth: Option<i64>, profile: Option<&str>) -> StreamInfo {
        StreamInfo {
            kind: Some(StreamKind::Video),
            bit_depth,
            profile: profile.map(str::to_owned),
            ..StreamInfo::default()
        }
    }

    #[test]
    fn absent_or_malformed_headers_are_the_browser_default() {
        let default = DeviceProfile::browser_default();
        assert_eq!(DeviceProfile::parse(None), default);
        for bad in [
            "!!!not base64".to_owned(),
            "e30=".to_owned(), // padded
            header(&json!([])),
            header(&json!({"containers": "mp4"})),
            header(&json!({"containers": [""]})),
            header(&json!({"videoCodecs": [1]})),
            header(&json!({"codecProfiles": null})),
            header(&json!({"codecProfiles": [{"type": "video", "codec": "hevc",
                "conditions": [{"property": "nope", "condition": "equals", "value": "1"}]}]})),
            "a".repeat(MAX_ENCODED_BYTES + 1),
        ] {
            assert_eq!(DeviceProfile::parse(Some(&bad)), default, "{bad}");
        }
    }

    #[test]
    fn declared_lists_replace_the_default_and_are_normalized() {
        let h = header(&json!({
            "containers": ["MP4", "MKV"],
            "videoCodecs": ["HEVC"],
            "hdrFormats": ["hdr10plus", "HLG"],
        }));
        let p = DeviceProfile::parse(Some(&h));
        assert_eq!(p.containers, ["mp4", "mkv"]);
        assert_eq!(p.video_codecs, ["hevc"]);
        assert!(p.audio_codecs.is_empty());
        assert_eq!(p.hdr_formats, ["hdr10+", "hlg"]);
        assert!(p.codec_profiles.is_empty());
    }

    #[test]
    fn matching_rules() {
        let p = DeviceProfile::browser_default();
        assert!(p.container_allowed("MP4"));
        assert!(!p.container_allowed("mkv"));
        assert!(p.video_codec_allowed(Some("H.264 (High)")));
        assert!(!p.video_codec_allowed(Some("HEVC (Main)")));
        assert!(!p.video_codec_allowed(None));
        assert!(p.audio_codec_allowed_or_absent(None));
        assert!(p.audio_codec_allowed_or_absent(Some("AAC 5.1")));
        assert!(!p.audio_codec_allowed_or_absent(Some("DTS")));
    }

    #[test]
    fn trailing_bits_are_accepted_like_elixir() {
        // `{"a":1}` is 7 bytes: the last base64 symbol carries 4 spare bits.
        let canonical = "eyJhIjoxfQ";
        let lenient = "eyJhIjoxfR"; // same bytes, non-zero spare bits
        for h in [canonical, lenient] {
            assert_eq!(URL_SAFE_LENIENT.decode(h).unwrap(), br#"{"a":1}"#, "{h}");
        }
    }

    fn hevc_profile(conditions: &Value) -> DeviceProfile {
        DeviceProfile::parse(Some(&header(&json!({
            "containers": ["mp4"], "videoCodecs": ["hevc"], "audioCodecs": ["aac"],
            "codecProfiles": [{"type": "Video", "codec": " HEVC ", "conditions": conditions}],
        }))))
    }

    #[test]
    fn conditions_gate_a_claimed_codec() {
        let p = hevc_profile(&json!([
            {"property": "VideoBitDepth", "condition": "LessThanEqual", "value": "8"},
            {"property": "VideoProfile", "condition": "EqualsAny", "value": "main | main 10"},
        ]));
        let ok = video(Some(8), Some("Main"));
        let deep = video(Some(10), Some("Main 10"));
        assert!(p.codec_conditions_met(StreamKind::Video, Some("HEVC (Main)"), Some(&ok)));
        assert!(!p.codec_conditions_met(StreamKind::Video, Some("HEVC (Main 10)"), Some(&deep)));
        // Another codec, or an audio stream, is unconstrained.
        assert!(p.codec_conditions_met(StreamKind::Video, Some("H.264"), Some(&deep)));
        assert!(p.codec_conditions_met(StreamKind::Audio, Some("hevc"), None));
    }

    #[test]
    fn unresolvable_properties_fail_closed_unless_optional() {
        let required = hevc_profile(&json!([
            {"property": "videoBitDepth", "condition": "equals", "value": "8"}]));
        let optional = hevc_profile(&json!([
            {"property": "videoBitDepth", "condition": "equals", "value": "8", "isRequired": false}]));
        let unknown = video(None, None);
        for (profile, want) in [(&required, false), (&optional, true)] {
            assert_eq!(
                profile.codec_conditions_met(StreamKind::Video, Some("hevc"), Some(&unknown)),
                want
            );
            assert_eq!(
                profile.codec_conditions_met(StreamKind::Video, Some("hevc"), None),
                want
            );
        }
    }

    #[test]
    fn numbers_parse_like_float_parse() {
        for ok in ["8", " 8 ", "-1", "+5", "8.5", "1e3", "1E-2"] {
            assert!(parse_number(ok).is_some(), "{ok}");
        }
        for bad in ["", ".5", "5.", "inf", "nan", "8x", "1_0", "e3", "1e"] {
            assert_eq!(parse_number(bad), None, "{bad}");
        }
    }

    #[test]
    fn malformed_numeric_condition_passes_only_when_optional() {
        let bad = hevc_profile(&json!([
            {"property": "width", "condition": "lessThanEqual", "value": "wide"}]));
        let s = StreamInfo {
            width: Some(1920),
            ..video(None, None)
        };
        assert!(!bad.codec_conditions_met(StreamKind::Video, Some("hevc"), Some(&s)));
        let bad_optional = hevc_profile(&json!([
            {"property": "width", "condition": "lessThanEqual", "value": "wide", "isRequired": false}]));
        assert!(bad_optional.codec_conditions_met(StreamKind::Video, Some("hevc"), Some(&s)));
    }

    #[test]
    fn ordering_a_profile_name_is_malformed() {
        let p = hevc_profile(&json!([
            {"property": "videoProfile", "condition": "greaterThanEqual", "value": "main"}]));
        assert!(!p.codec_conditions_met(
            StreamKind::Video,
            Some("hevc"),
            Some(&video(None, Some("Main")))
        ));
    }
}
