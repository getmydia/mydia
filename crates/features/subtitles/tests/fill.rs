//! The whole text track, filled in chunks behind playback.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;
use crate::window::{fixture, fixture_with, stored};

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::Env;
use mydia_db::harness::backends;
use mydia_library::PlayableFile;
use mydia_media::synth::require_ffmpeg;
use mydia_media::{Tool, ToolLookup, Tools, configure_tools, find_tool};
use mydia_subtitles::cues::parse;
use mydia_subtitles::delivery::extractions_started;
use mydia_subtitles::fill::chunks_extracted;
use mydia_subtitles::{FillState, FillTuning, Subtitles, SubtitlesError};
use uuid::Uuid;

/// The fixture's 300 s make 15 chunks.
const CHUNK: Duration = Duration::from_secs(20);

fn tuning() -> FillTuning {
    FillTuning {
        chunk: CHUNK,
        ..FillTuning::default()
    }
}

/// [`stored`], with the duration an analysis would have stored.
async fn playable(env: &Env, source: &Path) -> (PlayableFile, u32) {
    let (_, mut file, index) = stored(env, source).await;
    file.duration = Some(300.0);
    (file, index)
}

/// Polls until the fill ends, as a player does.
async fn settle(
    service: &Subtitles,
    file: &PlayableFile,
    index: u32,
    start_at_s: u64,
    tuning: FillTuning,
) -> FillState {
    for _ in 0..600 {
        match service
            .full_vtt_tuned(file, index, start_at_s, tuning)
            .await
            .unwrap()
        {
            FillState::Pending => tokio::time::sleep(Duration::from_millis(100)).await,
            other => return other,
        }
    }
    panic!("the fill did not finish");
}

/// [`settle`] on a fill that succeeds: the file it wrote.
async fn filled(
    service: &Subtitles,
    file: &PlayableFile,
    index: u32,
    start_at_s: u64,
    tuning: FillTuning,
) -> PathBuf {
    match settle(service, file, index, start_at_s, tuning).await {
        FillState::Ready(path) => path,
        other => panic!("expected a filled track, got {other:?}"),
    }
}

/// The whole track by the plain command.
async fn plain_extraction(tools: &Tools, source: &Path, index: u32, dir: &Path) -> String {
    let out = dir.join("plain.vtt");
    let args: Vec<OsString> = vec![
        "-v".into(),
        "error".into(),
        "-y".into(),
        "-i".into(),
        source.into(),
        "-map".into(),
        format!("0:{index}").into(),
        "-f".into(),
        "webvtt".into(),
        out.clone().into(),
    ];
    tools
        .run(Tool::Ffmpeg, &args, Duration::from_mins(1))
        .await
        .unwrap();
    std::fs::read_to_string(out).unwrap()
}

/// Fills a file of `container` from playback position 0 and from 130 s, and
/// compares each with the plain extraction, of `cues` cues.
async fn assert_fill_equals_plain(container: &str, cues: usize) {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    // An encoder's delay puts the audio's first packet before zero.
    let source = fixture_with(scratch.path(), container, Some("aac"));
    for (start, backend) in [0, 130].into_iter().zip(backends().into_iter().cycle()) {
        let env = Env::new(backend).await;
        let (file, index) = playable(&env, &source).await;
        let service = Subtitles::from_state(&env.state);

        let ready = filled(&service, &file, index, start, tuning()).await;
        let filled = parse(&std::fs::read_to_string(&ready).unwrap());
        let plain = plain_extraction(&tools, &source, index, scratch.path()).await;
        assert_eq!(filled, parse(&plain), "started at {start}");
        assert_eq!(filled.len(), cues);
    }
}

#[tokio::test]
async fn fill_equals_a_full_extraction() {
    assert_fill_equals_plain("mkv", 151).await;
}

#[tokio::test]
async fn fill_of_an_mp4_equals_a_full_extraction() {
    assert_fill_equals_plain("mp4", 151).await;
}

#[tokio::test]
async fn a_running_fill_is_polled_without_probing_the_file() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (file, index) = playable(&env, &source).await;
    assert_eq!(file.streams, None);
    let service = Subtitles::from_state(&env.state);

    let first = service.full_vtt_tuned(&file, index, 0, tuning()).await;
    assert_eq!(first.unwrap(), FillState::Pending);
    // From here every ffprobe run fails: ffmpeg does not take its arguments.
    configure_tools(Some(ToolLookup {
        tools_dir: scratch.path().to_owned(),
        ffmpeg: None,
        ffprobe: find_tool("ffmpeg"),
        fpcalc: None,
    }));
    let unknown = service.full_vtt(&file, index + 1, 0).await;
    assert!(
        matches!(unknown, Err(SubtitlesError::SubtitleNotFound)),
        "{unknown:?}"
    );
    let again = service.full_vtt_tuned(&file, index, 0, tuning()).await;
    assert_eq!(again.unwrap(), FillState::Pending);
}

#[tokio::test]
async fn fill_starts_at_the_playhead_and_wraps() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (file, index) = playable(&env, &source).await;
    let service = Subtitles::from_state(&env.state);

    let ready = filled(&service, &file, index, 130, tuning()).await;
    let order = [6, 7, 8, 9, 10, 11, 12, 13, 14, 0, 1, 2, 3, 4, 5];
    assert_eq!(chunks_extracted(file.id), order);
    // From then on the file is served, without another run.
    assert_eq!(
        service.full_vtt(&file, index, 0).await.unwrap(),
        FillState::Ready(ready)
    );
    assert_eq!(chunks_extracted(file.id), order);
}

#[tokio::test]
async fn two_callers_share_one_fill() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (file, index) = playable(&env, &source).await;
    let service = Subtitles::from_state(&env.state);

    let (a, b) = tokio::join!(
        filled(&service, &file, index, 0, tuning()),
        filled(&service, &file, index, 200, tuning())
    );
    assert_eq!(a, b);
    let mut ran = chunks_extracted(file.id);
    ran.sort_unstable();
    assert_eq!(ran, (0..15).collect::<Vec<u32>>());
}

#[tokio::test]
async fn fill_stops_without_requests_and_resumes() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (file, index) = playable(&env, &source).await;
    let service = Subtitles::from_state(&env.state);
    let tuning = FillTuning {
        idle: Duration::from_millis(200),
        ..tuning()
    };

    let first = service.full_vtt_tuned(&file, index, 0, tuning).await;
    assert_eq!(first.unwrap(), FillState::Pending);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let stopped = chunks_extracted(file.id);
    assert!(stopped.len() < 15, "{stopped:?}");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(chunks_extracted(file.id), stopped);

    // It goes on from the new position and skips what it has.
    filled(&service, &file, index, 200, tuning).await;
    let mut ran = chunks_extracted(file.id);
    assert_eq!(ran[stopped.len()], 10);
    ran.sort_unstable();
    assert_eq!(ran, (0..15).collect::<Vec<u32>>());
}

#[tokio::test]
async fn offset_saved_during_a_fill_applies() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (file, index) = playable(&env, &source).await;
    let service = Subtitles::from_state(&env.state);

    let first = service.full_vtt_tuned(&file, index, 0, tuning()).await;
    assert_eq!(first.unwrap(), FillState::Pending);
    env.offset(file.id, &index.to_string(), 1_000).await;
    let ready = filled(&service, &file, index, 0, tuning()).await;
    let cues = parse(&std::fs::read_to_string(ready).unwrap());
    assert_eq!(cues.first().unwrap().start_ms, 1_000);
    assert_eq!(chunks_extracted(file.id).len(), 15);
}

#[tokio::test]
async fn unknown_duration_extracts_once() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (mut file, index) = playable(&env, &source).await;
    file.duration = None;
    let service = Subtitles::from_state(&env.state);

    let ready = filled(&service, &file, index, 0, tuning()).await;
    let cues = parse(&std::fs::read_to_string(ready).unwrap());
    assert_eq!(cues.len(), 151);
    assert_eq!(chunks_extracted(file.id), [0_u32; 0]);
    assert_eq!(extractions_started(), 1);
}

const STREAMS: &str = r#"{"streams": [
    {"index": 2, "type": "subtitle", "codec": "subrip"},
    {"index": 3, "type": "subtitle", "codec": "dvd_subtitle"}
]}"#;

/// A file that is no video, listed as holding a text and a bitmap track.
async fn broken(env: &Env) -> PlayableFile {
    let ann = env.user(None).await;
    let movie = env.movie("movie").await;
    let id = env.file(movie, Some(b"not a video"), STREAMS).await;
    env.playable(&ann, id).await
}

/// Polls a broken file of `duration` to `Failed`, runs `check`, and sees the
/// fill start again once the failure is old enough.
async fn fails_then_retries(duration: Option<f64>, check: fn(Uuid)) {
    let env = Env::new(backends()[0]).await;
    let mut file = broken(&env).await;
    file.duration = duration;
    let service = Subtitles::from_state(&env.state);
    let tuning = FillTuning {
        retry_after: Duration::from_millis(300),
        ..tuning()
    };

    let settled = settle(&service, &file, 2, 0, tuning).await;
    assert_eq!(settled, FillState::Failed);
    check(file.id);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let patient = service.full_vtt(&file, 2, 0).await;
    assert_eq!(patient.unwrap(), FillState::Failed);
    let again = service.full_vtt_tuned(&file, 2, 0, tuning).await;
    assert_eq!(again.unwrap(), FillState::Pending);
}

#[tokio::test]
async fn broken_source_fails_then_retries() {
    if require_ffmpeg().is_some() {
        // The first chunk is tried twice before the fill gives up.
        fails_then_retries(Some(300.0), |id| assert_eq!(chunks_extracted(id), [0, 0])).await;
    }
}

#[tokio::test]
async fn broken_source_of_unknown_duration_fails_then_retries() {
    if require_ffmpeg().is_some() {
        fails_then_retries(None, |_| assert_eq!(extractions_started(), 1)).await;
    }
}

#[tokio::test]
async fn fill_refuses_what_it_cannot_extract() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let file = broken(&env).await;
        let service = Subtitles::from_state(&env.state);

        let bitmap = service.full_vtt(&file, 3, 0).await;
        assert!(
            matches!(bitmap, Err(SubtitlesError::ImageSubtitle)),
            "{bitmap:?}"
        );
        let unknown = service.full_vtt(&file, 99, 0).await;
        assert!(
            matches!(unknown, Err(SubtitlesError::SubtitleNotFound)),
            "{unknown:?}"
        );
    }
}
