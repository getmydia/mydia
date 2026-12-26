//! Two-backend tests for `BatchMatcher`, `MetadataMatcher`, `FileIngest` decision
//! rules, and the `CandidateMatcher` seam invoked by `Library::scan::Scanner`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "test code"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::routing::get;
use common::{FakeRelay, config, now};
use mydia_config::SettingsRegistry;
use mydia_core::auth::Restrictions;
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::Library;
use mydia_library::hooks::MetadataLookup;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory, ScanRecord};
use mydia_library::scan::{CandidateMatcher, OutstandingCandidate, Scanner};
use mydia_metadata::lookup::MetadataLookupImpl;
use mydia_metadata::{
    AUTO_ACCEPT_THRESHOLD, BatchMatcher, MatchError, MatchType, Metadata, MetadataFeature,
    MetadataMatcher, Provider,
};
use sea_orm::ConnectionTrait as _;
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Default)]
struct FakePaths {
    paths: Mutex<Vec<LibraryPathData>>,
}

#[async_trait]
impl LibraryPathDirectory for FakePaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.paths.lock().unwrap().clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .paths
            .lock()
            .unwrap()
            .iter()
            .filter_map(|p| {
                let id = Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }

    async fn record_scan(&self, _id: Uuid, _record: ScanRecord) -> Result<(), String> {
        Ok(())
    }
}

fn lp(id: Uuid, path: &str, kind: &str, tv_source: Option<&str>) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: true,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: tv_source.map(str::to_owned),
    }
}

#[tokio::test]
async fn batch_matcher_collapses_season_folder_to_one_relay_search() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
        let library = Library::new(test_db.db().clone(), clock, events);

        let batch = BatchMatcher::new(MetadataMatcher::new(metadata, library));
        let path_data = lp(Uuid::new_v4(), "/tv", "series", Some("tvdb"));

        let candidates = vec![
            OutstandingCandidate {
                id: Uuid::new_v4(),
                relative_path: "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv".into(),
                absolute_path: "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv".into(),
                media_type: Some("tv_show".into()),
            },
            OutstandingCandidate {
                id: Uuid::new_v4(),
                relative_path: "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E02.mkv".into(),
                absolute_path: "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E02.mkv".into(),
                media_type: Some("tv_show".into()),
            },
            OutstandingCandidate {
                id: Uuid::new_v4(),
                relative_path: "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E03.mkv".into(),
                absolute_path: "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E03.mkv".into(),
                media_type: Some("tv_show".into()),
            },
        ];

        let results = batch
            .match_candidates(&path_data, &candidates, Some(Provider::Tvdb))
            .await;
        assert_eq!(results.len(), 3);
        assert_eq!(relay.hits("/tvdb/search").len(), 1);

        let r0 = results[0].as_ref().unwrap();
        let r1 = results[1].as_ref().unwrap();
        let r2 = results[2].as_ref().unwrap();
        assert_eq!(r0.provider_id, "81189");
        assert_eq!(r0.provider_type, Provider::Tvdb);
        assert!(r0.match_confidence >= AUTO_ACCEPT_THRESHOLD);
        assert_eq!(r1.provider_id, "81189");
        assert_eq!(r2.provider_id, "81189");
        assert_eq!(r0.parsed.episodes, vec![1]);
        assert_eq!(r1.parsed.episodes, vec![2]);
        assert_eq!(r2.parsed.episodes, vec![3]);
    }
}

#[tokio::test]
async fn metadata_matcher_matches_local_items_first_and_checks_episode_confidence() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
        let library = Library::new(test_db.db().clone(), clock, events);

        let movie_id = Uuid::new_v4();
        let show_id = Uuid::new_v4();
        let ep_id = Uuid::new_v4();

        execute_all(
            test_db.db(),
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, year, tmdb_id, inserted_at, updated_at) \
                     VALUES ('{movie_id}', 'movie', 'The Matrix', 1999, 603, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_items (id, type, title, year, tvdb_id, inserted_at, updated_at) \
                     VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 81189, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, inserted_at, updated_at) \
                     VALUES ('{ep_id}', '{show_id}', 1, 1, 'Pilot', '{TS}', '{TS}')"
                ),
            ],
        )
        .await;

        let matcher = MetadataMatcher::new(metadata, library);

        // Movie matches local DB with 0 relay calls.
        let m = matcher
            .match_file(
                "/movies/The Matrix (1999)/The.Matrix.1999.mkv",
                "/movies",
                "movies",
                None,
            )
            .await
            .unwrap();
        assert!(m.from_local_db);
        assert_eq!(m.provider_id, "603");
        assert_eq!(m.provider_type, Provider::Tmdb);
        assert_eq!(m.match_confidence, 0.95);

        // TV episode present in DB -> 0.95 confidence.
        let ep_ok = matcher
            .match_file(
                "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv",
                "/tv",
                "series",
                Some(Provider::Tvdb),
            )
            .await
            .unwrap();
        assert!(ep_ok.from_local_db);
        assert_eq!(ep_ok.provider_id, "81189");
        assert_eq!(ep_ok.match_confidence, 0.95);

        // TV episode missing from DB -> penalized to 0.6 (kept for review).
        let ep_miss = matcher
            .match_file(
                "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E99.mkv",
                "/tv",
                "series",
                Some(Provider::Tvdb),
            )
            .await
            .unwrap();
        assert!(ep_miss.from_local_db);
        assert_eq!(ep_miss.match_confidence, 0.6);

        assert!(relay.seen().is_empty());
    }
}

#[tokio::test]
async fn metadata_matcher_direct_id_lookup_and_cross_provider_fallback() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
        let library = Library::new(test_db.db().clone(), clock.clone(), events.clone());
        let matcher = MetadataMatcher::new(metadata, library.clone());

        let direct = matcher
            .match_file(
                "/movies/The Matrix (1999) [tmdb-603]/movie.mkv",
                "/movies",
                "movies",
                None,
            )
            .await
            .unwrap();
        assert_eq!(direct.match_type, MatchType::DirectIdLookup);
        assert_eq!(direct.provider_id, "603");
        assert_eq!(direct.match_confidence, 0.99);
        assert_eq!(relay.hits("/tmdb/movies/603").len(), 1);

        // Custom loopback relay that returns empty on TVDB search and a match on TMDB TV search.
        let app = Router::new()
            .route(
                "/tvdb/search",
                get(|| async { axum::Json(json!({"data": []})) }),
            )
            .route(
                "/tmdb/tv/search",
                get(|| async {
                    axum::Json(json!({
                        "results": [{
                            "id": 1396,
                            "name": "Breaking Bad",
                            "first_air_date": "2008-01-20",
                            "popularity": 500.0
                        }]
                    }))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let custom_cfg = config(
            &test_db,
            None,
            &[("METADATA_RELAY_URL", &format!("http://{addr}"))],
        )
        .await;
        let fallback_meta = Metadata::new(test_db.db().clone(), clock, custom_cfg);
        let fallback_matcher = MetadataMatcher::new(fallback_meta, library);

        let fallback = fallback_matcher
            .match_file(
                "/tv/Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv",
                "/tv",
                "series",
                Some(Provider::Tvdb),
            )
            .await
            .unwrap();
        assert_eq!(fallback.provider_type, Provider::Tmdb);
        assert_eq!(fallback.provider_id, "1396");
        assert!(!fallback.from_local_db);

        // A quality-only name parses as a movie with no title, so V3's
        // `MetadataMatcher.match_file/2` rejects it at the title step.
        assert_eq!(
            fallback_matcher
                .match_file("/movies/1080p.mkv", "/movies", "movies", None)
                .await
                .unwrap_err(),
            MatchError::NoTitleExtracted
        );
    }
}

#[tokio::test]
async fn candidate_matcher_seam_invoked_by_library_scanner() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);

        let root = tempfile::tempdir().unwrap();
        let movie_dir = root.path().join("The Matrix (1999)");
        std::fs::create_dir_all(&movie_dir).unwrap();
        std::fs::write(movie_dir.join("The.Matrix.1999.1080p.mkv"), b"video-bytes").unwrap();

        let lib_id = Uuid::new_v4();
        let root_str = root.path().display().to_string();
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO library_paths (id, path, type, auto_import, inserted_at, updated_at) \
                 VALUES ('{lib_id}', '{root_str}', 'movies', TRUE, '{TS}', '{TS}')"
            )],
        )
        .await;

        let paths = Arc::new(FakePaths::default());
        let path_data = lp(lib_id, &root_str, "movies", None);
        paths.paths.lock().unwrap().push(path_data.clone());

        let mut services = ServicesBuilder::default();
        services.insert::<dyn LibraryPathDirectory>(paths).unwrap();
        MetadataFeature
            .provide(
                &ProvideCtx {
                    db: test_db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: cfg.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: test_db.db().clone(),
            events,
            config: cfg,
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };

        assert!(state.services.get::<dyn CandidateMatcher>().is_some());
        let scanner = Scanner::from_state(&state);
        let summary = scanner.scan_library_path(&path_data).await.unwrap();
        assert_eq!(summary.candidates, 1);
        // The candidate matched the fixture movie and was promoted through the
        // library's FileIngest path as an unattended match.
        assert_eq!(summary.auto_linked, 1);
        // Confirm Scanner invoked MetadataCandidateMatcher which queried the relay.
        assert_eq!(relay.hits("/tmdb/movies/search").len(), 1);
        assert_eq!(relay.hits("/tmdb/movies/603").len(), 1);
        let row = test_db
            .db()
            .conn()
            .query_one_raw(sea_orm::Statement::from_string(
                test_db.db().conn().get_database_backend(),
                "SELECT COUNT(*) AS n FROM media_files",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.try_get::<i64>("", "n").unwrap(), 1);
    }
}

#[tokio::test]
async fn metadata_lookup_fetches_provider_metadata_and_matches_candidates() {
    use mydia_library::hooks::CandidateMatchOutcome;

    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
        let library = Library::new(test_db.db().clone(), clock.clone(), events);
        let lookup = MetadataLookupImpl::new(metadata, library);

        let movie = lookup
            .fetch_by_ref("tmdb", 603, "movie", false, None)
            .await
            .unwrap();
        assert_eq!(movie.title, "The Matrix");
        assert_eq!(movie.year, Some(1999));
        assert_eq!(movie.tmdb_id, Some(603));
        assert_eq!(movie.imdb_id.as_deref(), Some("tt0133093"));
        assert!(
            movie
                .metadata_json
                .as_deref()
                .unwrap()
                .contains("1999-03-30")
        );
        assert!(movie.episodes.is_empty());

        let show = lookup
            .fetch_by_ref("tvdb", 81189, "tv_show", true, None)
            .await
            .unwrap();
        assert_eq!(show.media_type, "tv_show");
        assert_eq!(show.tvdb_id, Some(81189));
        assert_eq!(show.year, Some(2008));
        assert!(show.episodes.len() >= 2, "{:?}", show.episodes);
        let s1e1 = show
            .episodes
            .iter()
            .find(|ep| ep.season_number == 1 && ep.episode_number == 1)
            .expect("season 1 episode");
        assert_eq!(s1e1.season_number, 1);
        assert_eq!(s1e1.episode_number, 1);
        assert_eq!(s1e1.provider_episode_id.as_deref(), Some("349232"));

        let unknown = lookup
            .fetch_by_ref("tmdb", 999_999, "movie", false, None)
            .await
            .unwrap_err();
        assert_eq!(unknown, mydia_library::hooks::MetadataFetchError::NotFound);

        let lp = lp(Uuid::new_v4(), "/movies", "movies", None);
        let candidate = OutstandingCandidate {
            id: Uuid::new_v4(),
            relative_path: "The Matrix (1999)/The.Matrix.1999.1080p.mkv".into(),
            absolute_path: "/movies/The Matrix (1999)/The.Matrix.1999.1080p.mkv".into(),
            media_type: Some("movie".into()),
        };
        let unknown_candidate = OutstandingCandidate {
            id: Uuid::new_v4(),
            relative_path: "No.Such.Film.1901.mkv".into(),
            absolute_path: "/movies/No.Such.Film.1901.mkv".into(),
            media_type: Some("movie".into()),
        };
        let outcomes = lookup
            .match_candidates(&lp, &[candidate.clone(), unknown_candidate.clone()])
            .await
            .unwrap();
        match outcomes.get(&candidate.id) {
            Some(CandidateMatchOutcome::Matched(m)) => {
                assert_eq!(m.provider_id, "603");
                assert_eq!(m.provider_type, "tmdb");
                assert_eq!(m.title, "The Matrix");
                assert!(m.confidence >= 0.85);
            }
            other => panic!("expected a movie match, got {other:?}"),
        }
        assert!(matches!(
            outcomes.get(&unknown_candidate.id),
            Some(CandidateMatchOutcome::NoMatch | CandidateMatchOutcome::Error(_))
        ));
    }
}

#[tokio::test]
async fn metadata_lookup_searches_with_year_fallback_filters_and_fetches_seasons() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let cfg = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(16);
        let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
        let library = Library::new(test_db.db().clone(), clock.clone(), events);
        let lookup = MetadataLookupImpl::new(metadata, library);

        // TMDB movie search maps the provider id, title, year and poster.
        let results = lookup
            .search(
                "tmdb",
                "movie",
                "The Matrix",
                Some(1999),
                &Restrictions::default(),
            )
            .await
            .unwrap();
        assert!(results.len() >= 2, "{backend:?}");
        let first = &results[0];
        assert_eq!(first.provider_id, "603");
        assert_eq!(first.provider, "tmdb");
        assert_eq!(first.media_type, "movie");
        assert_eq!(first.title.as_deref(), Some("The Matrix"));
        assert_eq!(first.year, Some(1999));
        assert!(first.poster_path.is_some());
        let hits = relay.hits("/tmdb/movies/search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].param("year"), Some("1999"));

        // Same query, but the year filter finds nothing: retried without it.
        relay.answer_query(
            "/tmdb/movies/search",
            "year",
            "1900",
            json!({"results": []}),
        );
        let fallback = lookup
            .search(
                "tmdb",
                "movie",
                "The Matrix",
                Some(1900),
                &Restrictions::default(),
            )
            .await
            .unwrap();
        assert_eq!(fallback[0].provider_id, "603");
        let hits = relay.hits("/tmdb/movies/search");
        assert_eq!(hits.len(), 3, "the year search and the retry");
        assert_eq!(hits[1].param("year"), Some("1900"));
        assert_eq!(hits[2].param("year"), None);

        // A restricted category limit drops hits `RemoteFilter` refuses.
        let hidden = lookup
            .search(
                "tmdb",
                "movie",
                "The Matrix",
                Some(1999),
                &Restrictions::new(Some(vec!["cartoon_movie".into()]), None),
            )
            .await
            .unwrap();
        assert!(hidden.is_empty(), "{backend:?}");
        let visible = lookup
            .search(
                "tmdb",
                "movie",
                "The Matrix",
                Some(1999),
                &Restrictions::new(Some(vec!["movie".into()]), None),
            )
            .await
            .unwrap();
        assert!(visible.iter().any(|r| r.provider_id == "603"));

        // TVDB show search keeps the TVDB provider and id.
        let shows = lookup
            .search(
                "tvdb",
                "tv_show",
                "Breaking Bad",
                Some(2008),
                &Restrictions::default(),
            )
            .await
            .unwrap();
        let show = shows.iter().find(|r| r.provider_id == "81189").unwrap();
        assert_eq!(show.provider, "tvdb");
        assert_eq!(show.media_type, "tv_show");
        assert_eq!(show.year, Some(2008));

        // Season fetches map to provider episodes, TVDB by its season id and
        // TMDB without one.
        let episodes = lookup
            .fetch_season("tvdb", 81189, 1, Some(30272), None)
            .await
            .unwrap();
        assert!(episodes.len() >= 2, "{backend:?}");
        let pilot = episodes
            .iter()
            .find(|ep| ep.season_number == 1 && ep.episode_number == 1)
            .unwrap();
        assert_eq!(pilot.provider_episode_id.as_deref(), Some("349232"));
        let tmdb_episodes = lookup
            .fetch_season("tmdb", 1396, 1, None, Some("en"))
            .await
            .unwrap();
        assert!(
            tmdb_episodes
                .iter()
                .any(|ep| ep.title.as_deref() == Some("Pilot"))
        );

        // Unknown providers and unknown ids are errors.
        assert!(matches!(
            lookup
                .search(
                    "imdb",
                    "movie",
                    "The Matrix",
                    None,
                    &Restrictions::default()
                )
                .await,
            Err(mydia_library::hooks::MetadataFetchError::Invalid(_))
        ));
        assert!(matches!(
            lookup.fetch_season("tvdb", 81189, 99, Some(1), None).await,
            Err(mydia_library::hooks::MetadataFetchError::NotFound
                | mydia_library::hooks::MetadataFetchError::Unavailable(_))
        ));
    }
}

/// Matches `paths` under `root` against local items `(type, title, year,
/// tmdb_id)` and returns each file's provider id, with the relay to count
/// lookups.
async fn match_paths(
    backend: mydia_db::Backend,
    root: &str,
    kind: &str,
    items: &[(&str, &str, i32, i64)],
    paths: &[&str],
) -> (Vec<Option<String>>, FakeRelay) {
    let test_db = TestDb::migrated(backend).await;
    let relay = FakeRelay::start().await;
    let cfg = config(&test_db, Some(&relay), &[]).await;
    let clock = Arc::new(FixedClock::new(now()));
    let metadata = Metadata::new(test_db.db().clone(), clock.clone(), cfg);
    let library = Library::new(test_db.db().clone(), clock, EventBus::new(16));
    for (kind, title, year, tmdb_id) in items {
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO media_items (id, type, title, year, tmdb_id, metadata_source, \
                 inserted_at, updated_at) VALUES ('{}', '{kind}', '{title}', {year}, {tmdb_id}, \
                 'tmdb', '{TS}', '{TS}')",
                Uuid::new_v4()
            )],
        )
        .await;
    }
    let candidates: Vec<OutstandingCandidate> = paths
        .iter()
        .map(|path| OutstandingCandidate {
            id: Uuid::new_v4(),
            relative_path: (*path).to_owned(),
            absolute_path: format!("{root}/{path}"),
            media_type: None,
        })
        .collect();
    let results = BatchMatcher::new(MetadataMatcher::new(metadata, library))
        .match_candidates(
            &lp(Uuid::new_v4(), root, kind, None),
            &candidates,
            Some(Provider::Tmdb),
        )
        .await;
    let ids = results
        .into_iter()
        .map(|result| result.ok().map(|found| found.provider_id))
        .collect();
    (ids, relay)
}

fn some(ids: &[&str]) -> Vec<Option<String>> {
    ids.iter().map(|id| Some((*id).to_owned())).collect()
}

#[tokio::test]
async fn different_films_in_one_folder_match_on_their_own() {
    let items = [
        ("movie", "Quiet Harbor", 1990, 11),
        ("movie", "Night Ferry", 2001, 12),
        ("movie", "Paper Lantern", 1977, 13),
        ("movie", "Paper Lantern", 2018, 14),
        ("movie", "Harbor", 1984, 15),
        ("movie", "Harbor Returns", 1997, 16),
    ];
    for backend in backends() {
        let (ids, _) = match_paths(
            backend,
            "/movies",
            "movies",
            &items,
            &[
                // A collection folder, with two versions of one film.
                "Action/Quiet Harbor (1990).mkv",
                "Action/Night Ferry (2001).mkv",
                "Action/Quiet.Harbor.1990.2160p.mkv",
                // A film and its remake in folders of the same name.
                "Paper Lantern (1977)/Paper Lantern (1977).mkv",
                "Paper Lantern (2018)/Paper Lantern (2018).mkv",
                // A sequel in a folder below the first film's.
                "Harbor/Harbor (1984)/Harbor (1984).mkv",
                "Harbor/Harbor Returns (1997)/Harbor Returns (1997).mkv",
            ],
        )
        .await;
        assert_eq!(
            ids,
            some(&["11", "12", "11", "13", "14", "15", "16"]),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn different_shows_in_one_folder_match_on_their_own() {
    let items = [
        ("tv_show", "Quiet Harbor", 1987, 21),
        ("tv_show", "Quiet Harbor", 2004, 22),
        ("tv_show", "Harbor", 1984, 23),
        ("tv_show", "Harbor Returns", 1997, 24),
        ("tv_show", "Night Ferry", 2001, 25),
    ];
    for backend in backends() {
        let (ids, _) = match_paths(
            backend,
            "/tv",
            "series",
            &items,
            &[
                "Quiet Harbor (1987)/Season 01/Quiet.Harbor.S01E01.mkv",
                "Quiet Harbor (2004)/Season 01/Quiet.Harbor.S01E01.mkv",
                "Harbor/Season 01/Harbor.S01E01.mkv",
                "Harbor/Harbor Returns (1997)/Season 01/Harbor.Returns.S01E01.mkv",
                "Recorded/Harbor.S01E02.mkv",
                "Recorded/Night.Ferry.S01E02.mkv",
            ],
        )
        .await;
        assert_eq!(
            ids,
            some(&["21", "22", "23", "24", "23", "25"]),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn the_seasons_of_a_show_share_one_lookup() {
    for backend in backends() {
        let (ids, relay) = match_paths(
            backend,
            "/tv",
            "series",
            &[],
            &[
                "Quiet Harbor (2008)/Season 01/Quiet.Harbor.S01E01.1080p.mkv",
                "Quiet Harbor (2008)/Season 01/Quiet Harbor - S01E02 - The Storm.mkv",
                "Quiet Harbor (2008)/Season 02/S02E01.mkv",
                "Quiet Harbor (2008)/Specials/Quiet.Harbor.S00E01.mkv",
            ],
        )
        .await;
        assert_eq!(ids.len(), 4);
        assert!(ids.iter().all(Option::is_some), "{backend:?} {ids:?}");
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            1
        );
        let searches = relay.hits("/tmdb/tv/search").len();
        let (alone, single) = match_paths(
            backend,
            "/tv",
            "series",
            &[],
            &["Quiet Harbor (2008)/Season 01/Quiet.Harbor.S01E01.1080p.mkv"],
        )
        .await;
        assert_eq!(alone, ids[..1], "{backend:?}");
        assert_eq!(searches, single.hits("/tmdb/tv/search").len());
    }
}
