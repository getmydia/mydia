//! HLS stream plan, ffmpeg arguments and the FULL playlist against golden
//! vectors produced by the Elixir modules themselves:
//! `tests/fixtures/hls_args.json` is written by
//! `parity/elixir/gen-hls-args-fixtures.exs`, which calls
//! `FfmpegHlsTranscoder.build_ffmpeg_args/3` (plan by `StreamPlan.for_hls/2`,
//! encode arguments by `HardwareAccel.Args.build/2`) and
//! `SegmentPlan.playlist/1` at 870a9ecb0. Each Elixir input file there is
//! `file/3` here: video stream 0 and an English 6-channel audio stream 1.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use mydia_config::{LoadOptions, load};
use mydia_db::harness::{TestDb, backends};
use mydia_library::{PlayableFile, StreamInfo, StreamKind};
use mydia_streaming::compat::Tonemap;
use mydia_streaming::hls::args::{self, PlaylistMode, Seek, Tier};
use mydia_streaming::hls::audio;
use mydia_streaming::hls::hwaccel::{Backend, Codec, HwCaps};
use mydia_streaming::hls::plan::{self, PlanInput, StreamPlan};
use mydia_streaming::hls::segments::{self, SegmentPlan};
use mydia_streaming::hls::tonemap::TonemapMethod;
use serde_json::Value;
use uuid::Uuid;

static FIXTURE: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("fixtures/hls_args.json")).expect("fixture parses")
});

fn golden(case: &str) -> Vec<OsString> {
    FIXTURE["args"][case]
        .as_array()
        .unwrap_or_else(|| panic!("no golden case {case}"))
        .iter()
        .map(|v| OsString::from(v.as_str().unwrap()))
        .collect()
}

/// The Elixir script's `file/3`.
fn file(codec: &str, audio: &str) -> PlayableFile {
    sized(codec, audio, 1920, 1080)
}

fn sized(codec: &str, audio: &str, width: i64, height: i64) -> PlayableFile {
    PlayableFile {
        id: Uuid::new_v4(),
        media_item_id: None,
        episode_id: None,
        local_path: Some(PathBuf::from("/media/in.mkv")),
        relative_path: Some("in.mkv".to_owned()),
        library_root: None,
        size: None,
        container: Some("mkv".to_owned()),
        format_name: None,
        resolution: None,
        video_codec: Some(codec.to_owned()),
        audio_codec: Some(audio.to_owned()),
        width: Some(width),
        height: Some(height),
        bitrate: None,
        duration: Some(600.0),
        hdr_format: None,
        dolby_vision_profile: None,
        dolby_vision_bl_compat_id: None,
        streams: Some(vec![
            StreamInfo {
                index: Some(0),
                kind: Some(StreamKind::Video),
                codec: Some(codec.to_owned()),
                width: Some(width),
                height: Some(height),
                ..StreamInfo::default()
            },
            StreamInfo {
                index: Some(1),
                kind: Some(StreamKind::Audio),
                codec: Some(audio.to_owned()),
                language: Some("eng".to_owned()),
                channels: Some(6),
                ..StreamInfo::default()
            },
        ]),
        mtime: None,
    }
}

fn hdr(mut f: PlayableFile, format: Option<&str>, dv: Option<i32>) -> PlayableFile {
    f.hdr_format = format.map(str::to_owned);
    f.dolby_vision_profile = dv;
    f
}

fn software() -> HwCaps {
    HwCaps::software("test")
}

/// The Elixir script's `@vaapi`.
fn vaapi() -> HwCaps {
    HwCaps {
        backend: Some(Backend::Vaapi),
        device: Some("/dev/dri/renderD128".to_owned()),
        encoders: vec![Codec::H264],
        decode_profiles: vec![Codec::H264, Codec::Hevc],
        reason: None,
    }
}

const fn tm(zscale: bool, libplacebo: bool, vaapi: bool) -> Tonemap {
    Tonemap {
        zscale,
        libplacebo,
        vaapi,
    }
}

struct Req {
    bitrate: Option<i64>,
    height: Option<i64>,
    hw: HwCaps,
    tonemap: Tonemap,
}

impl Default for Req {
    fn default() -> Self {
        Self {
            bitrate: None,
            height: None,
            hw: software(),
            tonemap: Tonemap::NONE,
        }
    }
}

/// The audio index exactly as Elixir picks it: the operator default
/// `["original", "en"]` with nothing else, which selects stream 1.
fn plan_for(f: &PlayableFile, req: &Req) -> StreamPlan {
    let audio_index = audio::select(f, None, None, &["original".into(), "en".into()], false);
    assert_eq!(audio_index, Some(1));
    StreamPlan::new(
        f,
        PlanInput {
            max_bitrate_kbps: req.bitrate,
            max_height: req.height,
            audio_index,
            hw: &req.hw,
            tonemap: &req.tonemap,
        },
    )
}

fn hls(plan: &StreamPlan, start: u32, seek: Option<Seek>, mode: PlaylistMode) -> Vec<OsString> {
    args::hls(
        plan,
        "/media/in.mkv",
        Path::new("/tmp/hls/s1"),
        start,
        seek,
        mode,
    )
}

// Elixir: build_ffmpeg_args(media_file: hevc/aac, max_bitrate: 3000,
// max_height: 720, software, Tonemap.none()) -> fixture "software_transcode".
#[test]
fn software_transcode_args_match_elixir() {
    let f = file("hevc", "aac");
    let plan = plan_for(
        &f,
        &Req {
            bitrate: Some(3000),
            height: Some(720),
            ..Req::default()
        },
    );
    assert!(plan.encode_video && !plan.encode_audio);
    assert_eq!(plan.bitrate, Some(2872));
    assert_eq!(
        (plan.scale_width, plan.scale_height),
        (Some(1280), Some(720))
    );
    assert_eq!(plan.tier(), Some(Tier::Software));
    assert_eq!(
        hls(&plan, 0, None, PlaylistMode::Window),
        golden("software_transcode")
    );

    // Elixir: hevc/eac3, start_position: 95, no cap -> CRF and AAC encode
    // ("software_crf_window_resume").
    let plan = plan_for(&file("hevc", "eac3"), &Req::default());
    assert!(plan.encode_audio);
    assert_eq!(
        hls(&plan, 0, Some(Seek::Position(95)), PlaylistMode::Window),
        golden("software_crf_window_resume")
    );
}

// Elixir: h264/aac, start_position: 100, start_number: 25,
// absolute_timestamps: true, grid_aligned: false -> "copy_video_aac_audio_full".
#[test]
fn copy_video_aac_audio_args_match_elixir() {
    let plan = plan_for(&file("h264", "aac"), &Req::default());
    assert!(!plan.encode_video && !plan.encode_audio);
    assert_eq!(plan.accel, None);
    assert_eq!(plan.tier(), None);
    assert_eq!(
        hls(&plan, 25, Some(Seek::Position(100)), PlaylistMode::Full),
        golden("copy_video_aac_audio_full")
    );
}

// Elixir: seek_keyframe: 27.5 on an encoded hevc source with copied AAC
// ("seek_pinned_keyframe_encode", -ss 27.700 and -copypriorss:a 0);
// seek_keyframe: 20.0 on a full copy ("seek_pinned_keyframe_copy", no
// -copypriorss); seek_keyframe: 0.0 ("seek_keyframe_zero", no -ss).
#[test]
fn seek_pinned_keyframe_args() {
    let encode = plan_for(&file("hevc", "aac"), &Req::default());
    assert_eq!(
        hls(&encode, 0, Some(Seek::Keyframe(27.5)), PlaylistMode::Window),
        golden("seek_pinned_keyframe_encode")
    );
    let copy = plan_for(&file("h264", "aac"), &Req::default());
    assert_eq!(
        hls(&copy, 0, Some(Seek::Keyframe(20.0)), PlaylistMode::Window),
        golden("seek_pinned_keyframe_copy")
    );
    assert_eq!(
        hls(&copy, 0, Some(Seek::Keyframe(0.0)), PlaylistMode::Window),
        golden("seek_keyframe_zero")
    );
}

// Elixir: hevc/aac on @vaapi (decodes h264+hevc), max_bitrate: 3000,
// max_height: 720, start_position: 40, start_number: 10, FULL
// (absolute_timestamps + grid_aligned) -> "vaapi_full".
#[test]
fn vaapi_full_args_match_elixir() {
    let plan = plan_for(
        &file("hevc", "aac"),
        &Req {
            bitrate: Some(3000),
            height: Some(720),
            hw: vaapi(),
            ..Req::default()
        },
    );
    assert_eq!(plan.tier(), Some(Tier::FullHardware));
    assert_eq!(
        hls(&plan, 10, Some(Seek::Position(40)), PlaylistMode::Full),
        golden("vaapi_full")
    );
}

// Elixir: av1/eac3 on @vaapi (cannot decode av1), no cap -> hybrid tier,
// CQP, AAC encode ("vaapi_hybrid").
#[test]
fn vaapi_hybrid_args_match_elixir() {
    let plan = plan_for(
        &file("av1", "eac3"),
        &Req {
            hw: vaapi(),
            ..Req::default()
        },
    );
    assert_eq!(plan.tier(), Some(Tier::Hybrid));
    assert_eq!(
        hls(&plan, 0, None, PlaylistMode::Window),
        golden("vaapi_hybrid")
    );
}

// Elixir fixtures: "hdr10_zscale" (4K HDR10, max_height 1080, zscale +
// libplacebo available), "hlg_zscale_h264" (an H.264 HLG source still
// encodes to tonemap), "dv5_libplacebo" (DV profile 5 on @vaapi: libplacebo
// forces the software tier and adds -init_hw_device vulkan),
// "hdr10_vaapi_tonemap" (full hardware tier with tonemap_vaapi), and
// "hdr10_untonemappable_copies" (no tonemap capability: H.264 HDR10 copies).
#[test]
fn hdr_tonemap_software_chain_matches_elixir() {
    type Case = (
        &'static str,
        PlayableFile,
        Req,
        Option<TonemapMethod>,
        Option<Tier>,
    );
    let cases: [Case; 5] = [
        (
            "hdr10_zscale",
            hdr(sized("hevc", "aac", 3840, 2160), Some("hdr10"), None),
            Req {
                height: Some(1080),
                tonemap: tm(true, true, false),
                ..Req::default()
            },
            Some(TonemapMethod::Zscale),
            Some(Tier::Software),
        ),
        (
            "hlg_zscale_h264",
            hdr(file("h264", "aac"), Some("hlg"), None),
            Req {
                tonemap: tm(true, false, false),
                ..Req::default()
            },
            Some(TonemapMethod::Zscale),
            Some(Tier::Software),
        ),
        (
            "dv5_libplacebo",
            hdr(file("hevc", "aac"), None, Some(5)),
            Req {
                bitrate: Some(8000),
                hw: vaapi(),
                tonemap: tm(true, true, true),
                ..Req::default()
            },
            Some(TonemapMethod::Libplacebo),
            Some(Tier::Software),
        ),
        (
            "hdr10_vaapi_tonemap",
            hdr(file("hevc", "aac"), Some("hdr10"), None),
            Req {
                hw: vaapi(),
                tonemap: tm(true, false, true),
                ..Req::default()
            },
            Some(TonemapMethod::Vaapi),
            Some(Tier::FullHardware),
        ),
        (
            "hdr10_untonemappable_copies",
            hdr(file("h264", "aac"), Some("hdr10"), None),
            Req::default(),
            None,
            None,
        ),
    ];
    for (case, f, req, method, tier) in cases {
        let plan = plan_for(&f, &req);
        assert_eq!((plan.tonemap, plan.tier()), (method, tier), "{case}");
        assert_eq!(
            hls(&plan, 0, None, PlaylistMode::Window),
            golden(case),
            "{case}"
        );
    }
}

// Elixir: effective_max_height/1 under runtime config
// max_transcode_height 480 / 2160 / 1080 -> fixtures "cap_480_request_720",
// "cap_480_no_request", "cap_2160_request_720", "cap_1080_no_request_copies"
// (a cap at the source height is no downscale, so H.264 still copies).
#[tokio::test]
async fn max_transcode_height_caps_request() {
    let cases = [
        (Some("480"), Some(720), Some(480), "cap_480_request_720"),
        (Some("480"), None, Some(480), "cap_480_no_request"),
        (Some("2160"), Some(720), Some(720), "cap_2160_request_720"),
        (Some("1080"), None, Some(1080), "cap_1080_no_request_copies"),
        (None, Some(720), Some(720), "cap_2160_request_720"),
    ];
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        for (cap, requested, effective, case) in cases {
            let opts = LoadOptions {
                config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
                env: cap
                    .map(|c| HashMap::from([("MAX_TRANSCODE_HEIGHT".to_owned(), c.to_owned())]))
                    .unwrap_or_default(),
            };
            let config = load(&opts, db.db()).await.unwrap();
            let height = plan::effective_max_height(&config, requested);
            assert_eq!(height, effective, "{backend:?} {case}");
            let plan = plan_for(
                &file("h264", "aac"),
                &Req {
                    height,
                    ..Req::default()
                },
            );
            assert_eq!(
                hls(&plan, 0, None, PlaylistMode::Window),
                golden(case),
                "{backend:?} {case}"
            );
        }
    }
}

// Elixir: SegmentPlan.playlist(SegmentPlan.build(d)) for d in
// [10.0, 12.0, 3.5, 4.0000001].
#[test]
fn full_playlist_uniform_4s_with_endlist() {
    for case in FIXTURE["playlists"].as_array().unwrap() {
        let duration = case["duration"].as_f64().unwrap();
        assert_eq!(
            SegmentPlan::build(duration)
                .map(|plan| plan.playlist())
                .as_deref(),
            case["playlist"].as_str(),
            "{duration}"
        );
    }
    assert_eq!(SegmentPlan::build(0.0).map(|plan| plan.count), None);
    assert_eq!(SegmentPlan::build(f64::NAN).map(|plan| plan.count), None);

    let plan = SegmentPlan::build(10.0).unwrap();
    assert_eq!(plan.count, 3);
    assert_eq!(plan.index_for_time(-5.0), 0);
    assert_eq!(plan.index_for_time(7.9), 1);
    assert_eq!(plan.index_for_time(400.0), 2);
    assert!((plan.start_time(2) - 8.0).abs() < f64::EPSILON);
    assert_eq!(segments::segment_name(42), "segment_00042.ts");
    assert_eq!(segments::index_from_name("segment_00042.ts"), Some(42));
    assert_eq!(segments::index_from_name("segment_0042.ts"), None);
    assert_eq!(segments::index_from_name("sub.vtt"), None);
}
