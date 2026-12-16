#![allow(clippy::unwrap_used, reason = "tests")]

use std::ffi::OsString;
use std::time::Duration;

use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_media::{Tool, keyframe_before, probe};

#[tokio::test]
async fn probe_reads_codecs_resolution_and_subtitles() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = video(
        dir.path(),
        "film",
        &Synth {
            subtitle_srt: Some("1\n00:00:00,000 --> 00:00:01,000\nhello\n"),
            ..Synth::default()
        },
    );

    let facts = probe(&tools, &path, Duration::from_secs(30)).await.unwrap();
    assert_eq!(facts.video_codec_name.as_deref(), Some("h264"));
    assert_eq!(facts.audio_codec_name.as_deref(), Some("aac"));
    assert_eq!(facts.resolution.as_deref(), Some("720p"));
    assert_eq!(facts.container.as_deref(), Some("mkv"));
    assert_eq!(facts.width, Some(1280));
    assert!(facts.duration_seconds.unwrap() > 1.0);
    assert_eq!(facts.subtitle_tracks.len(), 1);
    assert_eq!(facts.subtitle_tracks[0].format, "srt");
    assert_eq!(facts.hdr_format, None);

    let first = keyframe_before(&tools, &path, 0.0).await.unwrap();
    assert_eq!(first, Some(0.0));
}

#[tokio::test]
async fn probe_of_garbage_is_an_error() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("junk.mkv");
    std::fs::write(&path, b"not a video").unwrap();
    assert!(probe(&tools, &path, Duration::from_secs(30)).await.is_err());
}

#[tokio::test]
async fn child_is_killed_on_drop() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let args: Vec<OsString> = ["-re", "-f", "lavfi", "-i", "testsrc", "-f", "null", "-"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let child = tools.spawn(Tool::Ffmpeg, &args).unwrap();
    let pid = child.id().unwrap();
    assert!(std::path::Path::new(&format!("/proc/{pid}")).exists());
    drop(child);

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "ffmpeg {pid} outlived its handle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn wait_with_timeout_kills_a_stuck_child() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let args: Vec<OsString> = ["-re", "-f", "lavfi", "-i", "testsrc", "-f", "null", "-"]
        .into_iter()
        .map(OsString::from)
        .collect();
    let mut child = tools.spawn(Tool::Ffmpeg, &args).unwrap();
    let err = child
        .wait_with_timeout(Duration::from_millis(300))
        .await
        .unwrap_err();
    assert!(matches!(err, mydia_media::MediaError::Timeout));
}
