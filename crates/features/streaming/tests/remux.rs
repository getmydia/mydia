//! Remux to fragmented MP4 over synthesized media, and the audio track
//! selector. ffmpeg tests return early without ffmpeg
//! (`MYDIA_REQUIRE_FFMPEG=1` makes that a failure).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::body::Body;
use base64::Engine as _;
use http_body_util::BodyExt as _;
use mydia_library::files::{PlayableFile, StreamInfo, StreamKind};
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_media::{Probe, Tools, probe};
use mydia_streaming::hls::audio;
use mydia_streaming::remux::{self, Heartbeat, Watch};
use uuid::Uuid;

fn playable(path: PathBuf) -> PlayableFile {
    PlayableFile {
        id: Uuid::new_v4(),
        media_item_id: None,
        episode_id: None,
        local_path: Some(path),
        relative_path: None,
        library_root: None,
        size: None,
        container: None,
        format_name: None,
        resolution: None,
        video_codec: None,
        audio_codec: None,
        width: None,
        height: None,
        bitrate: None,
        duration: None,
        hdr_format: None,
        dolby_vision_profile: None,
        dolby_vision_bl_compat_id: None,
        streams: None,
        mtime: None,
    }
}

async fn collect(body: Body) -> Vec<u8> {
    body.collect().await.unwrap().to_bytes().to_vec()
}

async fn probe_bytes(tools: &Tools, dir: &Path, bytes: &[u8]) -> Probe {
    let out = dir.join("out.mp4");
    std::fs::write(&out, bytes).unwrap();
    probe(tools, &out, Duration::from_secs(20)).await.unwrap()
}

fn contains_box(bytes: &[u8], name: [u8; 4]) -> bool {
    bytes.windows(4).any(|w| w == name)
}

#[tokio::test]
async fn remux_mkv_produces_fragmented_mp4() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = video(dir.path(), "in", &Synth::default());
    let body = remux::stream(&tools, &playable(path), None, false, Some(2.0)).unwrap();
    let bytes = collect(body).await;
    assert!(contains_box(&bytes, *b"moof"), "no movie fragments");
    let probed = probe_bytes(&tools, dir.path(), &bytes).await;
    assert_eq!(probed.video_codec_name.as_deref(), Some("h264"));
    assert_eq!(probed.audio_codec_name.as_deref(), Some("aac"));
    assert_eq!(probed.height, Some(720));
}

#[tokio::test]
async fn remux_transcodes_ac3_audio_to_aac() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let synth = Synth {
        audio: Some("ac3"),
        ..Synth::default()
    };
    let path = video(dir.path(), "in", &synth);
    let source = probe(&tools, &path, Duration::from_secs(20)).await.unwrap();
    assert_eq!(source.audio_codec_name.as_deref(), Some("ac3"));
    let body = remux::stream(&tools, &playable(path), Some(1), true, None).unwrap();
    let probed = probe_bytes(&tools, dir.path(), &collect(body).await).await;
    assert_eq!(probed.audio_codec_name.as_deref(), Some("aac"));
    assert_eq!(probed.video_codec_name.as_deref(), Some("h264"));
}

#[tokio::test]
async fn remux_copies_flac_audio_when_the_profile_accepts_it() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let synth = Synth {
        audio: Some("flac"),
        ..Synth::default()
    };
    let path = video(dir.path(), "copy-in", &synth);
    let mut file = playable(path);
    file.streams = Some(vec![
        StreamInfo {
            index: Some(0),
            kind: Some(StreamKind::Video),
            codec: Some("h264".to_owned()),
            ..StreamInfo::default()
        },
        StreamInfo {
            index: Some(1),
            kind: Some(StreamKind::Audio),
            codec: Some("flac".to_owned()),
            channels: Some(6),
            ..StreamInfo::default()
        },
    ]);
    let profile = mydia_streaming::profile::DeviceProfile::parse(Some(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "containers": ["mkv"], "videoCodecs": ["h264"], "audioCodecs": ["flac"],
            })
            .to_string(),
        ),
    ));
    assert!(!mydia_streaming::compat::remux_audio_needs_encode(
        &file,
        Some(1),
        &profile
    ));
    let body = remux::stream(&tools, &file, Some(1), false, None).unwrap();
    let probed = probe_bytes(&tools, dir.path(), &collect(body).await).await;
    assert_eq!(probed.audio_codec_name.as_deref(), Some("flac"));
    assert_eq!(probed.video_codec_name.as_deref(), Some("h264"));
    // The browser default does not accept FLAC: the same stream is encoded.
    let browser = mydia_streaming::profile::DeviceProfile::browser_default();
    assert!(mydia_streaming::compat::remux_audio_needs_encode(
        &file,
        Some(1),
        &browser
    ));
}

/// The pids of live (not zombie) processes whose command line has `needle`.
fn live_pids(needle: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let zombie = stat
            .rsplit(')')
            .next()
            .is_some_and(|rest| rest.trim_start().starts_with('Z'));
        if !zombie && String::from_utf8_lossy(&cmdline).contains(needle) {
            pids.push(pid);
        }
    }
    pids
}

#[tokio::test]
async fn remux_client_disconnect_kills_ffmpeg() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // Several MB of output, so ffmpeg is still writing when the client leaves.
    let synth = Synth {
        seconds: 30,
        width: 1920,
        height: 1080,
        ..Synth::default()
    };
    let path = video(dir.path(), "disconnect-probe", &synth);
    let needle = path.to_str().unwrap().to_owned();
    let mut body = remux::stream(&tools, &playable(path), None, false, None).unwrap();
    assert_eq!(live_pids(&needle).len(), 1, "one ffmpeg while streaming");
    let mut read = 0;
    while read < 64 * 1024 {
        let frame = body.frame().await.unwrap().unwrap();
        read += frame.into_data().map_or(0, |d| d.len());
    }
    drop(body);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while !live_pids(&needle).is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "ffmpeg outlived the client"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn remux_heartbeat_false_ends_the_response_and_kills_ffmpeg() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let synth = Synth {
        seconds: 30,
        width: 1920,
        height: 1080,
        ..Synth::default()
    };
    let path = video(dir.path(), "halt-probe", &synth);
    let needle = path.to_str().unwrap().to_owned();
    let beats = Arc::new(AtomicUsize::new(0));
    let heartbeat: Heartbeat = {
        let beats = beats.clone();
        Arc::new(move || {
            let beats = beats.clone();
            Box::pin(async move { beats.fetch_add(1, Ordering::SeqCst) < 1 })
        })
    };
    let watch = Watch {
        heartbeat: Some(heartbeat),
        activity_interval: Duration::ZERO,
        ..Watch::default()
    };
    let body = remux::stream_watched(&tools, &playable(path), None, false, None, watch).unwrap();
    // The first beat passes, the second halts: the body ends well short of
    // the whole output.
    let bytes = collect(body).await;
    assert_eq!(beats.load(Ordering::SeqCst), 2);
    assert!(!bytes.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(live_pids(&needle).is_empty());
}

#[tokio::test]
async fn remux_stall_kills_ffmpeg() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    // A FIFO nothing writes to: ffmpeg opens it and waits, so no output.
    let fifo = dir.path().join("stall-probe.mkv");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    let needle = fifo.to_str().unwrap().to_owned();
    let watch = Watch {
        stall_timeout: Duration::from_millis(500),
        ..Watch::default()
    };
    let body = remux::stream_watched(&tools, &playable(fifo), None, false, None, watch).unwrap();
    let bytes = tokio::time::timeout(Duration::from_secs(5), collect(body))
        .await
        .expect("a stalled remux ends");
    assert!(bytes.is_empty());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(live_pids(&needle).is_empty());
}

fn audio_stream(index: i64, language: &str, channels: i64) -> StreamInfo {
    StreamInfo {
        index: Some(index),
        kind: Some(StreamKind::Audio),
        codec: Some("ac3".to_owned()),
        language: Some(language.to_owned()),
        channels: Some(channels),
        ..StreamInfo::default()
    }
}

fn with_streams(streams: Vec<StreamInfo>) -> PlayableFile {
    PlayableFile {
        streams: Some(streams),
        ..playable(PathBuf::new())
    }
}

fn langs(codes: &[&str]) -> Vec<String> {
    codes.iter().map(|c| (*c).to_owned()).collect()
}

#[test]
fn audio_selection_prefers_show_pref_and_skips_commentary() {
    let video = StreamInfo {
        index: Some(0),
        kind: Some(StreamKind::Video),
        ..StreamInfo::default()
    };
    let mut commentary = audio_stream(3, "eng", 6);
    commentary.is_commentary = Some(true);
    let mut dub_default = audio_stream(1, "rus", 6);
    dub_default.is_default = Some(true);
    let file = with_streams(vec![
        video,
        dub_default,
        audio_stream(2, "jpn", 2),
        commentary,
        audio_stream(4, "eng", 2),
    ]);
    let none: &[String] = &[];
    // Show preference beats device and config; ISO forms match across tags.
    let show = langs(&["ja"]);
    let device = langs(&["en"]);
    assert_eq!(
        audio::select(&file, Some(&show), Some(&device), &langs(&["ru"]), false),
        Some(2)
    );
    // Commentary is skipped: the English stereo track wins over the 5.1 commentary.
    assert_eq!(
        audio::select(&file, Some(&device), None, none, false),
        Some(4)
    );
    // An empty show list defers to the device, then the config.
    assert_eq!(
        audio::select(&file, Some(none), Some(&device), &langs(&["ru"]), false),
        Some(4)
    );
    assert_eq!(
        audio::select(&file, Some(none), Some(none), &langs(&["ru"]), false),
        Some(1)
    );
    // `original` is skipped; the next entry decides.
    assert_eq!(
        audio::select(&file, Some(&langs(&["original", "ja"])), None, none, false),
        Some(2)
    );
    // Nothing matches: the container default, whatever the preference.
    assert_eq!(
        audio::select(&file, Some(&langs(&["fr"])), None, none, false),
        Some(1)
    );
    // prefer_default short-circuits the preferences.
    assert_eq!(audio::select(&file, Some(&show), None, none, true), Some(1));
}

#[test]
fn audio_selection_ties_break_on_default_then_channels_then_index() {
    let mut flagged = audio_stream(2, "eng", 2);
    flagged.is_default = Some(true);
    let file = with_streams(vec![
        audio_stream(1, "eng", 6),
        flagged,
        audio_stream(3, "eng", 6),
    ]);
    let eng = langs(&["en"]);
    assert_eq!(audio::select(&file, Some(&eng), None, &[], false), Some(2));
    let file = with_streams(vec![
        audio_stream(1, "eng", 2),
        audio_stream(2, "eng", 6),
        audio_stream(3, "eng", 6),
    ]);
    assert_eq!(audio::select(&file, Some(&eng), None, &[], false), Some(2));
    // Commentary only: still plays.
    let mut only = audio_stream(5, "eng", 2);
    only.is_commentary = Some(true);
    assert_eq!(
        audio::select(&with_streams(vec![only]), Some(&eng), None, &[], false),
        Some(5)
    );
    // No audio, or no stream list: nothing to map.
    assert_eq!(
        audio::select(&with_streams(vec![]), Some(&eng), None, &[], false),
        None
    );
    assert_eq!(
        audio::select(&playable(PathBuf::new()), Some(&eng), None, &[], false),
        None
    );
}

#[test]
fn remux_args_match_elixir() {
    let args = |a, t, d, s| {
        remux::args(Path::new("/m/in.mkv"), a, t, d, s)
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let tail =
        "-movflags +frag_keyframe+empty_moov+default_base_moof -f mp4 -loglevel error pipe:1";
    assert_eq!(
        args(None, false, None, None),
        format!("-i /m/in.mkv -c copy {tail}")
    );
    assert_eq!(
        args(Some(2), true, None, None),
        format!("-i /m/in.mkv -map 0:V:0? -map 0:2? -c:v copy -c:a aac -b:a 128k -ac 2 {tail}")
    );
    // Copying a mapped audio stream keeps its codec and channels: no `-c:a`
    // and no `-ac 2`.
    assert_eq!(
        args(Some(2), false, None, None),
        format!("-i /m/in.mkv -map 0:V:0? -map 0:2? -c copy {tail}")
    );
    // The duration tells fMP4's moov the real length; a non-positive one
    // leaves `-t` off.
    assert_eq!(
        args(None, false, Some(300.5), None),
        format!("-i /m/in.mkv -c copy -t 300.5 {tail}")
    );
    assert_eq!(
        args(None, false, Some(300.0), None),
        format!("-i /m/in.mkv -c copy -t 300.0 {tail}")
    );
    assert_eq!(
        args(None, false, Some(0.0), None),
        format!("-i /m/in.mkv -c copy {tail}")
    );
    // Seek is input seeking, and `-t` accounts for it (`max(0, duration - seek)`).
    assert_eq!(
        args(None, false, Some(300.0), Some(120.0)),
        format!("-ss 120 -i /m/in.mkv -c copy -t 180.0 {tail}")
    );
    assert_eq!(
        args(None, false, Some(30.0), Some(40.0)),
        format!("-ss 40 -i /m/in.mkv -c copy -t 0 {tail}")
    );
}

#[tokio::test]
async fn duration_for_remux_prefers_metadata_then_probes() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = video(
        dir.path(),
        "duration",
        &Synth {
            seconds: 2,
            ..Synth::default()
        },
    );
    let mut file = playable(path.clone());
    file.duration = Some(42.0);
    assert_eq!(
        remux::duration_for_remux(&tools, &file, &path).await,
        Some(42.0)
    );
    // Absent or non-positive metadata falls back to a fresh ffprobe.
    for metadata in [None, Some(0.0)] {
        file.duration = metadata;
        let probed = remux::duration_for_remux(&tools, &file, &path)
            .await
            .expect("probed duration");
        assert!((probed - 2.0).abs() < 0.5, "probed {probed} for a 2 s file");
    }
}
