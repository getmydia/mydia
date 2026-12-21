//! ffmpeg arguments of an HLS session, argument for argument as
//! `FfmpegHlsTranscoder.build_ffmpeg_args/3` (`ffmpeg_hls_transcoder.ex:619-837`)
//! and the encode arguments of `HardwareAccel.Args.build/2`.

use std::ffi::OsString;
use std::path::Path;

use crate::compat::{Hdr, Tonemap};
use crate::hls::hwaccel::{Codec, HwCaps};
use crate::hls::plan::StreamPlan;
use crate::hls::segments::SEGMENT_SECONDS;
use crate::hls::tonemap::{self, TonemapMethod};

/// `-qp` of an unmetered VAAPI encode (`@vaapi_qp`).
const VAAPI_QP: u32 = 23;

/// Audio budget, kbps, of an encoded audio stream (`@audio_bitrate_kbps`).
pub const AUDIO_BITRATE_KBPS: i64 = 128;

/// An input seek pulled back by B-frame delay lands a GOP early on MKV;
/// this margin past a pinned keyframe clears it
/// (`@keyframe_seek_margin_seconds`).
const KEYFRAME_SEEK_MARGIN: f64 = 0.2;

/// Where the encode runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Software,
    /// Software decode, hardware encode (`hwupload`).
    Hybrid,
    FullHardware,
}

impl Tier {
    /// Elixir's atom name, for logs.
    pub fn name(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::Hybrid => "hybrid",
            Self::FullHardware => "full_hardware",
        }
    }
}

/// The encode arguments that differ between software and hardware
/// (`HardwareAccel.Args`): `input` precedes `-i`, `video` replaces
/// `-c:v copy`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accel {
    pub tier: Tier,
    pub tonemap: Option<TonemapMethod>,
    pub input: Vec<String>,
    pub video: Vec<String>,
}

/// What `Args.build/2` reads besides the capabilities.
#[derive(Debug, Clone)]
pub struct AccelInput<'a> {
    /// `media_files.codec`.
    pub source_codec: Option<&'a str>,
    pub hdr: Hdr,
    pub tonemap: Tonemap,
    /// The effective output height ceiling.
    pub max_height: Option<i64>,
    pub video_bitrate_kbps: Option<i64>,
}

/// `crf` and `preset` the HLS plan always passes (`StreamPlan.for_hls/2`:
/// `veryfast`, not x264's `medium`: a live encode a player waits on).
const CRF: u32 = 23;
const PRESET: &str = "veryfast";

/// `Args.build/2`. HDR is tonemapped whenever a method exists; zscale and
/// libplacebo run on the CPU or Vulkan, so they force the software tier.
pub fn accel(caps: &HwCaps, input: &AccelInput<'_>) -> Accel {
    accel_with_preset(caps, input, PRESET)
}

/// [`accel`] with an x264 `preset` (software tier only): offline download
/// transcodes pass `medium` where a live HLS encode uses `veryfast`.
pub fn accel_with_preset(caps: &HwCaps, input: &AccelInput<'_>, preset: &str) -> Accel {
    let hw_tier = tier(caps, input.source_codec);
    let method = tonemap::method(&input.tonemap, &input.hdr, hw_tier);
    let tier = if matches!(
        method,
        Some(TonemapMethod::Zscale | TonemapMethod::Libplacebo)
    ) {
        Tier::Software
    } else {
        hw_tier
    };
    let mut video = codec_args(tier, preset);
    video.extend(filter_args(tier, method, input.max_height, &input.hdr));
    video.extend(rate_control_args(tier, input.video_bitrate_kbps));
    Accel {
        tier,
        tonemap: method,
        input: input_args(tier, caps.device.as_deref().unwrap_or(""), method),
        video,
    }
}

/// A device that cannot encode H.264 is useless here, so it degrades to
/// software rather than hybrid.
fn tier(caps: &HwCaps, source: Option<&str>) -> Tier {
    if !caps.accelerated() || !caps.can_encode(Codec::H264) {
        Tier::Software
    } else if caps.can_decode(source) {
        Tier::FullHardware
    } else {
        Tier::Hybrid
    }
}

fn input_args(tier: Tier, device: &str, method: Option<TonemapMethod>) -> Vec<String> {
    match tier {
        Tier::Software if method == Some(TonemapMethod::Libplacebo) => {
            strings(&["-init_hw_device", "vulkan"])
        }
        Tier::Software => Vec::new(),
        Tier::FullHardware => strings(&[
            "-hwaccel",
            "vaapi",
            "-hwaccel_device",
            device,
            "-hwaccel_output_format",
            "vaapi",
        ]),
        // hwupload needs a filter device, which -hwaccel alone does not set.
        Tier::Hybrid => vec![
            "-init_hw_device".to_owned(),
            format!("vaapi=hw:{device}"),
            "-filter_hw_device".to_owned(),
            "hw".to_owned(),
        ],
    }
}

fn codec_args(tier: Tier, preset: &str) -> Vec<String> {
    match tier {
        Tier::Software => strings(&[
            "-c:v",
            "libx264",
            "-preset",
            preset,
            "-pix_fmt",
            "yuv420p",
            "-profile:v",
            "high",
            "-g",
            "60",
            "-bf",
            "0",
        ]),
        // No -preset (VAAPI has none), no -pix_fmt (the filter sets nv12).
        Tier::Hybrid | Tier::FullHardware => strings(&[
            "-c:v",
            "h264_vaapi",
            "-profile:v",
            "high",
            "-g",
            "60",
            "-bf",
            "0",
        ]),
    }
}

fn filter_args(
    tier: Tier,
    method: Option<TonemapMethod>,
    height: Option<i64>,
    hdr: &Hdr,
) -> Vec<String> {
    let h = height_expression(height);
    let vf = match (tier, method) {
        (Tier::Software, Some(m @ (TonemapMethod::Zscale | TonemapMethod::Libplacebo)))
        | (Tier::FullHardware, Some(m @ TonemapMethod::Vaapi)) => {
            tonemap::filter_chain(m, height, hdr)
        }
        (Tier::Software, _) => format!("scale=-2:{h}"),
        (Tier::FullHardware, _) => format!("scale_vaapi=w=-2:h={h}:format=nv12"),
        (Tier::Hybrid, _) => format!("scale=-2:{h},format=nv12,hwupload"),
    };
    vec!["-vf".to_owned(), vf]
}

/// `Args.height_expression/1`: `min(h, ih)` never upscales, `2*trunc(../2)`
/// rounds down to even (libx264 yuv420p refuses odd heights). The comma is
/// escaped for the filtergraph; there is no shell.
pub fn height_expression(height: Option<i64>) -> String {
    match height {
        Some(h) if h > 0 => format!("2*trunc(min({h}\\,ih)/2)"),
        Some(h) => {
            tracing::warn!(
                "Ignoring a non-positive transcode height ceiling ({h}); \
                 encoding at the source resolution"
            );
            "2*trunc(ih/2)".to_owned()
        }
        None => "2*trunc(ih/2)".to_owned(),
    }
}

/// CRF is software-only; hardware rate-controls with `-qp` (unmetered) or
/// VBR at the cap.
fn rate_control_args(tier: Tier, kbps: Option<i64>) -> Vec<String> {
    match (tier, kbps) {
        (Tier::Software, None) => vec!["-crf".to_owned(), CRF.to_string()],
        (Tier::Software, Some(k)) => vec![
            "-b:v".to_owned(),
            format!("{k}k"),
            "-maxrate".to_owned(),
            format!("{k}k"),
            "-bufsize".to_owned(),
            format!("{}k", k * 2),
        ],
        (_, None) => vec![
            "-rc_mode".to_owned(),
            "CQP".to_owned(),
            "-qp".to_owned(),
            VAAPI_QP.to_string(),
        ],
        (_, Some(k)) => vec![
            "-rc_mode".to_owned(),
            "VBR".to_owned(),
            "-b:v".to_owned(),
            format!("{k}k"),
            "-maxrate".to_owned(),
            format!("{k}k"),
            "-bufsize".to_owned(),
            format!("{}k", k * 2),
        ],
    }
}

/// Where the encoder starts (`seek_args/2`, input seeking: `-ss` before
/// `-i`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Seek {
    /// A whole-second position; 0 needs no seek.
    Position(u64),
    /// A pinned keyframe (`KeyframeLocator`): seeks 0.2 s past it; a
    /// keyframe at or before 0 needs no seek.
    Keyframe(f64),
}

fn seek_args(seek: Option<Seek>) -> Vec<String> {
    match seek {
        Some(Seek::Keyframe(k)) if k > 0.0 => {
            vec!["-ss".to_owned(), format!("{:.3}", k + KEYFRAME_SEEK_MARGIN)]
        }
        Some(Seek::Position(p)) if p > 0 => vec!["-ss".to_owned(), p.to_string()],
        _ => Vec::new(),
    }
}

/// The session's playlist mode (`HlsSession` `playlist_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistMode {
    /// The synthetic FULL playlist: absolute timestamps (`-copyts`), and
    /// keyframes forced onto the 4 s grid when video is encoded.
    Full,
    /// The windowed playlist: timestamps near zero, no forced grid.
    Window,
}

/// The ffmpeg arguments of an HLS encode of `input` (a local path or a
/// presigned URL) into `dir`
/// (`index.m3u8`, `segment_%05d.ts` numbered from `start_number`).
/// `absolute_timestamps` and `grid_aligned` follow from `mode` as
/// `HlsSession` derives them (`grid_aligned?/4`: FULL and video encoded).
pub fn hls(
    plan: &StreamPlan,
    input: &str,
    dir: &Path,
    start_number: u32,
    seek: Option<Seek>,
    mode: PlaylistMode,
) -> Vec<OsString> {
    let seek_flags = seek_args(seek);
    let mut args: Vec<OsString> = seek_flags.iter().map(OsString::from).collect();
    if let Some(accel) = plan.accel.as_ref() {
        args.extend(accel.input.iter().map(OsString::from));
    }
    args.push("-i".into());
    args.push(input.into());

    if let Some(index) = plan.audio_index {
        args.extend(["-map", "0:V:0?", "-map"].map(OsString::from));
        args.push(format!("0:{index}?").into());
    }

    match plan.accel.as_ref() {
        Some(accel) if plan.encode_video => args.extend(accel.video.iter().map(OsString::from)),
        _ => args.extend(["-c:v", "copy"].map(OsString::from)),
    }

    if plan.encode_audio {
        args.extend(["-c:a", "aac", "-b:a"].map(OsString::from));
        args.push(format!("{AUDIO_BITRATE_KBPS}k").into());
        args.extend(["-ar", "48000", "-ac", "2"].map(OsString::from));
    } else {
        args.extend(["-c:a", "copy"].map(OsString::from));
        // Copied audio never reaches a decoder, so an input seek would start
        // it at the keyframe before the target; drop those packets. Never
        // for copied video, which starts on that keyframe too.
        if !seek_flags.is_empty() && plan.encode_video {
            args.extend(["-copypriorss:a", "0"].map(OsString::from));
        }
    }

    if mode == PlaylistMode::Full && plan.encode_video {
        args.push("-force_key_frames".into());
        args.push(format!("expr:gte(t,n_forced*{SEGMENT_SECONDS})").into());
    }
    if mode == PlaylistMode::Full {
        args.extend(["-copyts", "-muxdelay", "0", "-muxpreload", "0"].map(OsString::from));
    }

    args.extend(["-f", "hls", "-hls_time"].map(OsString::from));
    args.push(SEGMENT_SECONDS.to_string().into());
    args.extend(["-hls_list_size", "0", "-start_number"].map(OsString::from));
    args.push(start_number.to_string().into());
    args.extend(["-hls_flags", "temp_file", "-hls_segment_filename"].map(OsString::from));
    args.push(output_file(dir, "segment_%05d.ts"));
    args.extend(["-progress", "pipe:1", "-loglevel", "info"].map(OsString::from));
    args.push(output_file(dir, "index.m3u8"));
    args
}

/// An ffmpeg output path in the session directory. On Windows it is written
/// with `/` (which ffmpeg accepts), so the arguments are the same on every
/// OS; elsewhere the directory's bytes are kept as they are.
fn output_file(dir: &Path, name: &str) -> OsString {
    #[cfg(windows)]
    {
        format!("{}/{name}", mydia_core::paths::to_stored(dir)).into()
    }
    #[cfg(not(windows))]
    {
        dir.join(name).into_os_string()
    }
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|&a| a.to_owned()).collect()
}
