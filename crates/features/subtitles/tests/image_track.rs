//! Session subtitle files (`session_vtt`) and bitmap-track copies
//! (`image_track`) over real ffmpeg, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use std::path::Path;
use std::time::{Duration, SystemTime};

use common::Env;
use mydia_db::harness::backends;
use mydia_library::PlayableFile;
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_subtitles::image_track::{ImageTrackState, copies_started, evict_stale_in, image_dir};
use mydia_subtitles::{Subtitles, SubtitlesError};
use uuid::Uuid;

const SRT: &str = "1\n00:00:00,500 --> 00:00:01,500\nHello\n";

/// A movie file whose mkv holds one subtitle stream, which the stored stream
/// list calls a PGS bitmap track. Returns the file and that stream's index.
async fn bitmap_file(env: &Env, bytes: Option<Vec<u8>>) -> (PlayableFile, u32) {
    let ann = env.user(None).await;
    let movie = env.movie("movie").await;
    let bytes = bytes.unwrap_or_else(|| {
        let scratch = tempfile::tempdir().unwrap();
        let synth = Synth {
            subtitle_srt: Some(SRT),
            ..Synth::default()
        };
        std::fs::read(video(scratch.path(), "film", &synth)).unwrap()
    });
    let id = env.file(movie, Some(&bytes), "{}").await;
    let index = if bytes.starts_with(b"not a video") {
        2
    } else {
        let tracks = Subtitles::from_state(&env.state)
            .tracks(&env.playable(&ann, id).await)
            .await;
        match tracks[0].track_id {
            mydia_subtitles::TrackId::Embedded(i) => i,
            mydia_subtitles::TrackId::External(_) => unreachable!(),
        }
    };
    env.sql(&[format!(
        "UPDATE media_files SET metadata = '{{\"streams\":[{{\"index\":{index},\
         \"type\":\"subtitle\",\"codec\":\"hdmv_pgs_subtitle\"}}]}}' WHERE id = '{id}'"
    )])
    .await;
    (env.playable(&ann, id).await, index)
}

async fn settle(
    service: &Subtitles,
    file: &PlayableFile,
    index: u32,
    dir: &Path,
) -> ImageTrackState {
    for _ in 0..200 {
        match service.image_track(file, index, dir).await {
            ImageTrackState::Pending => tokio::time::sleep(Duration::from_millis(100)).await,
            other => return other,
        }
    }
    panic!("the copy did not finish");
}

#[tokio::test]
async fn image_track_pending_then_ready_single_flight() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let (file, index) = bitmap_file(&env, None).await;
        let service = Subtitles::from_state(&env.state);
        let dir = image_dir(&file);
        let before = copies_started();

        let (a, b) = tokio::join!(
            service.image_track(&file, index, &dir),
            service.image_track(&file, index, &dir)
        );
        assert_eq!((a, b), (ImageTrackState::Pending, ImageTrackState::Pending));

        let ImageTrackState::Ready(path) = settle(&service, &file, index, &dir).await else {
            panic!("expected a ready copy");
        };
        assert_eq!(path, dir.join(format!("subs_{index}.mks")));
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        // One ffmpeg run served both callers, and no temp file is left.
        assert_eq!(copies_started() - before, 1);
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [format!("subs_{index}.mks")]);
        // Later calls serve the copy without another run.
        assert_eq!(
            service.image_track(&file, index, &dir).await,
            ImageTrackState::Ready(path)
        );
        assert_eq!(copies_started() - before, 1);
    }
}

#[tokio::test]
async fn failed_copy_leaves_marker_and_is_not_retried() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let env = Env::new(backends()[0]).await;
    let (file, index) = bitmap_file(&env, Some(b"not a video".to_vec())).await;
    let service = Subtitles::from_state(&env.state);
    let dir = image_dir(&file);
    let before = copies_started();

    assert_eq!(
        settle(&service, &file, index, &dir).await,
        ImageTrackState::Failed
    );
    assert!(dir.join(format!("subs_{index}.mks.failed")).is_file());
    assert!(!dir.join(format!("subs_{index}.mks")).exists());
    assert_eq!(
        service.image_track(&file, index, &dir).await,
        ImageTrackState::Failed
    );
    assert_eq!(copies_started() - before, 1);
}

#[tokio::test]
async fn text_and_unknown_tracks_are_not_copied() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    let env = Env::new(backends()[0]).await;
    let (file, index) = bitmap_file(&env, None).await;
    let service = Subtitles::from_state(&env.state);
    let dir = image_dir(&file);
    let before = copies_started();
    assert_eq!(
        service.image_track(&file, index + 5, &dir).await,
        ImageTrackState::Failed
    );
    // A text stream list says the same stream is not a bitmap.
    let mut text = file.clone();
    text.streams.as_mut().unwrap()[0].codec = Some("subrip".to_owned());
    assert_eq!(
        service.image_track(&text, index, &dir).await,
        ImageTrackState::Failed
    );
    // No local file.
    let mut gone = file.clone();
    gone.local_path = None;
    assert_eq!(
        service.image_track(&gone, index, &dir).await,
        ImageTrackState::Failed
    );
    assert_eq!(copies_started(), before);
}

#[tokio::test]
async fn eviction_removes_only_stale_copy_files() {
    let root = tempfile::tempdir().unwrap();
    let stamp = root.path().join(Uuid::new_v4().to_string()).join("img-1");
    std::fs::create_dir_all(&stamp).unwrap();
    let old = SystemTime::now() - Duration::from_hours(8 * 24);
    let stale = ["subs_2.mks", "subs_3.mks.failed", "subs_4.mks.tmp-9"];
    for name in stale.iter().chain(&["subs_5.mks", "7-abc.vtt"]) {
        std::fs::write(stamp.join(name), b"x").unwrap();
    }
    for name in stale.iter().chain(&["7-abc.vtt"]) {
        std::fs::File::options()
            .write(true)
            .open(stamp.join(name))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    evict_stale_in(root.path(), SystemTime::now()).await;
    let mut left: Vec<_> = std::fs::read_dir(&stamp)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    // The fresh copy stays, and a stale text-cache file is not this sweep's.
    assert_eq!(left, ["7-abc.vtt", "subs_5.mks"]);
}

#[tokio::test]
async fn session_vtt_writes_once_and_refuses_bitmaps() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let file = env
            .file(
                movie,
                Some(b"x"),
                r#"{"streams":[{"index":2,"type":"subtitle","codec":"hdmv_pgs_subtitle"}]}"#,
            )
            .await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        env.offset(file, &sidecar.to_string(), 1000).await;
        let playable = env.playable(&ann, file).await;
        let service = Subtitles::from_state(&env.state);
        let dir = tempfile::tempdir().unwrap();
        let session = dir.path().join("session");

        let track = sidecar.to_string();
        let (a, b) = tokio::join!(
            service.session_vtt(&playable, &track, &session),
            service.session_vtt(&playable, &track, &session)
        );
        let path = a.unwrap();
        assert_eq!(path, b.unwrap());
        assert_eq!(path, session.join(format!("subs_{sidecar}.vtt")));
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("WEBVTT"), "{body}");
        assert!(body.contains("00:00:01.500 --> 00:00:02.500"), "{body}");
        assert_eq!(std::fs::read_dir(&session).unwrap().count(), 1);

        assert!(matches!(
            service.session_vtt(&playable, "2", &session).await,
            Err(SubtitlesError::ImageSubtitle)
        ));
        assert!(matches!(
            service.session_vtt(&playable, "9", &session).await,
            Err(SubtitlesError::SubtitleNotFound)
        ));
        assert!(matches!(
            service.session_vtt(&playable, "../x", &session).await,
            Err(SubtitlesError::SubtitleNotFound)
        ));
        assert!(!session.join("subs_2.vtt").exists());
    }
}
