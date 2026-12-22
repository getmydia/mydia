//! The player GraphQL playback fields: progress mutations, Continue
//! Watching, streaming sessions (relay caps) and the SDL against Elixir's.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::support;

use std::net::{IpAddr, Ipv4Addr};

use axum::http::{Method, StatusCode};
use mydia_core::auth::Restrictions;
use mydia_db::harness::backends;
use mydia_events::activity::ActivityRecord;
use mydia_graphql::{PeerConnection, Source, sdl};
use mydia_library::hooks::ItemKey;
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_streaming::graphql::{clamp_start_position, effective_quality};
use mydia_streaming::hls::manager::HlsManager;
use mydia_streaming::playback::Attr;
use serde_json::{Value, json};
use support::{Env, TS, error, schema};
use uuid::Uuid;

fn http() -> Source {
    Source::Http {
        ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
    }
}

fn peer(connection: PeerConnection) -> Source {
    Source::P2p { connection }
}

#[test]
fn quality_caps_and_start_clamp() {
    // Relay: capped whatever is asked; a non-positive value is no value.
    assert_eq!(effective_quality(true, None, None), (Some(2000), Some(720)));
    assert_eq!(
        effective_quality(true, Some(8000), Some(1080)),
        (Some(2000), Some(720))
    );
    assert_eq!(
        effective_quality(true, Some(1500), Some(480)),
        (Some(1500), Some(480))
    );
    assert_eq!(
        effective_quality(true, Some(0), Some(-1)),
        (Some(2000), Some(720))
    );
    // Otherwise as asked; non-positive is uncapped.
    assert_eq!(
        effective_quality(false, Some(8000), Some(1080)),
        (Some(8000), Some(1080))
    );
    assert_eq!(effective_quality(false, Some(0), Some(-5)), (None, None));
    // Inside the media.
    assert_eq!(clamp_start_position(None, Some(100.0)), 0);
    assert_eq!(clamp_start_position(Some(-3), Some(100.0)), 0);
    assert_eq!(clamp_start_position(Some(40), Some(100.0)), 40);
    assert_eq!(clamp_start_position(Some(500), Some(100.9)), 99);
    assert_eq!(clamp_start_position(Some(500), None), 500);
}

#[tokio::test]
async fn start_streaming_session_relay_clamped() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let folder = env.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(
            &folder,
            "film",
            &Synth {
                seconds: 12,
                width: 320,
                height: 240,
                ..Synth::default()
            },
        );
        let metadata = json!({"container": "mkv", "duration": 12.0, "width": 320, "height": 240});
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 codec, audio_codec, metadata, analyzed_at, inserted_at, updated_at) VALUES \
                 ('{file}', '{movie}', '{}', '{file}/film.mkv', 'H.264 (High)', 'AAC', \
                 '{metadata}', '{TS}', '{TS}', '{TS}')",
                env.library
            ),
        ])
        .await;
        let mut records = env.events.subscribe::<ActivityRecord>();
        let start = |args: &str| {
            format!(
                r#"mutation {{ startStreamingSession(fileId: "{file}", strategy: TRANSCODE{args}) {{
                    sessionId duration startPosition maxBitrate maxHeight playlistMode }} }}"#
            )
        };
        let result = |v: &Value| v["data"]["startStreamingSession"].clone();
        let caps = |v: &Value| {
            let r = result(v);
            (r["maxBitrate"].clone(), r["maxHeight"].clone())
        };

        // A relay peer is held to 2000 kbps / 720p whatever it asks.
        let v = env
            .gql(
                &p,
                peer(PeerConnection::Relay),
                &start(", maxBitrate: 8000, maxHeight: 1080"),
            )
            .await;
        assert_eq!(caps(&v), (json!(2000), json!(720)), "{v}");
        let r = result(&v);
        assert_eq!(r["duration"], json!(12.0));
        assert_eq!(r["playlistMode"], json!("WINDOW"));
        assert_eq!(r["startPosition"], json!(0));
        let v = env.gql(&p, peer(PeerConnection::Relay), &start("")).await;
        assert_eq!(caps(&v), (json!(2000), json!(720)), "{v}");
        let v = env
            .gql(
                &p,
                peer(PeerConnection::Relay),
                &start(", maxBitrate: 1200, maxHeight: 480"),
            )
            .await;
        assert_eq!(caps(&v), (json!(1200), json!(480)), "{v}");
        // A direct peer or HTTP gets what it asks; nothing asked is
        // uncapped.
        let v = env
            .gql(
                &p,
                peer(PeerConnection::Direct),
                &start(", maxBitrate: 8000, maxHeight: 1080"),
            )
            .await;
        assert_eq!(caps(&v), (json!(8000), json!(1080)), "{v}");
        let v = env.gql(&p, http(), &start(", maxBitrate: 0")).await;
        assert_eq!(caps(&v), (Value::Null, Value::Null), "{v}");
        // FULL: the whole file, start 0 whatever was asked.
        let v = env
            .gql(
                &p,
                http(),
                &start(", playlistMode: FULL, startPosition: 500"),
            )
            .await;
        assert_eq!(result(&v)["playlistMode"], json!("FULL"), "{v}");
        assert_eq!(result(&v)["startPosition"], json!(0), "{v}");

        // Every start is a play.
        let mut started = 0;
        while let Ok(r) = records.try_recv() {
            assert_eq!(r.kind, "playback.started");
            assert_eq!(r.resource_id, Some(movie));
            assert_eq!(r.metadata["origin"], json!("player"));
            started += 1;
        }
        assert!(started >= 6, "{started}");

        // Ending is always true, even for a gone or foreign session.
        let sid = result(&v)["sessionId"].as_str().unwrap().to_owned();
        for id in [sid.as_str(), "nope"] {
            let v = env
                .gql(
                    &p,
                    http(),
                    &format!(r#"mutation {{ endStreamingSession(sessionId: "{id}") }}"#),
                )
                .await;
            assert_eq!(v["data"]["endStreamingSession"], json!(true));
        }
        // A missing file fails as Elixir does.
        let v = env
            .gql(
                &p,
                http(),
                &format!(
                    r#"mutation {{ startStreamingSession(fileId: "{}", strategy: TRANSCODE) {{
                        sessionId }} }}"#,
                    Uuid::new_v4()
                ),
            )
            .await;
        assert_eq!(error(&v), "Failed to start streaming session");
        env.state
            .services
            .get::<HlsManager>()
            .unwrap()
            .stop_all()
            .await;
    }
}

#[tokio::test]
async fn start_streaming_session_probes_a_never_analyzed_file() {
    if require_ffmpeg().is_none() {
        return;
    }
    for backend in backends() {
        let env = Env::new(backend).await;
        let p = env.user(Restrictions::default()).await;
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let folder = env.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(
            &folder,
            "film",
            &Synth {
                seconds: 2,
                width: 320,
                height: 240,
                ..Synth::default()
            },
        );
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 metadata, inserted_at, updated_at) VALUES ('{file}', '{movie}', '{}', \
                 '{file}/film.mkv', '{{}}', '{TS}', '{TS}')",
                env.library
            ),
        ])
        .await;
        let v = env
            .gql(
                &p,
                http(),
                &format!(
                    r#"mutation {{ startStreamingSession(fileId: "{file}", strategy: TRANSCODE) {{
                        sessionId duration playlistMode }} }}"#
                ),
            )
            .await;
        let r = &v["data"]["startStreamingSession"];
        assert!(!r.is_null(), "{v}");
        let duration = r["duration"].as_f64().expect("probed duration");
        assert!((duration - 2.0).abs() < 0.5, "{duration}: {v}");
        // The probe wrote the file's metadata for later plays.
        let probed = mydia_library::Library::from_state(&env.state)
            .playable_file(&p, mydia_library::FileRef::File(file))
            .await
            .unwrap();
        assert!(probed.video_codec.is_some());
        assert!(probed.duration.is_some());
        env.state
            .services
            .get::<HlsManager>()
            .unwrap()
            .stop_all()
            .await;
    }
}

#[tokio::test]
async fn restricted_user_cannot_record_progress_for_hidden_item() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let kid = env
            .user(Restrictions::new(Some(vec!["anime".to_owned()]), None))
            .await;
        let (movie, _) = env.movie("Film", "movie").await;
        let (show, eps) = env.show("Show", "tv_show", &[(1, 1)]).await;
        let ep = eps[0];

        for (mutation, message) in [
            (
                format!(
                    r#"mutation {{ updateMovieProgress(movieId: "{movie}", positionSeconds: 10, durationSeconds: 100) {{ positionSeconds }} }}"#
                ),
                "Movie not found",
            ),
            (
                format!(
                    r#"mutation {{ updateEpisodeProgress(episodeId: "{ep}", positionSeconds: 10, durationSeconds: 100) {{ positionSeconds }} }}"#
                ),
                "Episode not found",
            ),
            (
                format!(r#"mutation {{ markMovieWatched(movieId: "{movie}") {{ id }} }}"#),
                "Movie not found",
            ),
            (
                format!(r#"mutation {{ markEpisodeWatched(episodeId: "{ep}") {{ id }} }}"#),
                "Episode not found",
            ),
            (
                format!(
                    r#"mutation {{ markSeasonWatched(showId: "{show}", seasonNumber: 1) {{ id }} }}"#
                ),
                "Show not found",
            ),
            (
                format!(r#"mutation {{ markEpisodesUpToWatched(episodeId: "{ep}") {{ id }} }}"#),
                "Episode not found",
            ),
            (
                format!(
                    r#"mutation {{ removeFromContinueWatching(mediaItemId: "{movie}") {{ removed }} }}"#
                ),
                "Media item not found",
            ),
        ] {
            let v = env.gql(&kid, http(), &mutation).await;
            assert_eq!(error(&v), message, "{mutation}: {v}");
        }
        for uri in [
            format!("/api/v1/playback/movie/{movie}"),
            format!("/api/v1/playback/episode/{ep}"),
        ] {
            let (status, _) = env
                .request(
                    Method::POST,
                    &uri,
                    Some(&kid),
                    Some(r#"{"position_seconds": 10, "duration_seconds": 100}"#),
                )
                .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
        }
        let pb = env.playback();
        for key in [ItemKey::Movie(movie), ItemKey::Episode(ep)] {
            assert!(pb.get(kid.user_id, key).await.unwrap().is_none());
        }

        // The same mutations work for a viewer who may see the titles.
        let ann = env.user(Restrictions::default()).await;
        let v = env
            .gql(
                &ann,
                http(),
                &format!(
                    r#"mutation {{ updateEpisodeProgress(episodeId: "{ep}", positionSeconds: 300, durationSeconds: 1000) {{
                        positionSeconds durationSeconds percentage watched }} }}"#
                ),
            )
            .await;
        assert_eq!(
            v["data"]["updateEpisodeProgress"],
            json!({"positionSeconds": 300, "durationSeconds": 1000, "percentage": 30.0,
                   "watched": false}),
            "{v}"
        );
        let v = env
            .gql(
                &ann,
                http(),
                "{ continueWatching { id type state progress { positionSeconds } \
                   showId seasonNumber episodeNumber files { id } } }",
            )
            .await;
        let cards = v["data"]["continueWatching"].as_array().unwrap();
        assert_eq!(cards.len(), 1, "{v}");
        assert_eq!(cards[0]["id"], json!(ep.to_string()));
        assert_eq!(cards[0]["type"], json!("EPISODE"));
        assert_eq!(cards[0]["state"], json!("continue"));
        assert_eq!(cards[0]["showId"], json!(show.to_string()));
        assert_eq!(cards[0]["progress"]["positionSeconds"], json!(300));
        assert_eq!(cards[0]["files"].as_array().unwrap().len(), 1);
        // The restricted viewer's rail does not show another viewer's
        // progress, nor anything hidden.
        let v = env.gql(&kid, http(), "{ continueWatching { id } }").await;
        assert_eq!(v["data"]["continueWatching"], json!([]));
        // A validation failure reads as Elixir's joined changeset errors; a
        // non-positive duration falls back to the stored one, and there is
        // none for this movie.
        let v = env
            .gql(
                &ann,
                http(),
                &format!(
                    r#"mutation {{ updateMovieProgress(movieId: "{movie}", positionSeconds: -4, durationSeconds: 0) {{ positionSeconds }} }}"#
                ),
            )
            .await;
        assert_eq!(
            error(&v),
            "duration_seconds: can't be blank; position_seconds: must be greater than or equal to 0"
        );
    }
}

#[tokio::test]
async fn anonymous_rails_return_empty_lists() {
    // Elixir's `DiscoveryResolver` has no auth middleware on these three: an
    // anonymous query gets `{:ok, []}`, not an authentication error.
    for backend in backends() {
        let env = Env::new(backend).await;
        let v = env
            .gql_anonymous(
                http(),
                "{ continueWatching { id } upNext { episode { id } } unwatched { id } }",
            )
            .await;
        assert!(v.get("errors").is_none(), "{v}");
        assert_eq!(v["data"]["continueWatching"], json!([]), "{v}");
        assert_eq!(v["data"]["upNext"], json!([]), "{v}");
        assert_eq!(v["data"]["unwatched"], json!([]), "{v}");

        // Mutations keep their auth guard.
        let v = env
            .gql_anonymous(
                http(),
                &format!(
                    r#"mutation {{ markMovieWatched(movieId: "{}") {{ id }} }}"#,
                    Uuid::new_v4()
                ),
            )
            .await;
        assert_eq!(error(&v), "Authentication required", "{v}");
    }
}

#[test]
fn sdl_matches_elixir_for_playback_types() {
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "continueWatching",
        "upNext",
        "unwatched",
        "updateMovieProgress",
        "updateEpisodeProgress",
        "markMovieWatched",
        "markMovieUnwatched",
        "markEpisodeWatched",
        "markEpisodeUnwatched",
        "markSeasonWatched",
        "markSeasonUnwatched",
        "markEpisodesUpToWatched",
        "removeFromContinueWatching",
        "startStreamingSession",
        "endStreamingSession",
        "setAudioLanguagePreference",
        "setSubtitlePreference",
        "ContinueWatchingItem",
        "UpNextItem",
        "RemoveFromContinueWatchingResult",
        "StreamingSessionResult",
        "StreamingStrategy",
        "PlaylistMode",
        "AudioLanguagePreferenceResult",
        "SubtitlePreferenceResult",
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

/// `OnDeck` attaches `Episode.media_files`: the later episode of a
/// multi-episode file, which only `media_file_episodes` names, has it too.
#[tokio::test]
async fn a_card_for_a_later_episode_of_a_file_carries_the_file() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let user = env.user(Restrictions::default()).await;
        let (_, eps) = env.show("Harbour Nine", "tv_show", &[(1, 1), (1, 2)]).await;
        env.sql(&[
            format!("DELETE FROM media_files WHERE episode_id = '{}'", eps[1]),
            format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, \
                 updated_at) SELECT '{}', id, '{}', inserted_at, updated_at FROM media_files",
                Uuid::new_v4(),
                eps[1]
            ),
        ])
        .await;
        env.playback()
            .update(
                user.user_id,
                ItemKey::Episode(eps[0]),
                Attr::Int(990),
                Attr::Int(1000),
                "player",
            )
            .await
            .unwrap();
        let body = env
            .gql(&user, http(), "{ continueWatching { id files { id } } }")
            .await;
        let cards = body["data"]["continueWatching"].as_array().unwrap();
        assert_eq!(cards.len(), 1, "{backend:?} {body}");
        assert_eq!(cards[0]["id"], json!(eps[1]), "{backend:?}");
        assert_eq!(
            cards[0]["files"].as_array().unwrap().len(),
            1,
            "{backend:?}"
        );
        // Several files come by id, whatever order they were linked in.
        let mut ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        ids.sort_unstable();
        env.sql(&["DELETE FROM media_file_episodes".to_owned()])
            .await;
        for id in ids.iter().rev() {
            env.sql(&[
                format!(
                    "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
                     metadata, inserted_at, updated_at) VALUES ('{id}', '{}', '{}', '{id}.mkv', \
                     '{{}}', '{TS}', '{TS}')",
                    eps[1], env.library
                ),
                format!(
                    "INSERT INTO media_file_episodes (id, media_file_id, episode_id, \
                     inserted_at, updated_at) VALUES ('{}', '{id}', '{}', '{TS}', '{TS}')",
                    Uuid::new_v4(),
                    eps[1]
                ),
            ])
            .await;
        }
        let body = env
            .gql(&user, http(), "{ continueWatching { files { id } } }")
            .await;
        let files: Vec<&str> = body["data"]["continueWatching"][0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].as_str().unwrap())
            .collect();
        assert_eq!(files, ids.map(|id| id.to_string()), "{backend:?}");
    }
}

/// Without a category Elixir's query reads the movies, then the shows, each
/// by id (SQLite plans its two file subqueries that way), and a stable sort
/// keeps that order for equal keys.
#[tokio::test]
async fn unwatched_ties_are_movies_then_shows_by_id() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let user = env.user(Restrictions::default()).await;
        let (mut movies, mut shows) = (Vec::new(), Vec::new());
        for n in 0..4 {
            shows.push(env.show(&format!("Show {n}"), "tv_show", &[(1, 1)]).await.0);
            movies.push(env.movie(&format!("Film {n}"), "movie").await.0);
        }
        movies.sort_unstable();
        shows.sort_unstable();
        let expected: Vec<String> = movies.iter().chain(&shows).map(Uuid::to_string).collect();
        for direction in ["ASC", "DESC"] {
            let body = env
                .gql(
                    &user,
                    http(),
                    &format!(
                        "{{ unwatched(sort: {{field: YEAR, direction: {direction}}}) {{ id }} }}"
                    ),
                )
                .await;
            let ids: Vec<&str> = body["data"]["unwatched"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected, "{backend:?} {direction}");
        }
    }
}
