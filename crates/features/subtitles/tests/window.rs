//! The cues around a playback position.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use common::Env;
use mydia_db::harness::backends;
use mydia_library::PlayableFile;
use mydia_media::Tool;
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_subtitles::cues::{Cue, parse};
use mydia_subtitles::delivery::cache_path;
use mydia_subtitles::format::Fmt;
use mydia_subtitles::{Subtitles, SubtitlesError, TrackId};
use uuid::Uuid;

/// A 300 s video with the cue `cue <t>` at every even second `t`, and one from
/// 39.5 s to 41 s.
pub fn fixture(dir: &Path) -> std::path::PathBuf {
    fixture_with(dir, "mkv", None)
}

/// [`fixture`] in `container`, with an audio track in the `audio` codec.
pub fn fixture_with(dir: &Path, container: &str, audio: Option<&str>) -> std::path::PathBuf {
    let mut srt = String::new();
    for t in (0..300).step_by(2) {
        let (m, s) = (t / 60, t % 60);
        write!(
            srt,
            "{}\n00:{m:02}:{s:02},000 --> 00:{m:02}:{s:02},900\ncue {t}\n\n",
            t / 2 + 1
        )
        .unwrap();
        if t == 38 {
            srt.push_str("0\n00:00:39,500 --> 00:00:41,000\nacross\n\n");
        }
    }
    let synth = Synth {
        seconds: 300,
        width: 160,
        height: 90,
        container,
        audio,
        subtitle_srt: Some(&srt),
        ..Synth::default()
    };
    video(dir, "film", &synth)
}

/// A 300 s video with only the cues `cue 1` and `cue 290`.
fn sparse_fixture(dir: &Path) -> std::path::PathBuf {
    let srt = "1\n00:00:01,000 --> 00:00:01,900\ncue 1\n\n\
               2\n00:04:50,000 --> 00:04:50,900\ncue 290\n";
    let synth = Synth {
        seconds: 300,
        width: 160,
        height: 90,
        audio: None,
        subtitle_srt: Some(srt),
        ..Synth::default()
    };
    video(dir, "film", &synth)
}

/// `source` stored as a movie file, and its subtitle stream's index.
pub async fn stored(env: &Env, source: &Path) -> (Uuid, PlayableFile, u32) {
    let ann = env.user(None).await;
    let movie = env.movie("movie").await;
    let bytes = std::fs::read(source).unwrap();
    let id = env.file(movie, Some(&bytes), "{}").await;
    let playable = env.playable(&ann, id).await;
    let tracks = Subtitles::from_state(&env.state).tracks(&playable).await;
    let TrackId::Embedded(index) = tracks[0].track_id else {
        unreachable!("the only track is embedded")
    };
    (id, playable, index)
}

/// The first and last start times, and the text of the cue at 100 s.
fn summary(cues: &[Cue]) -> (i64, i64, String) {
    let at_100 = cues.iter().find(|c| c.start_ms == 100_000).unwrap();
    (
        cues.first().unwrap().start_ms,
        cues.last().unwrap().start_ms,
        at_100.block.lines().last().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn window_cues_are_absolute_and_bounded() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, file, index) = stored(&env, &source).await;
        let service = Subtitles::from_state(&env.state);

        let body = service.window_vtt(&file, index, 100).await.unwrap();
        assert_eq!(
            summary(&parse(&body)),
            (90_000, 218_000, "cue 100".to_owned())
        );
        let first = parse(&service.window_vtt(&file, index, 0).await.unwrap());
        assert_eq!(first.first().unwrap().start_ms, 0);
        assert_eq!(first.last().unwrap().start_ms, 118_000);
    }
}

#[tokio::test]
async fn window_applies_the_offset_and_moves_the_source_range() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (id, file, index) = stored(&env, &source).await;
    let service = Subtitles::from_state(&env.state);
    let track = index.to_string();

    for (offset_ms, text) in [(-30_000, "cue 130"), (30_000, "cue 70")] {
        service.set_offset(id, &track, offset_ms).await.unwrap();
        let body = service.window_vtt(&file, index, 100).await.unwrap();
        assert_eq!(
            summary(&parse(&body)),
            (90_000, 218_000, text.to_owned()),
            "offset {offset_ms}"
        );
    }
    // The whole range lies before the track's first moment.
    service.set_offset(id, &track, 600_000).await.unwrap();
    assert_eq!(
        service.window_vtt(&file, index, 0).await.unwrap(),
        "WEBVTT\n"
    );
}

#[tokio::test]
async fn window_past_the_end_is_empty() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (_, file, index) = stored(&env, &source).await;
    let service = Subtitles::from_state(&env.state);

    for at in [5_000, u64::MAX] {
        assert_eq!(
            service.window_vtt(&file, index, at).await.unwrap(),
            "WEBVTT\n",
            "at {at}"
        );
    }
}

#[tokio::test]
async fn window_matches_full_extraction_wherever_the_file_starts() {
    let Some(tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    // An encoder's delay puts the audio's first packet before zero.
    let source = fixture_with(scratch.path(), "mkv", Some("aac"));
    // At zero, within the read margin of the concat list and far past it.
    for start in ["0", "5", "5000"] {
        let late = scratch.path().join(format!("late-{start}.mkv"));
        let args: Vec<OsString> = vec![
            "-v".into(),
            "error".into(),
            "-y".into(),
            "-i".into(),
            source.clone().into(),
            "-map".into(),
            "0".into(),
            "-c".into(),
            "copy".into(),
            "-output_ts_offset".into(),
            start.into(),
            late.clone().into(),
        ];
        tools
            .run(Tool::Ffmpeg, &args, Duration::from_mins(1))
            .await
            .unwrap();
        let env = Env::new(backends()[0]).await;
        // A start of zero is the source as muxed, not a remux of it.
        let stored_path = if start == "0" { &source } else { &late };
        let (_, file, index) = stored(&env, stored_path).await;
        let service = Subtitles::from_state(&env.state);

        let window = parse(&service.window_vtt(&file, index, 100).await.unwrap());
        let full = service
            .deliver(&file, &index.to_string(), Fmt::Vtt)
            .await
            .unwrap();
        let full = parse(&full);
        assert_eq!(window.len(), 65);
        for cue in window {
            assert!(full.contains(&cue), "start {start}: {cue:?}");
        }
    }
}

#[tokio::test]
async fn window_of_a_sparse_track() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = sparse_fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (_, file, index) = stored(&env, &source).await;
    let service = Subtitles::from_state(&env.state);

    assert_eq!(
        service.window_vtt(&file, index, 100).await.unwrap(),
        "WEBVTT\n"
    );
    let late = parse(&service.window_vtt(&file, index, 200).await.unwrap());
    assert_eq!(late.len(), 1, "{late:?}");
    assert_eq!(late[0].start_ms, 290_000);
}

#[tokio::test]
async fn window_comes_from_the_cached_full_track() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let scratch = tempfile::tempdir().unwrap();
    let source = fixture(scratch.path());
    let env = Env::new(backends()[0]).await;
    let (id, file, index) = stored(&env, &source).await;
    let service = Subtitles::from_state(&env.state);
    let track = index.to_string();
    let meta = std::fs::metadata(file.local_path.as_ref().unwrap()).unwrap();
    let marker = "WEBVTT\n\n00:01:40.000 --> 00:01:40.900\nmarker\n\n\
                  00:10:00.000 --> 00:10:00.900\nfar away\n";
    let expected = "WEBVTT\n\n00:01:40.000 --> 00:01:40.900\nmarker\n";

    // The cached body of an offset already carries it: it is not shifted again.
    for offset_ms in [0, 30_000] {
        service.set_offset(id, &track, offset_ms).await.unwrap();
        service.deliver(&file, &track, Fmt::Vtt).await.unwrap();
        let cached = cache_path(
            file.id,
            index,
            (meta.modified().ok(), meta.len()),
            Fmt::Vtt,
            offset_ms,
        );
        assert!(cached.exists());
        std::fs::write(&cached, marker).unwrap();
        assert_eq!(
            service.window_vtt(&file, index, 100).await.unwrap(),
            expected,
            "offset {offset_ms}"
        );
    }
}

#[tokio::test]
async fn window_refuses_what_it_cannot_extract() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let metadata = r#"{"streams": [
            {"index": 2, "type": "subtitle", "codec": "subrip"},
            {"index": 3, "type": "subtitle", "codec": "dvd_subtitle"}
        ]}"#;
        let id = env.file(movie, Some(b"not a video"), metadata).await;
        let file = env.playable(&ann, id).await;
        let service = Subtitles::from_state(&env.state);

        let bitmap = service.window_vtt(&file, 3, 0).await;
        assert!(
            matches!(bitmap, Err(SubtitlesError::ImageSubtitle)),
            "{bitmap:?}"
        );
        let unknown = service.window_vtt(&file, 99, 0).await;
        assert!(
            matches!(unknown, Err(SubtitlesError::SubtitleNotFound)),
            "{unknown:?}"
        );
        if require_ffmpeg().is_some() {
            let broken = service.window_vtt(&file, 2, 0).await;
            assert!(
                matches!(broken, Err(SubtitlesError::Extraction(_))),
                "{broken:?}"
            );
        }
    }
}
