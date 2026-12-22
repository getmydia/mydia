//! The compatibility decision (`Mydia.Streaming.Compatibility`): direct
//! play, remux to fMP4, or full transcoding, against one client's profile.

use std::path::Path;
use std::sync::RwLock;

use mydia_library::{PlayableFile, StreamInfo, StreamKind};

use crate::profile::DeviceProfile;

/// What has to happen before the bytes are playable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    DirectPlay,
    /// Codecs are fine, the container is not: stream-copy into fMP4.
    NeedsRemux,
    NeedsTranscoding,
}

/// Containers ffmpeg can repackage without transcoding. A server
/// capability, so it does not vary by client.
const REMUXABLE: [&str; 10] = [
    "mkv", "matroska", "avi", "mov", "ts", "mpegts", "m2ts", "mts", "wmv", "flv",
];

/// A file's HDR (`Mydia.Library.Hdr`): a base plus an optional Dolby Vision
/// profile. Profile 5 has no display-compatible base, so `base == None` does
/// not mean SDR; use [`Hdr::is_sdr`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Hdr {
    pub base: Option<HdrBase>,
    pub dolby_vision_profile: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdrBase {
    Hdr10,
    Hdr10Plus,
    Hlg,
}

impl Hdr {
    /// `Hdr.from_media_file/1`, over the stored columns.
    pub fn of(file: &PlayableFile) -> Self {
        Self {
            base: match file.hdr_format.as_deref() {
                Some("hdr10") => Some(HdrBase::Hdr10),
                Some("hdr10_plus") => Some(HdrBase::Hdr10Plus),
                Some("hlg") => Some(HdrBase::Hlg),
                _ => None,
            },
            dolby_vision_profile: file.dolby_vision_profile,
        }
    }

    /// `Hdr.profile_tokens/1`: most specific first, a compatible base also
    /// emitting its own token (HDR10+ also offers `hdr10`).
    pub fn tokens(&self) -> Vec<&'static str> {
        let mut tokens = Vec::new();
        if self.dolby_vision_profile.is_some() {
            tokens.push("dolby_vision");
        }
        match self.base {
            Some(HdrBase::Hdr10Plus) => tokens.extend(["hdr10+", "hdr10"]),
            Some(HdrBase::Hdr10) => tokens.push("hdr10"),
            Some(HdrBase::Hlg) => tokens.push("hlg"),
            None => {}
        }
        tokens
    }

    pub fn is_sdr(&self) -> bool {
        self.tokens().is_empty()
    }
}

/// What this server's ffmpeg can do to turn HDR into SDR
/// (`Mydia.Streaming.Tonemap`). Probed at boot by the HLS work and stored
/// with [`Tonemap::set_current`]; until then the server claims none, and HDR
/// files stay direct play, as before tonemapping existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tonemap {
    pub zscale: bool,
    pub libplacebo: bool,
    pub vaapi: bool,
}

static CURRENT: RwLock<Tonemap> = RwLock::new(Tonemap {
    zscale: false,
    libplacebo: false,
    vaapi: false,
});

impl Tonemap {
    /// A server that cannot tonemap anything.
    pub const NONE: Self = Self {
        zscale: false,
        libplacebo: false,
        vaapi: false,
    };

    /// Whether this server can produce a correct SDR picture from `hdr`.
    /// Dolby Vision profile 5 has no compatible base layer, so only
    /// libplacebo can reshape it; the rest need zscale or libplacebo.
    pub fn can_tonemap(&self, hdr: &Hdr) -> bool {
        if hdr.is_sdr() {
            true
        } else if hdr.base.is_none() {
            self.libplacebo
        } else {
            self.zscale || self.libplacebo
        }
    }

    /// The probed capability.
    pub fn current() -> Self {
        *CURRENT
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_current(tonemap: Self) {
        *CURRENT
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = tonemap;
    }
}

/// The `can_tonemap` argument of [`decide`] for the server as probed.
pub fn server_can_tonemap(file: &PlayableFile) -> bool {
    Tonemap::current().can_tonemap(&Hdr::of(file))
}

/// `check_compatibility/3`. HDR the client cannot show is
/// [`Decision::NeedsTranscoding`] when the server can tonemap it, decided
/// before the remux branch because a remux copies the HDR stream untouched.
pub fn decide(file: &PlayableFile, profile: &DeviceProfile, can_tonemap: bool) -> Decision {
    let container = container_format(file);
    if hdr_rejects(file, profile, can_tonemap) {
        Decision::NeedsTranscoding
    } else if profile.container_allowed(&container) && codecs_playable(file, profile) {
        Decision::DirectPlay
    } else if remuxable(&container) && codecs_playable(file, profile) {
        Decision::NeedsRemux
    } else {
        Decision::NeedsTranscoding
    }
}

/// [`decide`] for a raw `X-Mydia-Device-Profile` value and the server's
/// probed tonemapping (`MediaFile.directPlaySupported`).
pub fn direct_play_supported(raw_profile: Option<&str>, file: &PlayableFile) -> bool {
    decide(
        file,
        &DeviceProfile::parse(raw_profile),
        server_can_tonemap(file),
    ) == Decision::DirectPlay
}

/// `hdr_rejects?/3`: the file is HDR, the server can tonemap it, and none
/// of its tokens is in the client's `hdr_formats`. Without a tonemap
/// capability this is false: refusing direct play would only swap correct
/// HDR for a washed-out transcode.
pub fn hdr_rejects(file: &PlayableFile, profile: &DeviceProfile, can_tonemap: bool) -> bool {
    let hdr = Hdr::of(file);
    !hdr.is_sdr()
        && can_tonemap
        && hdr
            .tokens()
            .iter()
            .all(|t| !profile.hdr_formats.iter().any(|f| f == t))
}

/// `conditions_reject?/3`: the client's own conditions rule a stream out,
/// or its HDR is one the server can fix. Stream-copy candidates would hand
/// back the same bytes, so callers drop them.
pub fn conditions_reject(file: &PlayableFile, profile: &DeviceProfile, can_tonemap: bool) -> bool {
    let (video, audio) = stream_pair(file);
    !(profile.codec_conditions_met(StreamKind::Video, file.video_codec.as_deref(), video)
        && profile.codec_conditions_met(StreamKind::Audio, file.audio_codec.as_deref(), audio))
        || hdr_rejects(file, profile, can_tonemap)
}

/// The first video and first audio stream, which the `codec` and
/// `audio_codec` columns describe.
fn stream_pair(file: &PlayableFile) -> (Option<&StreamInfo>, Option<&StreamInfo>) {
    let streams = file.streams.as_deref().unwrap_or_default();
    let first = |kind| streams.iter().find(|s| s.kind == Some(kind));
    (first(StreamKind::Video), first(StreamKind::Audio))
}

fn codecs_playable(file: &PlayableFile, profile: &DeviceProfile) -> bool {
    let (video, audio) = stream_pair(file);
    let (vc, ac) = (file.video_codec.as_deref(), file.audio_codec.as_deref());
    profile.video_codec_allowed(vc)
        && profile.codec_conditions_met(StreamKind::Video, vc, video)
        && profile.audio_codec_allowed_or_absent(ac)
        && profile.codec_conditions_met(StreamKind::Audio, ac, audio)
}

fn remuxable(container: &str) -> bool {
    REMUXABLE.contains(&container.to_lowercase().as_str())
}

/// `get_container_format/1` over its three sources: the stored
/// `metadata["container"]`, the first comma-separated alias of ffprobe's
/// `metadata["format_name"]` trimmed, then the relative path's extension
/// (lowercased, `""` without one), then `"unknown"`.
pub fn container_format_from(
    container: Option<&str>,
    format_name: Option<&str>,
    relative_path: Option<&str>,
) -> String {
    if let Some(container) = container {
        return container.to_owned();
    }
    if let Some(format_name) = format_name {
        return format_name
            .split(',')
            .next()
            .unwrap_or(format_name)
            .trim()
            .to_owned();
    }
    match relative_path {
        None => "unknown".to_owned(),
        Some(path) => Path::new(path)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default(),
    }
}

/// `get_container_format/1`: the stored container, then the first
/// `format_name` alias, then the relative path's extension, else `"unknown"`.
pub fn container_format(file: &PlayableFile) -> String {
    container_format_from(
        file.container.as_deref(),
        file.format_name.as_deref(),
        file.relative_path.as_deref(),
    )
}

/// `StreamPlan.for_remux/2`'s audio decision (`remux_audio_compatible?/2`):
/// whether the mapped audio stream is re-encoded to AAC. A file with no
/// selected stream emits no `-map` and copies: ffmpeg's implicit selection
/// takes the stream the REMUX strategy was chosen from. A selected stream
/// is copied when its codec is one the client's audio allowlist accepts
/// (the browser default when no profile was sent); a selected stream with
/// no recorded codec is encoded, as `compatible_audio_codec?(nil, _)` is
/// false.
pub fn remux_audio_needs_encode(
    file: &PlayableFile,
    audio_index: Option<usize>,
    profile: &DeviceProfile,
) -> bool {
    let Some(index) = audio_index else {
        return false;
    };
    let Some(stream) = file
        .streams
        .as_deref()
        .unwrap_or_default()
        .iter()
        .find(|s| s.index == i64::try_from(index).ok())
    else {
        return false;
    };
    match stream.codec.as_deref() {
        Some(codec) => !profile.audio_codec_allowed_or_absent(Some(codec)),
        None => true,
    }
}

/// `transcoding_reason/2`, for logs.
pub fn transcoding_reason(file: &PlayableFile, profile: &DeviceProfile) -> String {
    let container = container_format(file);
    let unknown = |c: &Option<String>| c.clone().unwrap_or_else(|| "unknown".to_owned());
    if !profile.video_codec_allowed(file.video_codec.as_deref()) {
        format!("Incompatible video codec ({})", unknown(&file.video_codec))
    } else if !profile.audio_codec_allowed_or_absent(file.audio_codec.as_deref()) {
        format!("Incompatible audio codec ({})", unknown(&file.audio_codec))
    } else if !profile.container_allowed(&container) {
        format!("Incompatible container format ({container})")
    } else {
        "Unknown compatibility issue".to_owned()
    }
}

/// `remux_reason/1`, for logs.
pub fn remux_reason(file: &PlayableFile) -> String {
    format!(
        "Container ({}) requires remuxing to fMP4",
        container_format(file)
    )
}
