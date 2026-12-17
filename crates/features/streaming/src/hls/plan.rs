//! What ffmpeg will do to an HLS session's streams, decided once
//! (`Mydia.Streaming.StreamPlan.for_hls/2`). Pure: the file, the request,
//! and the probed capabilities in; the plan out.

use mydia_config::Config;
use mydia_library::{PlayableFile, StreamInfo, StreamKind};
use serde_json::Value;

use crate::compat::{Hdr, Tonemap};
use crate::hls::args::{self, Accel, AccelInput, Tier};
use crate::hls::hwaccel::HwCaps;
use crate::hls::tonemap::TonemapMethod;
use crate::settings;

/// The request side of a plan.
#[derive(Debug, Clone, Copy)]
pub struct PlanInput<'a> {
    /// The client's total bitrate cap, kbps (`max_bitrate`).
    pub max_bitrate_kbps: Option<i64>,
    /// The **effective** height ceiling: [`effective_max_height`] of the
    /// request and `streaming.max_transcode_height`.
    pub max_height: Option<i64>,
    /// The mapped audio stream's container index, `hls::audio::select`'s
    /// answer (`None`: no `-map`, ffmpeg's implicit choice).
    pub audio_index: Option<usize>,
    pub hw: &'a HwCaps,
    pub tonemap: &'a Tonemap,
}

/// The plan of one HLS encode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamPlan {
    /// Re-encode video (else `-c:v copy`).
    pub encode_video: bool,
    /// Re-encode audio to stereo AAC (else `-c:a copy`).
    pub encode_audio: bool,
    /// The effective height ceiling the scale filter clamps to.
    pub max_height: Option<i64>,
    /// The output size as ffmpeg will write it (the source's for a copy;
    /// the width is an estimate, as Elixir's dashboard shows it).
    pub scale_width: Option<i64>,
    pub scale_height: Option<i64>,
    /// The video bitrate, kbps: the cap minus the audio budget, at least 100.
    pub bitrate: Option<i64>,
    pub tonemap: Option<TonemapMethod>,
    /// The encode arguments; `None` for a video copy.
    pub accel: Option<Accel>,
    pub audio_index: Option<usize>,
    /// `media_files.codec`, and the mapped audio stream's codec (else
    /// `media_files.audio_codec`).
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
}

impl StreamPlan {
    /// `StreamPlan.for_hls/2` under the default `transcode_policy`
    /// (`:copy_when_compatible`) with no explicit codec overrides.
    pub fn new(file: &PlayableFile, input: PlanInput<'_>) -> Self {
        let encode_video = encodes_video(
            file,
            input.max_bitrate_kbps,
            input.max_height,
            *input.tonemap,
        );
        let (from_width, from_height) = source_dimensions(file);
        let (scale_width, scale_height) =
            output_dimensions(encode_video, from_width, from_height, input.max_height);
        let bitrate = input.max_bitrate_kbps.map(video_bitrate_kbps);
        let accel = encode_video.then(|| {
            args::accel(
                input.hw,
                &AccelInput {
                    source_codec: file.video_codec.as_deref(),
                    hdr: Hdr::of(file),
                    tonemap: *input.tonemap,
                    max_height: input.max_height,
                    video_bitrate_kbps: bitrate,
                },
            )
        });

        let selected = input
            .audio_index
            .and_then(|index| audio_stream(file, index));
        let audio_codec = selected
            .and_then(|s| s.codec.clone())
            .or_else(|| file.audio_codec.clone());
        let encode_audio = !copyable_audio_codec(audio_codec.as_deref());

        Self {
            encode_video,
            encode_audio,
            max_height: input.max_height,
            scale_width,
            scale_height,
            bitrate,
            tonemap: accel.as_ref().and_then(|a| a.tonemap),
            accel,
            audio_index: input.audio_index,
            video_codec: file.video_codec.clone(),
            audio_codec,
        }
    }

    /// `StreamPlan.for_remux/2`: the plan of an fMP4 remux. Video is always
    /// copied; audio is re-encoded when the mapped stream is not AAC (this
    /// crate's remux policy, as `remux::stream_watched` actually runs it).
    pub fn for_remux(
        file: &PlayableFile,
        audio_index: Option<usize>,
        transcode_audio: bool,
    ) -> Self {
        let (from_width, from_height) = source_dimensions(file);
        let selected = audio_index.and_then(|index| audio_stream(file, index));
        let audio_codec = selected
            .and_then(|s| s.codec.clone())
            .or_else(|| file.audio_codec.clone());
        Self {
            encode_video: false,
            encode_audio: transcode_audio,
            max_height: None,
            scale_width: from_width,
            scale_height: from_height,
            bitrate: None,
            tonemap: None,
            accel: None,
            audio_index,
            video_codec: file.video_codec.clone(),
            audio_codec,
        }
    }

    /// The encode tier, `None` for a video copy.
    pub fn tier(&self) -> Option<Tier> {
        self.accel.as_ref().map(|a| a.tier)
    }
}

/// `FfmpegHlsTranscoder.effective_max_height/1` with the configured ceiling
/// given: the lower of the two, either may be absent.
pub fn effective_max_height_with(requested: Option<i64>, cap: Option<i64>) -> Option<i64> {
    match (requested, cap) {
        (Some(h), Some(c)) => Some(h.min(c)),
        (h, c) => h.or(c),
    }
}

/// `effective_max_height/1`: the request against
/// `streaming.max_transcode_height`.
pub fn effective_max_height(config: &Config, requested: Option<i64>) -> Option<i64> {
    let cap = match config.typed(&settings::MAX_TRANSCODE_HEIGHT) {
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    };
    effective_max_height_with(requested, cap)
}

/// `StreamPlan.encodes_video?/4`: a bitrate cap, a real downscale, an HDR
/// source this server can tonemap, or a codec other than H.264.
/// `max_height` must already be the effective one.
pub fn encodes_video(
    file: &PlayableFile,
    max_bitrate: Option<i64>,
    max_height: Option<i64>,
    tonemap: Tonemap,
) -> bool {
    max_bitrate.is_some()
        || downscaling(file, max_height)
        || tonemaps(file, tonemap)
        || !copyable_video_codec(file.video_codec.as_deref())
}

fn tonemaps(file: &PlayableFile, tonemap: Tonemap) -> bool {
    let hdr = Hdr::of(file);
    !hdr.is_sdr() && tonemap.can_tonemap(&hdr)
}

fn downscaling(file: &PlayableFile, max_height: Option<i64>) -> bool {
    match (max_height, source_dimensions(file).1) {
        (Some(h), Some(source)) => h < source,
        _ => false,
    }
}

/// `StreamPlan.copyable_video_codec?/1`. Compared against the stored codec
/// as Elixir does, so a display name (`H.264 (High)`) is not copyable.
pub fn copyable_video_codec(codec: Option<&str>) -> bool {
    codec.is_some_and(|c| matches!(c.to_lowercase().as_str(), "h264" | "avc" | "avc1"))
}

/// `StreamPlan.copyable_audio_codec?/1`.
pub fn copyable_audio_codec(codec: Option<&str>) -> bool {
    codec.is_some_and(|c| matches!(c.to_lowercase().as_str(), "aac" | "mp4a"))
}

/// `source_dimensions/1`: the first video stream's size when it has both,
/// else `metadata.width`/`height`.
pub fn source_dimensions(file: &PlayableFile) -> (Option<i64>, Option<i64>) {
    let video = file
        .streams
        .as_deref()
        .and_then(|s| s.iter().find(|s| s.kind == Some(StreamKind::Video)));
    match video {
        Some(StreamInfo {
            width: Some(w),
            height: Some(h),
            ..
        }) => (Some(*w), Some(*h)),
        _ => (file.width, file.height),
    }
}

fn audio_stream(file: &PlayableFile, index: usize) -> Option<&StreamInfo> {
    file.streams.as_deref()?.iter().find(|s| {
        s.kind == Some(StreamKind::Audio)
            && s.index.and_then(|i| usize::try_from(i).ok()) == Some(index)
    })
}

/// An encode is bounded by the ceiling, its height rounded down to even
/// as the scale expression does; the width follows the aspect ratio,
/// rounded to even.
fn output_dimensions(
    encode: bool,
    width: Option<i64>,
    height: Option<i64>,
    max_height: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    let Some(from_height) = height.filter(|_| encode) else {
        return (width, height);
    };
    match max_height {
        Some(max) if max < from_height => {
            let to = even_floor(max);
            (width.map(|w| round_even(w, from_height, to)), Some(to))
        }
        _ => (width, Some(even_floor(from_height))),
    }
}

fn even_floor(value: i64) -> i64 {
    // Elixir's `div/2` truncates toward zero.
    2 * (value / 2)
}

/// `2 * round(w * h / from_h / 2)`, rounding half away from zero.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "pixel dimensions are far below 2^52"
)]
fn round_even(width: i64, from_height: i64, height: i64) -> i64 {
    let scaled = width as f64 * height as f64 / from_height as f64;
    2 * (scaled / 2.0).round() as i64
}

/// The audio budget comes out of the cap before the video encoder sees it.
fn video_bitrate_kbps(max_bitrate: i64) -> i64 {
    (max_bitrate - args::AUDIO_BITRATE_KBPS).max(100)
}
