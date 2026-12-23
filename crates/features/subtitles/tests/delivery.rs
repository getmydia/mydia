//! The `SubtitleTracks` hook over the service.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::time::Duration;

use common::Env;
use mydia_db::harness::backends;
use mydia_library::PlayableFile;
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_subtitles::TrackId;
use mydia_subtitles::delivery::{cache_path, extractions_started};
use mydia_subtitles::format::Fmt;
use mydia_subtitles::{Subtitles, SubtitlesError};

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHi\n";

#[tokio::test]
async fn hook_lists_tracks_and_reads_content() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let metadata = r#"{"streams": [
            {"index": 2, "type": "subtitle", "codec": "mov_text", "language": "fra", "is_hearing_impaired": true},
            {"index": 3, "type": "subtitle", "codec": "dvd_subtitle"}
        ]}"#;
        let file = env.file(movie, None, metadata).await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        let playable = env.playable(&ann, file).await;
        let service = Subtitles::from_state(&env.state);

        let tracks = service.tracks(&playable).await;
        let ids: Vec<TrackId> = tracks.iter().map(|t| t.track_id).collect();
        assert_eq!(
            ids,
            [
                TrackId::Embedded(2),
                TrackId::Embedded(3),
                TrackId::External(sidecar)
            ]
        );
        assert_eq!(tracks[0].title, "French");
        assert_eq!(tracks[0].format, "srt");
        assert!(tracks[0].hearing_impaired);
        assert!(!tracks[1].deliverable);
        assert_eq!(tracks[1].format, "vobsub");

        let hook: &dyn mydia_library::hooks::SubtitleTracks = &service;
        let by_file = hook.tracks(std::slice::from_ref(&playable)).await.unwrap();
        assert_eq!(by_file[&file].len(), 3);
        assert_eq!(by_file[&file][2].track_id, sidecar.to_string());
        let external = hook.external(&[file]).await.unwrap();
        assert_eq!(external[&file].len(), 1);

        let sidecar_id = sidecar.to_string();
        assert_eq!(
            hook.content(&playable, &sidecar_id, "vtt").await.as_deref(),
            Some("WEBVTT\n\n1\n00:00:01.000 --> 00:00:02.000\nHi\n")
        );
        assert_eq!(hook.content(&playable, &sidecar_id, "bogus").await, None);
        assert_eq!(hook.content(&playable, "3", "srt").await, None);
        assert_eq!(hook.content(&playable, "zz", "srt").await, None);
        assert!(service.deliver(&playable, "3", Fmt::Srt).await.is_err());
    }
}

/// A movie file whose mkv holds one text subtitle stream, and that stream's
/// index.
async fn text_file(env: &Env) -> (PlayableFile, u32) {
    let ann = env.user(None).await;
    let movie = env.movie("movie").await;
    let scratch = tempfile::tempdir().unwrap();
    let synth = Synth {
        subtitle_srt: Some(SRT),
        ..Synth::default()
    };
    let bytes = std::fs::read(video(scratch.path(), "film", &synth)).unwrap();
    let id = env.file(movie, Some(&bytes), "{}").await;
    let playable = env.playable(&ann, id).await;
    let tracks = Subtitles::from_state(&env.state).tracks(&playable).await;
    let TrackId::Embedded(index) = tracks[0].track_id else {
        unreachable!("the only track is embedded")
    };
    (playable, index)
}

#[tokio::test]
async fn concurrent_callers_share_one_extraction() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let (file, index) = text_file(&env).await;
        let service = Subtitles::from_state(&env.state);
        let track = index.to_string();
        let before = extractions_started();

        let (a, b) = tokio::join!(
            service.deliver(&file, &track, Fmt::Vtt),
            service.deliver(&file, &track, Fmt::Vtt)
        );
        assert_eq!(a.unwrap(), b.unwrap());
        assert_eq!(extractions_started() - before, 1);
    }
}

#[tokio::test]
async fn extraction_survives_a_caller_hanging_up() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let env = Env::new(backends()[0]).await;
    let (file, index) = text_file(&env).await;
    let service = Subtitles::from_state(&env.state);
    let track = index.to_string();
    let meta = std::fs::metadata(file.local_path.as_ref().unwrap()).unwrap();
    let cached = cache_path(
        file.id,
        index,
        (meta.modified().ok(), meta.len()),
        Fmt::Vtt,
        0,
    );
    let before = extractions_started();

    let call = tokio::spawn({
        let (service, file, track) = (service.clone(), file.clone(), track.clone());
        async move { service.deliver(&file, &track, Fmt::Vtt).await }
    });
    // Yielding, not sleeping, so the hang-up lands while ffmpeg is running.
    tokio::time::timeout(Duration::from_secs(5), async {
        while extractions_started() == before {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    call.abort();
    // It may have finished before the abort reached it.
    if let Err(e) = call.await {
        assert!(e.is_cancelled(), "{e}");
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        while !cached.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the abandoned extraction was not cached");
    let body = service.deliver(&file, &track, Fmt::Vtt).await.unwrap();
    assert!(body.contains("Hi"), "{body}");
    assert_eq!(extractions_started() - before, 1);
}

#[tokio::test]
async fn concurrent_callers_share_one_failure() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let id = env
            .file(
                movie,
                Some(b"not a video"),
                r#"{"streams":[{"index":2,"type":"subtitle","codec":"subrip"}]}"#,
            )
            .await;
        let file = env.playable(&ann, id).await;
        let service = Subtitles::from_state(&env.state);
        let before = extractions_started();

        let (a, b) = tokio::join!(
            service.deliver(&file, "2", Fmt::Vtt),
            service.deliver(&file, "2", Fmt::Vtt)
        );
        assert!(matches!(a, Err(SubtitlesError::Extraction(_))), "{a:?}");
        assert!(matches!(b, Err(SubtitlesError::Extraction(_))), "{b:?}");
        assert_eq!(extractions_started() - before, 1);

        // A failure is not remembered: a later request tries again.
        assert!(matches!(
            service.deliver(&file, "2", Fmt::Vtt).await,
            Err(SubtitlesError::Extraction(_))
        ));
        assert_eq!(extractions_started() - before, 2);
    }
}
