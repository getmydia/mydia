//! The player GraphQL fields of the slice, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use async_graphql::{EmptySubscription, Schema};
use common::Env;
use mydia_core::auth::Role;
use mydia_db::harness::backends;
use mydia_graphql::sdl;
use mydia_subtitles::graphql::{SubtitlesMutation, SubtitlesQuery};
use serde_json::json;

const SRT: &str = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";
const PGS_FILE: &str = r#"{"streams":[
    {"index":2,"type":"subtitle","codec":"hdmv_pgs_subtitle","language":"eng"}]}"#;

fn content(file: impl std::fmt::Display, track: impl std::fmt::Display) -> String {
    format!(r#"{{ subtitleContent(mediaFileId: "{file}", trackId: "{track}") }}"#)
}

#[tokio::test]
async fn subtitle_content_null_for_image_track() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, Some(b"x"), PGS_FILE).await;
        let sidecar = env.sidecar(file, "srt", SRT).await;

        let body = env.gql(Some(&ann), &content(file, 2)).await;
        assert_eq!(body, json!({"data": {"subtitleContent": null}}));
        let missing = env.gql(Some(&ann), &content(file, 9)).await;
        assert_eq!(missing, json!({"data": {"subtitleContent": null}}));

        let vtt = env.gql(Some(&ann), &content(file, sidecar)).await;
        let text = vtt["data"]["subtitleContent"].as_str().unwrap();
        assert!(text.starts_with("WEBVTT"), "{text}");
        assert!(text.contains("00:00:01.000 --> 00:00:02.000"), "{text}");
        let srt = env
            .gql(
                Some(&ann),
                &format!(
                    r#"{{ subtitleContent(mediaFileId: "{file}", trackId: "{sidecar}", format: SRT) }}"#
                ),
            )
            .await;
        assert!(
            srt["data"]["subtitleContent"]
                .as_str()
                .unwrap()
                .contains("00:00:01,000 --> 00:00:02,000")
        );
        // A format with no text conversion, a malformed id and an unknown
        // file all answer null.
        let pgs = env
            .gql(
                Some(&ann),
                &format!(
                    r#"{{ subtitleContent(mediaFileId: "{file}", trackId: "{sidecar}", format: PGS) }}"#
                ),
            )
            .await;
        assert_eq!(pgs["data"]["subtitleContent"], json!(null));
        let bad = env.gql(Some(&ann), &content("garbage", 2)).await;
        assert_eq!(bad["data"]["subtitleContent"], json!(null));

        // A restricted user gets no signal that the file exists.
        let tv_only = env.user(Some(&["tv"])).await;
        let hidden = env.gql(Some(&tv_only), &content(file, sidecar)).await;
        assert_eq!(hidden, json!({"data": {"subtitleContent": null}}));

        let nobody = env.gql(None, &content(file, sidecar)).await;
        assert!(
            nobody["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("Authentication required"),
            "{nobody}"
        );
    }
}

fn set_offset(file: impl std::fmt::Display, track: &str, ms: i64) -> String {
    format!(
        r#"mutation {{ setSubtitleOffset(mediaFileId: "{file}", trackRef: "{track}", offsetMs: {ms}) {{ trackRef offsetMs }} }}"#
    )
}

#[tokio::test]
async fn set_offset_requires_editor_and_bounds() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;

        for role in [Role::Readonly, Role::Guest] {
            let who = env.user_with_role(role, None).await;
            let body = env.gql(Some(&who), &set_offset(file, "3", 900)).await;
            assert_eq!(
                body["errors"][0]["message"],
                "You do not have permission to change subtitle timing"
            );
        }
        assert!(env.offsets_of(file).await.is_empty());

        let ann = env.user(None).await;
        let ok = env.gql(Some(&ann), &set_offset(file, "3", 1500)).await;
        assert_eq!(
            ok,
            json!({"data": {"setSubtitleOffset": {"trackRef": "3", "offsetMs": 1500}}})
        );
        // An upsert, not a second row; a limit value is accepted.
        let again = env.gql(Some(&ann), &set_offset(file, "3", -600_000)).await;
        assert_eq!(again["data"]["setSubtitleOffset"]["offsetMs"], -600_000);
        assert_eq!(env.offsets_of(file).await, [("3".to_owned(), -600_000)]);

        let high = env.gql(Some(&ann), &set_offset(file, "3", 600_001)).await;
        assert_eq!(
            high["errors"][0]["message"],
            "offset_ms: must be less than or equal to 600000"
        );
        let low = env.gql(Some(&ann), &set_offset(file, "3", -600_001)).await;
        assert_eq!(
            low["errors"][0]["message"],
            "offset_ms: must be greater than or equal to -600000"
        );
        let blank = env.gql(Some(&ann), &set_offset(file, "", 5)).await;
        assert_eq!(blank["errors"][0]["message"], "track_ref: can't be blank");
        assert_eq!(env.offsets_of(file).await, [("3".to_owned(), -600_000)]);

        // Unknown, malformed and hidden files are the same error.
        let tv_only = env.user(Some(&["tv"])).await;
        for (who, id) in [
            (&ann, uuid::Uuid::new_v4().to_string()),
            (&ann, "garbage".to_owned()),
            (&tv_only, file.to_string()),
        ] {
            let body = env.gql(Some(who), &set_offset(&id, "3", 5)).await;
            assert_eq!(body["errors"][0]["message"], "Media file not found");
        }

        let admin = env.user_with_role(Role::Admin, None).await;
        let body = env.gql(Some(&admin), &set_offset(file, "4", 7)).await;
        assert_eq!(body["data"]["setSubtitleOffset"]["offsetMs"], 7);
    }
}

#[tokio::test]
async fn track_settings_sorted() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;
        let other = env.file(movie, None, "{}").await;
        for (track, ms) in [("3", 300), ("10", 100), ("2", 200)] {
            env.offset(file, track, ms).await;
        }
        env.offset(other, "1", 1).await;
        let query = format!(
            r#"{{ subtitleTrackSettings(mediaFileId: "{file}") {{ trackRef offsetMs }} }}"#
        );

        // Reading stays open to roles that cannot write.
        let reader = env.user_with_role(Role::Readonly, None).await;
        let body = env.gql(Some(&reader), &query).await;
        assert_eq!(
            body["data"]["subtitleTrackSettings"],
            json!([
                {"trackRef": "10", "offsetMs": 100},
                {"trackRef": "2", "offsetMs": 200},
                {"trackRef": "3", "offsetMs": 300},
            ])
        );
        let tv_only = env.user(Some(&["tv"])).await;
        let hidden = env.gql(Some(&tv_only), &query).await;
        assert_eq!(hidden["data"]["subtitleTrackSettings"], json!([]));
        let bad = env
            .gql(
                Some(&reader),
                r#"{ subtitleTrackSettings(mediaFileId: "garbage") { trackRef } }"#,
            )
            .await;
        assert_eq!(bad["data"]["subtitleTrackSettings"], json!([]));
    }
}

#[tokio::test]
async fn subtitle_search_reports_unreachable_providers() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(None).await;
        let movie = env.movie("movie").await;
        let file = env.file(movie, None, "{}").await;
        let search = format!(
            r#"{{ subtitleSearch(mediaFileId: "{file}", languages: ["en"]) {{ results {{ token }} providers {{ name error }} }} }}"#
        );
        // Only the relay serves a movie by default; its port is closed.
        let body = env.gql(Some(&ann), &search).await;
        assert_eq!(
            body,
            json!({"data": {"subtitleSearch": {"results": [], "providers": [
                {"name": "Mydia Relay", "error": "Could not reach the provider"}
            ]}}})
        );

        let tv_only = env.user(Some(&["tv"])).await;
        let hidden = env.gql(Some(&tv_only), &search).await;
        assert_eq!(hidden["errors"][0]["message"], "Media file not found");

        let download = format!(
            r#"mutation {{ downloadSubtitle(mediaFileId: "{file}", token: "t") {{ trackId }} }}"#
        );
        let failed = env.gql(Some(&ann), &download).await;
        assert_eq!(
            failed["errors"][0]["message"],
            "This result is not valid. Search again."
        );
        let hidden = env.gql(Some(&tv_only), &download).await;
        assert_eq!(hidden["errors"][0]["message"], "Media file not found");
    }
}

#[test]
fn sdl_matches_elixir_for_subtitles_types() {
    #[derive(async_graphql::MergedObject, Default)]
    #[graphql(name = "RootQueryType")]
    struct Query(SubtitlesQuery);
    #[derive(async_graphql::MergedObject, Default)]
    #[graphql(name = "RootMutationType")]
    struct Mutation(SubtitlesMutation);
    let schema = Schema::build(Query::default(), Mutation::default(), EmptySubscription)
        .disable_suggestions()
        .finish();
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema.sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "subtitleSearch",
        "subtitleContent",
        "subtitleTrackSettings",
        "setSubtitleOffset",
        "downloadSubtitle",
        "SubtitleCandidate",
        "SubtitleProviderStatus",
        "SubtitleSearchPayload",
        "SubtitleTrackSetting",
    ];
    for name in names {
        assert!(
            !sdl::definitions(&ours, &[name]).is_empty(),
            "{name} is not defined"
        );
    }
    assert_eq!(
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names)
    );
}
