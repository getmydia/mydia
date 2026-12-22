//! The player GraphQL browse queries (`node`, `libraries`, `movie`,
//! `tvShow`, `episode`, `seasonEpisodes`), executed through a schema of
//! just this slice's objects, and `Library::playable_file`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::Arc;

use async_graphql::{EmptyMutation, EmptySubscription, MergedObject, Schema};
use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::AppState;
use mydia_http::services::ServicesBuilder;
use mydia_library::graphql::LibraryQuery;
use mydia_library::hooks::{
    ItemKey, LibraryPathData, LibraryPathDirectory, ProgressData, WatchState,
};
use mydia_library::{FileRef, Library, LibraryError};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(LibraryQuery);

// `LibraryMutation` has no fields yet, and an empty `RootMutationType` is
// not valid SDL, so this schema has no mutations.
fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
    Schema::build(Query::default(), EmptyMutation, EmptySubscription)
        .disable_suggestions()
        .finish()
}

fn principal(restrictions: Restrictions) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        Role::User,
        restrictions,
        None,
        AuthMethod::Session,
    )
}

fn user() -> Principal {
    principal(Restrictions::default())
}

fn restricted(categories: &[&str]) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    principal(Restrictions::new(Some(cats), None))
}

/// A `WatchState` that knows one movie's progress, for any user.
struct Watch(Uuid);

#[async_trait]
impl WatchState for Watch {
    async fn progress(
        &self,
        _user: &Principal,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, String> {
        Ok(keys
            .iter()
            .filter(|k| **k == ItemKey::Movie(self.0))
            .map(|k| {
                (
                    *k,
                    ProgressData {
                        position_seconds: 600,
                        duration_seconds: Some(6000),
                        completion_percentage: Some(10.0),
                        watched: false,
                        last_watched_at: Some(Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()),
                    },
                )
            })
            .collect())
    }
}

/// A `LibraryPathDirectory` holding one library at `/media`.
struct Paths(Uuid);

impl Paths {
    fn data(&self) -> LibraryPathData {
        LibraryPathData {
            id: self.0.to_string(),
            path: "/media".to_owned(),
            r#type: "mixed".to_owned(),
            monitored: true,
            scan_interval: Some(3600),
            last_scan_at: None,
            auto_organize: false,
            auto_import: true,
            write_nfo: false,
            auto_rename: true,
            tv_metadata_source: Some("tvdb".to_owned()),
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for Paths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![self.data()])
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok((id == self.0.to_string()).then(|| self.data()))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter(|id| **id == self.0)
            .map(|id| (*id, "/media".to_owned()))
            .collect())
    }
}

struct Env {
    db: TestDb,
    services: ServicesBuilder,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        Env {
            db: TestDb::migrated(backend).await,
            services: ServicesBuilder::default(),
        }
    }

    fn fixture(&self) -> Fixture<'_> {
        Fixture::new(self.db.db())
    }

    async fn state(self) -> (TestDb, AppState) {
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, self.db.db()).await.unwrap(), opts);
        let state = AppState {
            db: self.db.db().clone(),
            events: EventBus::new(4),
            config,
            clock: Arc::new(SystemClock),
            services: self.services.build(),
            settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
        };
        (self.db, state)
    }
}

async fn run(state: &AppState, who: &Principal, query: &str) -> Value {
    let ctx = GqlCtx::new(
        state.clone(),
        Some(who.clone()),
        Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        },
        None,
    );
    let mut resp = schema()
        .execute(async_graphql::Request::new(query).data(ctx))
        .await;
    errors::absinthe_compat(&mut resp);
    errors::to_json(&resp)
}

const MOVIE_FIELDS: &str = "
    id parent { id } ancestors { id } children { totalCount edges { cursor } pageInfo {
      hasNextPage hasPreviousPage startCursor endCursor } }
    isPlayable title originalTitle year tmdbId tvdbId imdbId category monitored addedAt
    overview runtime genres contentRating trailerUrl rating
    cast { name character profileUrl }
    similar { id }
    artwork { posterUrl backdropUrl thumbnailUrl }
    files {
      id resolution codec audioCodec hdrFormat dolbyVisionProfile dolbyVisionBlCompatId size
      bitrate fileName directory container duration streamUrl directPlayUrl
      directPlaySupported externalSubtitles { trackId } subtitles { trackId }
      preferredSubtitle { mode }
      segments { type startMs endMs }
      streams { index type codec language width height channels isDefault }
    }
    progress { positionSeconds durationSeconds percentage watched lastWatchedAt }
    watchStatus { watched percentage unwatchedEpisodeCount }
    isFavorite
";

#[tokio::test]
async fn movie_query_shape_matches_elixir_golden() {
    for backend in backends() {
        let mut env = Env::new(backend).await;
        let lib = env.fixture().insert_library_path("/media").await;
        env.services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Paths(lib)))
            .unwrap();
        let fx = env.fixture();
        let movie = fx
            .insert_movie(
                Item::new("Arrival")
                    .original_title("Story of Your Life")
                    .year(2016)
                    .category("movie")
                    .metadata(json!({
                        "tmdb_id": 329_865,
                        "overview": "Linguist meets heptapods.",
                        "runtime": 116,
                        "genres": ["Drama", "Science Fiction"],
                        "content_rating": "PG-13",
                        "vote_average": 7.6,
                        "poster_path": "/arrival.jpg",
                        "backdrop_path": "/arrival-bd.jpg",
                        "videos": [
                            {"site": "YouTube", "key": "tFMo3UJ4B4g", "type": "Trailer"},
                            {"site": "Vimeo", "key": "1"}
                        ],
                        "cast": [
                            {"name": "Amy Adams", "character": "Louise Banks",
                             "profile_path": "/amy.jpg"},
                            {"name": "Jeremy Renner", "character": null, "profile_path": null}
                        ]
                    })),
            )
            .await;
        let file = fx
            .insert_movie_file(
                movie,
                File::new()
                    .library(lib)
                    .resolution("1080p")
                    .size(4_000_000_000)
                    .bitrate(8_000_000)
                    .codecs("h264", "aac")
                    .metadata(json!({
                        "container": "mkv",
                        "duration": 6960.5,
                        "streams": [
                            {"index": 0, "type": "video", "codec": "h264",
                             "width": 1920, "height": 1080, "is_default": true},
                            {"index": 1, "type": "audio", "codec": "aac",
                             "language": "eng", "channels": 6},
                            {"index": 2, "type": "data", "codec": "bin_data"}
                        ]
                    })),
            )
            .await;
        fx.insert_segment(file, "credits", 6_500_000, 6_960_000, 0.9)
            .await;
        fx.insert_segment(file, "intro", 0, 90_000, 0.8).await;
        fx.insert_segment(file, "commercial", 100_000, 120_000, 0.2)
            .await;
        let (_db, state) = env.state().await;

        let body = run(
            &state,
            &user(),
            &format!("{{ movie(id: \"{movie}\") {{ {MOVIE_FIELDS} }} }}"),
        )
        .await;
        let golden = json!({"data": {"movie": {
            "addedAt": "2026-08-18T21:01:36Z",
            "ancestors": [{"id": movie.to_string()}],
            "artwork": {
                "backdropUrl": "https://image.tmdb.org/t/p/w1280/arrival-bd.jpg",
                "posterUrl": "https://image.tmdb.org/t/p/w500/arrival.jpg",
                "thumbnailUrl": null
            },
            "cast": [
                {"character": "Louise Banks", "name": "Amy Adams",
                 "profileUrl": "https://image.tmdb.org/t/p/w185/amy.jpg"},
                {"character": null, "name": "Jeremy Renner", "profileUrl": null}
            ],
            "category": "MOVIE",
            "children": {
                "edges": [],
                "pageInfo": {"endCursor": null, "hasNextPage": false,
                             "hasPreviousPage": false, "startCursor": null},
                "totalCount": 0
            },
            "contentRating": "PG-13",
            "files": [{
                "audioCodec": "aac",
                "bitrate": 8_000_000,
                "codec": "h264",
                "container": "mkv",
                "directPlaySupported": true,
                "directPlayUrl": format!("/api/v1/stream/file/{file}?strategy=DIRECT_PLAY"),
                "directory": "/media/f",
                "dolbyVisionBlCompatId": null,
                "dolbyVisionProfile": null,
                "duration": 6960.5,
                "externalSubtitles": [],
                "fileName": format!("{file}.mkv"),
                "hdrFormat": null,
                "id": file.to_string(),
                "preferredSubtitle": null,
                "resolution": "1080p",
                "segments": [
                    {"endMs": 90_000, "startMs": 0, "type": "INTRO"},
                    {"endMs": 6_960_000, "startMs": 6_500_000, "type": "CREDITS"}
                ],
                "size": 4_000_000_000_i64,
                "streamUrl": format!("/api/v1/stream/file/{file}"),
                "streams": [
                    {"channels": null, "codec": "h264", "height": 1080, "index": 0,
                     "isDefault": true, "language": null, "type": "VIDEO", "width": 1920},
                    {"channels": 6, "codec": "aac", "height": null, "index": 1,
                     "isDefault": null, "language": "eng", "type": "AUDIO", "width": null}
                ],
                "subtitles": []
            }],
            "genres": ["Drama", "Science Fiction"],
            "id": movie.to_string(),
            "imdbId": null,
            "isFavorite": false,
            "isPlayable": true,
            "monitored": true,
            "originalTitle": "Story of Your Life",
            "overview": "Linguist meets heptapods.",
            "parent": null,
            "progress": null,
            "rating": 7.6,
            "runtime": 116,
            "similar": [],
            "title": "Arrival",
            "tmdbId": null,
            "trailerUrl": "https://www.youtube.com/watch?v=tFMo3UJ4B4g",
            "tvdbId": null,
            "watchStatus": {"percentage": null, "unwatchedEpisodeCount": null,
                            "watched": false},
            "year": 2016
        }}});
        assert_eq!(body, golden, "{backend:?}");
    }
}

#[tokio::test]
async fn season_id_is_node_encoded_others_raw() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let fx = env.fixture();
        let show = fx.insert_show(Item::new("Severance")).await;
        let ep = fx
            .insert_episode_with(show, &Episode::new(2, 1).title("Hello, Ms. Cobel"))
            .await;
        let (_db, state) = env.state().await;

        let body = run(
            &state,
            &user(),
            &format!(
                "{{ episode(id: \"{ep}\") {{ id seasonNumber episodeNumber
                     parent {{ id ... on Season {{ seasonNumber }} }}
                     ancestors {{ id }} }}
                   tvShow(id: \"{show}\") {{ id seasons {{ id seasonNumber }} }} }}"
            ),
        )
        .await;
        let season = format!("season:{show}:2");
        assert_eq!(
            body,
            json!({"data": {
                "episode": {
                    "id": ep.to_string(),
                    "seasonNumber": 2,
                    "episodeNumber": 1,
                    "parent": {"id": season, "seasonNumber": 2},
                    "ancestors": [{"id": ep.to_string()}, {"id": season},
                                  {"id": show.to_string()}]
                },
                "tvShow": {"id": show.to_string(),
                           "seasons": [{"id": season, "seasonNumber": 2}]}
            }}),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn node_query_resolves_each_kind() {
    for backend in backends() {
        let mut env = Env::new(backend).await;
        let lib = env.fixture().insert_library_path("/media").await;
        env.services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Paths(lib)))
            .unwrap();
        let fx = env.fixture();
        let movie = fx.insert_movie(Item::new("Heat")).await;
        let show = fx.insert_show(Item::new("The Wire")).await;
        let ep = fx.insert_episode_with(show, &Episode::new(1, 3)).await;
        let (_db, state) = env.state().await;

        let q = |id: String| {
            format!(
                "{{ node(id: \"{id}\") {{ __typename id isPlayable
                     ... on Movie {{ title }} ... on TvShow {{ title }}
                     ... on Season {{ seasonNumber }} ... on Episode {{ episodeNumber }}
                     ... on LibraryPath {{ path }} }} }}"
            )
        };
        let cases = [
            (
                format!("movie:{movie}"),
                json!({"__typename": "Movie",
                "id": movie.to_string(), "isPlayable": false, "title": "Heat"}),
            ),
            (
                format!("show:{show}"),
                json!({"__typename": "TvShow",
                "id": show.to_string(), "isPlayable": false, "title": "The Wire"}),
            ),
            (
                format!("season:{show}:1"),
                json!({"__typename": "Season",
                "id": format!("season:{show}:1"), "isPlayable": false, "seasonNumber": 1}),
            ),
            (
                format!("episode:{ep}"),
                json!({"__typename": "Episode",
                "id": ep.to_string(), "isPlayable": false, "episodeNumber": 3}),
            ),
            (
                format!("library:{lib}"),
                json!({"__typename": "LibraryPath",
                "id": lib.to_string(), "isPlayable": false, "path": "/media"}),
            ),
        ];
        for (id, want) in cases {
            let body = run(&state, &user(), &q(id.clone())).await;
            assert_eq!(body, json!({"data": {"node": want}}), "{backend:?} {id}");
        }

        // Unknown prefixes and missing rows are errors, as in Elixir.
        for (id, message) in [
            ("nope:1".to_owned(), "Invalid node ID"),
            (format!("movie:{}", Uuid::new_v4()), "Movie not found"),
            (format!("season:{show}:9"), "Season not found"),
            (
                format!("library:{}", Uuid::new_v4()),
                "Library path not found",
            ),
        ] {
            let body = run(&state, &user(), &q(id.clone())).await;
            assert_eq!(body["data"], json!({"node": null}), "{backend:?} {id}");
            assert_eq!(body["errors"][0]["message"], message, "{backend:?} {id}");
            assert_eq!(
                body["errors"][0]["path"],
                json!(["node"]),
                "{backend:?} {id}"
            );
        }

        let body = run(
            &state,
            &user(),
            "{ libraries { id path type tvMetadataSource } }",
        )
        .await;
        assert_eq!(
            body,
            json!({"data": {"libraries": [{"id": lib.to_string(), "path": "/media",
                "type": "MIXED", "tvMetadataSource": "tvdb"}]}}),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn restricted_user_movie_is_null_and_node_errors_like_elixir() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let fx = env.fixture();
        let anime = fx
            .insert_movie(Item::new("Akira").category("anime_movie"))
            .await;
        let plain = fx.insert_movie(Item::new("Heat").category("movie")).await;
        let (_db, state) = env.state().await;
        let kid = restricted(&["movie"]);

        let body = run(
            &state,
            &kid,
            &format!("{{ movie(id: \"{anime}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(
            body,
            json!({"data": {"movie": null}, "errors": [{"message": "Movie not found",
                "path": ["movie"], "locations": [{"line": 1, "column": 3}]}]}),
            "{backend:?}"
        );
        let body = run(
            &state,
            &kid,
            &format!("{{ node(id: \"movie:{anime}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(
            body,
            json!({"data": {"node": null}, "errors": [{"message": "Movie not found",
                "path": ["node"], "locations": [{"line": 1, "column": 3}]}]}),
            "{backend:?}"
        );
        // The same user sees an allowed movie, and an unrestricted one sees both.
        let body = run(
            &state,
            &kid,
            &format!("{{ movie(id: \"{plain}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(body, json!({"data": {"movie": {"id": plain.to_string()}}}));
        let body = run(
            &state,
            &user(),
            &format!("{{ movie(id: \"{anime}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(body, json!({"data": {"movie": {"id": anime.to_string()}}}));
        // Playable files follow the same scope.
        let lib = Library::from_state(&state);
        assert!(matches!(
            lib.playable_file(&kid, FileRef::Movie(anime)).await,
            Err(LibraryError::NotFound)
        ));
    }
}

#[tokio::test]
async fn restricted_user_season_episodes_hidden() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let fx = env.fixture();
        let show = fx
            .insert_show(Item::new("Cowboy Bebop").category("anime_series"))
            .await;
        let e2 = fx.insert_episode_with(show, &Episode::new(1, 2)).await;
        let e1 = fx.insert_episode_with(show, &Episode::new(1, 1)).await;
        fx.insert_episode_with(show, &Episode::new(2, 1)).await;
        let (_db, state) = env.state().await;
        let q = format!(
            "{{ seasonEpisodes(showId: \"{show}\", seasonNumber: 1) {{ id episodeNumber }} }}"
        );

        let body = run(&state, &user(), &q).await;
        assert_eq!(
            body,
            json!({"data": {"seasonEpisodes": [
                {"id": e1.to_string(), "episodeNumber": 1},
                {"id": e2.to_string(), "episodeNumber": 2}
            ]}}),
            "{backend:?}"
        );
        let kid = restricted(&["tv_show"]);
        let body = run(&state, &kid, &q).await;
        assert_eq!(body, json!({"data": {"seasonEpisodes": []}}), "{backend:?}");
        let body = run(
            &state,
            &kid,
            &format!("{{ episode(id: \"{e1}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(body["data"], json!({"episode": null}), "{backend:?}");
        assert_eq!(body["errors"][0]["message"], "Episode not found");
        let body = run(
            &state,
            &kid,
            &format!("{{ tvShow(id: \"{show}\") {{ id }} }}"),
        )
        .await;
        assert_eq!(body["errors"][0]["message"], "TV show not found");
    }
}

#[tokio::test]
async fn watch_state_hook_feeds_progress() {
    for backend in backends() {
        let mut env = Env::new(backend).await;
        let fx = env.fixture();
        let watched = fx.insert_movie(Item::new("Heat")).await;
        let other = fx.insert_movie(Item::new("Ronin")).await;
        env.services
            .insert::<dyn WatchState>(Arc::new(Watch(watched)))
            .unwrap();
        let (_db, state) = env.state().await;

        let q = |id: Uuid| {
            format!(
                "{{ movie(id: \"{id}\") {{
                     progress {{ positionSeconds durationSeconds percentage watched lastWatchedAt }}
                     watchStatus {{ watched percentage unwatchedEpisodeCount }} }} }}"
            )
        };
        let body = run(&state, &user(), &q(watched)).await;
        assert_eq!(
            body,
            json!({"data": {"movie": {
                "progress": {"positionSeconds": 600, "durationSeconds": 6000,
                             "percentage": 10.0, "watched": false,
                             "lastWatchedAt": "2026-09-01T12:00:00Z"},
                "watchStatus": {"watched": false, "percentage": 10.0,
                                "unwatchedEpisodeCount": null}
            }}}),
            "{backend:?}"
        );
        let body = run(&state, &user(), &q(other)).await;
        assert_eq!(
            body,
            json!({"data": {"movie": {
                "progress": null,
                "watchStatus": {"watched": false, "percentage": null,
                                "unwatchedEpisodeCount": null}
            }}}),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn playable_file_picks_highest_resolution_version() {
    for backend in backends() {
        let mut env = Env::new(backend).await;
        let lib_id = env.fixture().insert_library_path("/media").await;
        env.services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Paths(lib_id)))
            .unwrap();
        let fx = env.fixture();
        let movie = fx.insert_movie(Item::new("Heat")).await;
        fx.insert_movie_file(
            movie,
            File::new().library(lib_id).resolution("1080p").bitrate(20),
        )
        .await;
        // Trashed and extra files never play, however good.
        fx.insert_movie_file(
            movie,
            File::new().library(lib_id).resolution("2160p").trashed(),
        )
        .await;
        fx.insert_movie_file(
            movie,
            File::new()
                .library(lib_id)
                .resolution("2160p")
                .extra("trailer"),
        )
        .await;
        let low = fx
            .insert_movie_file(
                movie,
                File::new().library(lib_id).resolution("720p").bitrate(99),
            )
            .await;
        let best = fx
            .insert_movie_file(
                movie,
                File::new()
                    .library(lib_id)
                    .resolution("1080p")
                    .bitrate(30)
                    .codecs("hevc", "eac3")
                    .metadata(json!({"container": "mkv", "duration": 10.0,
                        "streams": [{"index": 0, "type": "video", "codec": "hevc"}]})),
            )
            .await;
        let show = fx.insert_show(Item::new("The Wire")).await;
        let ep = fx.insert_episode(show, 1, None, true).await;
        let ep_file = fx
            .insert_episode_file(&[ep], File::new().library(lib_id).resolution("480p"))
            .await;
        let empty = fx.insert_movie(Item::new("No files")).await;
        let (_db, state) = env.state().await;
        let lib = Library::from_state(&state);

        let file = lib
            .playable_file(&user(), FileRef::Movie(movie))
            .await
            .unwrap();
        assert_eq!(file.id, best, "{backend:?}");
        assert_eq!(file.media_item_id, Some(movie));
        assert_eq!(file.video_codec.as_deref(), Some("hevc"));
        assert_eq!(file.audio_codec.as_deref(), Some("eac3"));
        assert_eq!(file.container.as_deref(), Some("mkv"));
        assert_eq!(file.bitrate, Some(30));
        assert_eq!(
            file.local_path,
            Some(PathBuf::from(format!("/media/f/{best}.mkv")))
        );
        assert_eq!(file.streams.as_ref().map(Vec::len), Some(1));

        let file = lib
            .playable_file(&user(), FileRef::File(low))
            .await
            .unwrap();
        assert_eq!(file.id, low);
        let file = lib
            .playable_file(&user(), FileRef::Episode(ep))
            .await
            .unwrap();
        assert_eq!(file.id, ep_file);
        assert_eq!(file.episode_id, Some(ep));
        assert!(matches!(
            lib.playable_file(&user(), FileRef::Movie(empty)).await,
            Err(LibraryError::NoFiles)
        ));
        assert!(matches!(
            lib.playable_file(&user(), FileRef::File(Uuid::new_v4()))
                .await,
            Err(LibraryError::NotFound)
        ));
    }
}

#[test]
fn sdl_matches_elixir_for_library_item_types() {
    let parity = include_str!("../PARITY.toml");
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    // Every `gql:` id in the ledger whose type or root field this schema
    // defines, plus the item types other slices' ledgers own.
    let mut names = BTreeSet::new();
    for line in parity.lines() {
        let Some(id) = line.strip_prefix("id = \"gql:") else {
            continue;
        };
        let (ty, field) = id.trim_end_matches('"').split_once('.').unwrap();
        names.insert(
            if matches!(ty, "Query" | "Mutation") {
                field
            } else {
                ty
            }
            .to_owned(),
        );
    }
    names.extend(
        [
            "WatchStatus",
            "Progress",
            "ShowNextUp",
            "SubtitleTrack",
            "SubtitlePreference",
            "SubtitlePreferenceMode",
            "SubtitleFormat",
            "MediaCategory",
            "MediaType",
            "LibraryType",
            "MediaStreamType",
            "SegmentType",
            "SortField",
            "SortDirection",
        ]
        .map(str::to_owned),
    );
    let all: Vec<&str> = names.iter().map(String::as_str).collect();
    let defined: Vec<&str> = all
        .iter()
        .copied()
        .filter(|n| !sdl::definitions(&ours, &[n]).is_empty())
        .collect();
    let expected = [
        "Artwork",
        "CalendarEntry",
        "CastMember",
        "Episode",
        "LibraryPath",
        "LibraryType",
        "MediaCategory",
        "MediaFile",
        "MediaSegment",
        "MediaStream",
        "MediaStreamType",
        "MediaType",
        "Movie",
        "MovieConnection",
        "MovieEdge",
        "Node",
        "NodeConnection",
        "NodeEdge",
        "PageInfo",
        "Progress",
        "RecentlyAddedItem",
        "Season",
        "SearchResult",
        "SearchResults",
        "SearchSection",
        "SegmentType",
        "ShowNextUp",
        "SortDirection",
        "SortField",
        "SortInput",
        "SubtitleFormat",
        "SubtitlePreference",
        "SubtitlePreferenceMode",
        "SubtitleTrack",
        "TvShow",
        "TvShowConnection",
        "TvShowEdge",
        "WatchStatus",
        "calendar",
        "episode",
        "libraries",
        "movie",
        "movies",
        "node",
        "recentlyAdded",
        "search",
        "seasonEpisodes",
        "trendingInLibrary",
        "tvShow",
        "tvShows",
    ];
    let mut got = defined.clone();
    got.sort_unstable();
    let mut want = expected.to_vec();
    want.sort_unstable();
    assert_eq!(got, want);
    assert_eq!(
        sdl::definitions(&ours, &defined),
        sdl::definitions(&theirs, &defined)
    );
}

/// `Episode.media_files` joins through `media_file_episodes` and is ordered
/// by file id, so a later episode of a multi-episode file plays that file,
/// and equal versions resolve to the lowest id.
#[tokio::test]
async fn an_episode_plays_every_file_that_covers_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let fx = env.fixture();
        let show = fx.insert_show(Item::new("Harbour Nine")).await;
        let first = fx.insert_episode(show, 1, None, true).await;
        let later = fx.insert_episode(show, 2, None, true).await;
        let mut files = Vec::new();
        for _ in 0..6 {
            files.push(fx.insert_episode_file(&[first, later], File::new()).await);
        }
        let (_db, state) = env.state().await;
        let lib = Library::from_state(&state);
        for episode in [first, later] {
            let r = FileRef::Episode(episode);
            let best = lib.playable_file(&user(), r).await.unwrap();
            assert!(files.contains(&best.id), "{backend:?}");
            let queued = lib
                .playable_file_by_resolution_priority(&user(), r)
                .await
                .unwrap();
            assert_eq!(Some(&queued.id), files.iter().min(), "{backend:?}");
        }
    }
}
