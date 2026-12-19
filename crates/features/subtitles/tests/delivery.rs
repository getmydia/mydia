//! The `SubtitleTracks` hook over the service.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use common::Env;
use mydia_db::harness::backends;
use mydia_subtitles::Subtitles;
use mydia_subtitles::TrackId;
use mydia_subtitles::format::Fmt;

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
