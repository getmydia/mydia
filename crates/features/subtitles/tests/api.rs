//! The player subtitle routes over real files, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use axum::http::StatusCode;
use common::{Env, MEDIA_TOKEN};
use mydia_db::harness::backends;
use mydia_media::synth::{Synth, require_ffmpeg, video};
use serde_json::json;

const SRT: &str = "1\n00:00:00,500 --> 00:00:01,500\nHello\n";

#[tokio::test]
async fn embedded_srt_extracted_to_vtt() {
    let Some(_tools) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let scratch = tempfile::tempdir().unwrap();
        let synth = Synth {
            subtitle_srt: Some(SRT),
            ..Synth::default()
        };
        let mkv = std::fs::read(video(scratch.path(), "film", &synth)).unwrap();
        // No stream list is stored, so the tracks come from a live ffprobe.
        let file = env.file(movie, Some(&mkv), "{}").await;
        let sidecar = env.sidecar(file, "srt", SRT).await;

        let list = env
            .get(
                &format!("/api/player/v1/subtitles/movie/{movie}"),
                Some(&ann),
            )
            .await;
        assert_eq!(list.status, StatusCode::OK);
        let data = list.json()["data"].clone();
        let embedded = &data[0];
        assert!(embedded["track_id"].is_u64(), "{data}");
        assert_eq!(embedded["embedded"], json!(true));
        assert_eq!(embedded["format"], json!("srt"));
        assert_eq!(embedded["origin"], json!("embedded"));
        assert_eq!(embedded["deliverable"], json!(true));
        assert_eq!(embedded["forced"], json!(false));
        assert_eq!(data[1]["track_id"], json!(sidecar.to_string()));
        assert_eq!(data[1]["origin"], json!("sidecar"));
        let index = embedded["track_id"].as_u64().unwrap();

        let vtt = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/{index}?format=vtt"),
                Some(&ann),
            )
            .await;
        assert_eq!(vtt.status, StatusCode::OK, "{}", vtt.text());
        assert_eq!(vtt.header("content-type"), Some("text/vtt; charset=utf-8"));
        assert_eq!(
            vtt.header("content-disposition"),
            Some(format!("inline; filename=\"subtitle-{index}.vtt\"").as_str())
        );
        let text = vtt.text();
        assert!(text.starts_with("WEBVTT"), "{text}");
        assert!(text.contains("00:00.500 --> 00:01.500"), "{text}");

        // An offset changes the (cached) body.
        env.offset(file, &index.to_string(), 1000).await;
        let shifted = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/{index}?format=vtt"),
                Some(&ann),
            )
            .await;
        assert!(shifted.text().contains("00:00:01.500 --> 00:00:02.500"));

        // The default format is srt, served as plain text.
        let srt = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/{index}"),
                Some(&ann),
            )
            .await;
        assert_eq!(
            srt.header("content-type"),
            Some("text/plain; charset=utf-8")
        );
        assert!(srt.text().contains("00:00:01,500 --> 00:00:02,500"));
    }
}

#[tokio::test]
async fn sidecar_is_converted_and_shifted() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        env.offset(file, &sidecar.to_string(), -250).await;
        let reply = env
            .get(
                &format!("/api/player/v1/subtitles/movie/{movie}/{sidecar}?format=vtt"),
                Some(&ann),
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(
            reply.text(),
            "WEBVTT\n\n1\n00:00:00.250 --> 00:00:01.250\nHello\n"
        );
    }
}

#[tokio::test]
async fn external_track_of_other_file_is_403() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let mine = env.file(movie, None, "{}").await;
        let other = env.file(movie, None, "{}").await;
        let theirs = env.sidecar(other, "srt", SRT).await;
        let reply = env
            .get(
                &format!("/api/player/v1/subtitles/file/{mine}/{theirs}"),
                Some(&ann),
            )
            .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN);
        assert_eq!(
            reply.json(),
            json!({"error": "Unauthorized access to subtitle"})
        );
        let missing = env
            .get(
                &format!(
                    "/api/player/v1/subtitles/file/{mine}/{}",
                    uuid::Uuid::new_v4()
                ),
                Some(&ann),
            )
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn image_track_415_and_bad_format_400() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let metadata = r#"{"streams": [
            {"index": 0, "type": "video", "codec": "h264"},
            {"index": 3, "type": "subtitle", "codec": "hdmv_pgs_subtitle", "language": "eng", "is_forced": true}
        ]}"#;
        let file = env.file(movie, Some(b"not really a video"), metadata).await;

        let list = env
            .get(&format!("/api/player/v1/subtitles/file/{file}"), Some(&ann))
            .await;
        let track = &list.json()["data"][0];
        assert_eq!(track["track_id"], json!(3));
        assert_eq!(track["format"], json!("pgs"));
        assert_eq!(track["deliverable"], json!(false));
        assert_eq!(track["forced"], json!(true));
        assert_eq!(track["title"], json!("English"));

        let image = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/3"),
                Some(&ann),
            )
            .await;
        assert_eq!(image.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(
            image.json(),
            json!({"error": "Image-based subtitles cannot be converted to text"})
        );

        let bad = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/3?format=sub"),
                Some(&ann),
            )
            .await;
        assert_eq!(bad.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            bad.json(),
            json!({
                "error": "Unsupported subtitle format",
                "requested": "sub",
                "supported": ["srt", "ass", "vtt"],
            })
        );

        let invalid = env
            .get(&format!("/api/player/v1/subtitles/clip/{file}"), Some(&ann))
            .await;
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn restricted_user_subtitles_404() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        let blocked = env.user(Some(&["tv"])).await;
        for uri in [
            format!("/api/player/v1/subtitles/movie/{movie}"),
            format!("/api/player/v1/subtitles/file/{file}"),
            format!("/api/player/v1/subtitles/file/{file}/{sidecar}"),
        ] {
            let reply = env.get(&uri, Some(&blocked)).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(reply.json(), json!({"error": "Media not found"}));
        }
        let anonymous = env
            .get(&format!("/api/player/v1/subtitles/file/{file}"), None)
            .await;
        assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);
    }
}

/// Elixir resolves `file` over `MediaFile.versions/0`, as it does a movie's.
#[tokio::test]
async fn an_extra_is_not_a_subtitle_source() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let extra = env.file(movie, None, "{}").await;
        let sidecar = env.sidecar(extra, "srt", SRT).await;
        env.sql(&[format!(
            "UPDATE media_files SET extra_kind = 'featurette' WHERE id = '{extra}'"
        )])
        .await;
        for (uri, message) in [
            (format!("file/{extra}"), "Media not found"),
            (format!("file/{extra}/{sidecar}"), "Media not found"),
            (format!("movie/{movie}"), "No media files available"),
        ] {
            let reply = env
                .get(&format!("/api/player/v1/subtitles/{uri}"), Some(&ann))
                .await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(reply.json(), json!({ "error": message }), "{uri}");
        }
    }
}

#[tokio::test]
async fn media_token_accepted_on_subtitle_route() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        env.issue_media_token(&ann);
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;
        let sidecar = env.sidecar(file, "srt", SRT).await;
        let reply = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/{sidecar}?token={MEDIA_TOKEN}"),
                None,
            )
            .await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        assert_eq!(reply.text(), SRT);
        let wrong = env
            .get(
                &format!("/api/player/v1/subtitles/file/{file}/{sidecar}?token=nope"),
                None,
            )
            .await;
        assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    }
}
