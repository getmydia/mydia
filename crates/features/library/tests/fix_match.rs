//! Fix Match (`Mydia.Media.FixMatch`) on both backends: provider resolution,
//! search, movie adoption with its `.nfo` rewrite, and the TV provider switch
//! with candidate demotion, Smart Space keeps, monitoring and rollback.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    reason = "test: a setup failure or an unexpected result must fail the test; TMDB and TVDB ids are distinct"
)]

use crate::common;
use crate::common::fakes::TestPaths;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone as _, Utc};
use common::{Episode, File, Fixture, Item};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_library::Library;
use mydia_library::entities::{episodes, import_candidates, media_files, media_items};
use mydia_library::fix_match::{FixMatchAdoptInput, FixMatchError, FixMatchSearchInput};
use mydia_library::hooks::{
    CandidateMatchOutcome, EpisodeKeeps, LibraryPathData, MediaNfoWriter, MetadataFetchError,
    MetadataLookup, ProviderEpisode, ProviderMetadata, ProviderSearchResult,
};
use mydia_library::scan::OutstandingCandidate;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use serde_json::{Value, json};
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 1, 12, 0, 0).unwrap()
}

fn admin() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

fn restricted(categories: &[&str], max_age: Option<i32>) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    Principal::new(
        Uuid::new_v4(),
        Role::User,
        Restrictions::new(Some(cats), max_age),
        None,
        AuthMethod::Session,
    )
}

fn episode(season: i32, number: i32, provider_id: &str) -> ProviderEpisode {
    ProviderEpisode {
        season_number: season,
        episode_number: number,
        title: Some(format!("S{season}E{number}")),
        air_date: None,
        absolute_number: None,
        provider_episode_id: Some(provider_id.to_owned()),
        metadata_json: None,
    }
}

type FetchCall = (String, i64, String, bool);
type SearchCall = (String, String, String, Option<i32>, bool);
type SeasonCall = (String, i64, i32, Option<i64>, Option<String>);

#[derive(Default)]
struct LookupState {
    fetch_calls: Vec<FetchCall>,
    search_calls: Vec<SearchCall>,
    season_calls: Vec<SeasonCall>,
    fetch: HashMap<(String, i64, String), ProviderMetadata>,
    seasons: HashMap<(String, i64, i32), Vec<ProviderEpisode>>,
    fail_fetch: bool,
    fail_search: bool,
    fail_seasons: HashSet<(String, i64, i32)>,
    search_results: Vec<ProviderSearchResult>,
}

#[derive(Clone, Default)]
struct FakeLookup {
    state: Arc<Mutex<LookupState>>,
}

impl FakeLookup {
    fn with_fetch(&self, provider: &str, id: i64, media_type: &str, meta: ProviderMetadata) {
        self.state
            .lock()
            .unwrap()
            .fetch
            .insert((provider.to_owned(), id, media_type.to_owned()), meta);
    }

    fn with_season(&self, provider: &str, id: i64, season: i32, eps: Vec<ProviderEpisode>) {
        self.state
            .lock()
            .unwrap()
            .seasons
            .insert((provider.to_owned(), id, season), eps);
    }

    fn fail_season(&self, provider: &str, id: i64, season: i32) {
        self.state
            .lock()
            .unwrap()
            .fail_seasons
            .insert((provider.to_owned(), id, season));
    }

    fn fail_search(&self) {
        self.state.lock().unwrap().fail_search = true;
    }

    fn fail_fetch(&self) {
        self.state.lock().unwrap().fail_fetch = true;
    }

    fn set_search_results(&self, results: Vec<ProviderSearchResult>) {
        self.state.lock().unwrap().search_results = results;
    }

    fn fetch_calls(&self) -> Vec<FetchCall> {
        self.state.lock().unwrap().fetch_calls.clone()
    }

    fn search_calls(&self) -> Vec<SearchCall> {
        self.state.lock().unwrap().search_calls.clone()
    }

    fn season_calls(&self) -> Vec<SeasonCall> {
        self.state.lock().unwrap().season_calls.clone()
    }
}

#[async_trait]
impl MetadataLookup for FakeLookup {
    async fn fetch_by_ref(
        &self,
        provider_type: &str,
        provider_id: i64,
        media_type: &str,
        fetch_episodes: bool,
        _season_order: Option<&str>,
    ) -> Result<ProviderMetadata, MetadataFetchError> {
        let mut state = self.state.lock().unwrap();
        state.fetch_calls.push((
            provider_type.to_owned(),
            provider_id,
            media_type.to_owned(),
            fetch_episodes,
        ));
        if state.fail_fetch {
            return Err(MetadataFetchError::Unavailable("relay down".into()));
        }
        state
            .fetch
            .get(&(provider_type.to_owned(), provider_id, media_type.to_owned()))
            .cloned()
            .ok_or(MetadataFetchError::NotFound)
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        _candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        Ok(HashMap::new())
    }

    async fn search(
        &self,
        provider_type: &str,
        media_type: &str,
        query: &str,
        year: Option<i32>,
        restrictions: &Restrictions,
    ) -> Result<Vec<ProviderSearchResult>, MetadataFetchError> {
        let mut state = self.state.lock().unwrap();
        state.search_calls.push((
            provider_type.to_owned(),
            media_type.to_owned(),
            query.to_owned(),
            year,
            restrictions.is_unrestricted(),
        ));
        if state.fail_search {
            return Err(MetadataFetchError::Unavailable("relay down".into()));
        }
        Ok(state.search_results.clone())
    }

    async fn fetch_season(
        &self,
        provider_type: &str,
        provider_id: i64,
        season_number: i32,
        tvdb_season_id: Option<i64>,
        original_language: Option<&str>,
    ) -> Result<Vec<ProviderEpisode>, MetadataFetchError> {
        let mut state = self.state.lock().unwrap();
        state.season_calls.push((
            provider_type.to_owned(),
            provider_id,
            season_number,
            tvdb_season_id,
            original_language.map(str::to_owned),
        ));
        let key = (provider_type.to_owned(), provider_id, season_number);
        if state.fail_seasons.contains(&key) {
            return Err(MetadataFetchError::Unavailable("season down".into()));
        }
        state
            .seasons
            .get(&key)
            .cloned()
            .ok_or(MetadataFetchError::NotFound)
    }
}

#[derive(Clone, Default)]
struct FakeKeeps {
    calls: Arc<Mutex<Vec<Uuid>>>,
    fail: Arc<Mutex<bool>>,
}

impl FakeKeeps {
    fn fail(&self) {
        *self.fail.lock().unwrap() = true;
    }

    fn calls(&self) -> Vec<Uuid> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl EpisodeKeeps for FakeKeeps {
    async fn carry_to_seasons(
        &self,
        _txn: &sea_orm::DatabaseTransaction,
        media_item_id: Uuid,
    ) -> Result<usize, String> {
        self.calls.lock().unwrap().push(media_item_id);
        if *self.fail.lock().unwrap() {
            return Err("keeps failed".into());
        }
        Ok(0)
    }
}

#[derive(Clone, Default)]
struct FakeNfo(Arc<Mutex<Vec<Uuid>>>);

impl FakeNfo {
    fn calls(&self) -> Vec<Uuid> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl MediaNfoWriter for FakeNfo {
    async fn maybe_write_nfos(
        &self,
        _library: &Library,
        media_item_id: Uuid,
    ) -> Result<(), String> {
        self.0.lock().unwrap().push(media_item_id);
        Ok(())
    }
}

struct Env {
    _test_db: TestDb,
    db: Db,
    bus: EventBus,
    lib: Library,
    lookup: FakeLookup,
    keeps: FakeKeeps,
    nfo: FakeNfo,
}

impl Env {
    async fn new(backend: mydia_db::Backend) -> Env {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let bus = EventBus::new(32);
        let lookup = FakeLookup::default();
        let keeps = FakeKeeps::default();
        let nfo = FakeNfo::default();
        let lib = Library::new(db.clone(), Arc::new(FixedClock::new(now())), bus.clone())
            .with_metadata_lookup(Arc::new(lookup.clone()))
            .with_episode_keeps(Arc::new(keeps.clone()))
            .with_media_nfo_writer(Arc::new(nfo.clone()));
        Env {
            _test_db: test_db,
            db,
            bus,
            lib,
            lookup,
            keeps,
            nfo,
        }
    }

    fn lib_with_paths(&self, paths: Vec<LibraryPathData>) -> Library {
        self.lib
            .clone()
            .with_library_paths(Arc::new(TestPaths::new(paths)))
    }
}

fn library_path(id: Uuid, kind: &str, provider: Option<&str>) -> LibraryPathData {
    let mut path = TestPaths::lp(id, "/library", kind);
    path.tv_metadata_source = provider.map(str::to_owned);
    path
}

async fn item_row(db: &Db, id: Uuid) -> media_items::Model {
    media_items::Entity::find_by_id(DbUuid(id))
        .one(db.conn())
        .await
        .unwrap()
        .unwrap()
}

async fn set_identity(
    db: &Db,
    id: Uuid,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    source: Option<&str>,
    pinned: bool,
) {
    let row = item_row(db, id).await;
    let mut am = row.into_active_model();
    am.tmdb_id = Set(tmdb_id);
    am.tvdb_id = Set(tvdb_id);
    am.metadata_source = Set(source.map(str::to_owned));
    am.metadata_source_pinned = Set(pinned);
    am.update(db.conn()).await.unwrap();
}

async fn set_season_order(db: &Db, id: Uuid, order: Option<&str>) {
    let row = item_row(db, id).await;
    let mut am = row.into_active_model();
    am.season_order = Set(order.map(str::to_owned));
    am.update(db.conn()).await.unwrap();
}

fn movie_metadata() -> ProviderMetadata {
    ProviderMetadata {
        provider_type: "tmdb".into(),
        provider_id: 603,
        media_type: "movie".into(),
        title: "The Matrix".into(),
        original_title: Some("The Matrix".into()),
        year: Some(1999),
        tmdb_id: Some(603),
        tvdb_id: None,
        imdb_id: Some("tt0133093".into()),
        metadata_json: Some(
            json!({
                "title": "The Matrix",
                "release_date": "1999-03-30",
                "overview": "Neo.",
                "genres": ["Animation"],
                "origin_country": ["JP"],
                "original_language": "ja",
                "content_rating": "R",
                "external_ids": {"tmdb": 603, "tvdb": 456}
            })
            .to_string(),
        ),
        episodes: Vec::new(),
    }
}

#[tokio::test]
async fn state_resolves_the_provider_and_current_id() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let movie = fx.insert_movie(Item::new("Old Movie").year(1999)).await;
        set_identity(&e.db, movie, Some(603), None, None, false).await;
        let state = e
            .lib
            .fix_match_state(&admin(), &movie.to_string())
            .await
            .unwrap();
        assert_eq!(state.provider, "tmdb");
        assert_eq!(state.current_provider_id.as_deref(), Some("603"));

        // A pinned show stays on its stored source.
        let pinned = fx.insert_show(Item::new("Pinned").year(2008)).await;
        set_identity(&e.db, pinned, Some(1), Some(22), Some("tvdb"), true).await;
        let state = e
            .lib
            .fix_match_state(&admin(), &pinned.to_string())
            .await
            .unwrap();
        assert_eq!(state.provider, "tvdb");
        assert_eq!(
            state.current_provider_id.as_deref(),
            Some("22"),
            "{backend:?}"
        );

        // A show in a series library uses the library's provider.
        let lp_tvdb = fx.insert_library_path_of("/tv", "series").await;
        let show = fx.insert_show(Item::new("Library Show").year(2008)).await;
        set_identity(&e.db, show, Some(31), Some(23), Some("tmdb"), false).await;
        let file = File::new().library(lp_tvdb).size(10);
        fx.insert_episode_file(&[fx.insert_episode(show, 1, None, true).await], file)
            .await;
        let lib = e.lib_with_paths(vec![library_path(lp_tvdb, "series", Some("tvdb"))]);
        let state = lib
            .fix_match_state(&admin(), &show.to_string())
            .await
            .unwrap();
        assert_eq!(state.provider, "tvdb");
        assert_eq!(state.current_provider_id.as_deref(), Some("23"));

        // Disagreeing libraries fall back to the stored source.
        let lp1 = fx.insert_library_path_of("/tv1", "series").await;
        let lp2 = fx.insert_library_path_of("/tv2", "mixed").await;
        let ambiguous = fx.insert_show(Item::new("Ambiguous")).await;
        set_identity(&e.db, ambiguous, Some(32), Some(24), Some("tvdb"), false).await;
        let ep = fx.insert_episode(ambiguous, 1, None, true).await;
        fx.insert_episode_file(&[ep], File::new().library(lp1))
            .await;
        fx.insert_episode_file(&[ep], File::new().library(lp2))
            .await;
        let lib = e.lib_with_paths(vec![
            library_path(lp1, "series", Some("tvdb")),
            library_path(lp2, "mixed", Some("tmdb")),
        ]);
        let state = lib
            .fix_match_state(&admin(), &ambiguous.to_string())
            .await
            .unwrap();
        assert_eq!(state.provider, "tvdb");
        assert_eq!(state.current_provider_id.as_deref(), Some("24"));

        // Read-only users may not open Fix Match; hidden items are not found.
        let readonly = Principal::new(
            Uuid::new_v4(),
            Role::Readonly,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        assert!(matches!(
            e.lib.fix_match_state(&readonly, &movie.to_string()).await,
            Err(FixMatchError::NotAllowed)
        ));
        assert!(matches!(
            e.lib.fix_match_state(&admin(), "not-a-uuid").await,
            Err(FixMatchError::NotFound)
        ));
    }
}

#[tokio::test]
async fn search_searches_the_target_provider_and_passes_restrictions() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("Wrong Movie").year(1999).category("movie").age(0))
            .await;
        set_identity(&e.db, movie, Some(1), None, None, false).await;
        e.lookup.set_search_results(vec![ProviderSearchResult {
            provider_id: "603".into(),
            provider: "tmdb".into(),
            media_type: "movie".into(),
            title: Some("The Matrix".into()),
            year: Some(1999),
            poster_path: Some("/p.jpg".into()),
        }]);
        let p = restricted(&["movie"], None);
        let outcome = e
            .lib
            .fix_match_search(
                &p,
                &movie.to_string(),
                &FixMatchSearchInput {
                    query: "  The Matrix ".into(),
                    year: Some(1999),
                    provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap();
        // A movie is always TMDB, whatever the form says.
        assert_eq!(outcome.provider, "tmdb");
        assert_eq!(
            e.lookup.search_calls(),
            vec![(
                "tmdb".to_string(),
                "movie".to_string(),
                "The Matrix".to_string(),
                Some(1999),
                false
            )]
        );
        assert_eq!(outcome.results.len(), 1);
        assert_eq!(outcome.results[0].provider_id, "603");
        assert_eq!(outcome.results[0].title.as_deref(), Some("The Matrix"));
        assert_eq!(outcome.results[0].year, Some(1999));
        assert_eq!(outcome.results[0].poster_path.as_deref(), Some("/p.jpg"));

        // Blank query performs no search.
        let blank = e
            .lib
            .fix_match_search(
                &admin(),
                &movie.to_string(),
                &FixMatchSearchInput::default(),
            )
            .await
            .unwrap();
        assert!(blank.results.is_empty());
        assert_eq!(e.lookup.search_calls().len(), 1);

        // A show can toggle to TVDB.
        let show = fx.insert_show(Item::new("Wrong Show")).await;
        set_identity(&e.db, show, Some(1), None, Some("tmdb"), false).await;
        let outcome = e
            .lib
            .fix_match_search(
                &admin(),
                &show.to_string(),
                &FixMatchSearchInput {
                    query: "Breaking Bad".into(),
                    year: None,
                    provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(outcome.provider, "tvdb");
        assert_eq!(e.lookup.search_calls().last().unwrap().0, "tvdb");
        assert_eq!(e.lookup.search_calls().last().unwrap().1, "tv_show");

        // An invalid toggle and provider failures are errors.
        assert!(matches!(
            e.lib
                .fix_match_search(
                    &admin(),
                    &show.to_string(),
                    &FixMatchSearchInput {
                        query: "x".into(),
                        provider: Some("imdb".into()),
                        ..FixMatchSearchInput::default()
                    }
                )
                .await,
            Err(FixMatchError::InvalidProviderType)
        ));
        e.lookup.fail_search();
        let error = e
            .lib
            .fix_match_search(
                &admin(),
                &show.to_string(),
                &FixMatchSearchInput {
                    query: "Breaking Bad".into(),
                    ..FixMatchSearchInput::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, FixMatchError::SearchFailed(_)), "{error:?}");
    }
}

#[tokio::test]
async fn movie_adopt_rewrites_identity_keeps_files_and_rewrites_nfos() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let lp = fx.insert_library_path("/movies").await;
        let movie = fx
            .insert_movie(
                Item::new("Old Movie")
                    .year(1999)
                    .category("movie")
                    .age(0)
                    .metadata(json!({"title": "Old Movie", "overview": "old"})),
            )
            .await;
        set_identity(&e.db, movie, Some(1), None, None, false).await;
        fx.insert_movie_file(movie, File::new().library(lp).size(123))
            .await;
        // A free cross-reference fills the absent provider id.
        let other = fx.insert_movie(Item::new("Other")).await;
        set_identity(&e.db, other, None, Some(999), None, false).await;
        e.lookup.with_fetch("tmdb", 603, "movie", movie_metadata());
        let mut activity = e.bus.subscribe::<ActivityRecord>();
        let mut updated = e.bus.subscribe::<mydia_library::ItemUpdated>();
        let outcome = e
            .lib
            .fix_match_adopt(
                &admin(),
                &movie.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "603".into(),
                    provider: Some("tmdb".into()),
                    candidate_provider: Some("tmdb".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(outcome.id, movie.to_string());
        assert_eq!(outcome.title, "The Matrix");
        assert_eq!(outcome.message, "Match changed to The Matrix");
        assert_eq!(
            e.lookup.fetch_calls(),
            vec![("tmdb".to_string(), 603, "movie".to_string(), false)]
        );
        let row = item_row(&e.db, movie).await;
        assert_eq!(row.title, "The Matrix");
        assert_eq!(row.original_title.as_deref(), Some("The Matrix"));
        assert_eq!(row.year, Some(1999));
        assert_eq!(row.tmdb_id, Some(603));
        assert_eq!(row.tvdb_id, Some(456));
        assert_eq!(row.imdb_id.as_deref(), Some("tt0133093"));
        assert_eq!(row.content_rating_age, Some(17));
        // `Refresh.write_metadata` does not reclassify: the category stays.
        assert_eq!(row.category.as_deref(), Some("movie"));
        let meta: Value = serde_json::from_str(row.metadata.as_deref().unwrap()).unwrap();
        assert_eq!(meta["title"], "The Matrix");
        // Files stay attached.
        let files = media_files::Entity::find()
            .filter(media_files::Column::MediaItemId.eq(DbUuid(movie)))
            .all(e.db.conn())
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        // The `.nfo` sidecars are rewritten after the write commits.
        assert_eq!(e.nfo.calls(), vec![movie]);

        let record = activity.try_recv().expect("activity record");
        assert_eq!(record.kind, "media_item.updated");
        assert_eq!(record.resource_id, Some(movie));
        assert_eq!(
            record.metadata["reason"],
            "Match changed from Old Movie to The Matrix"
        );
        assert_eq!(record.metadata["changes"]["title"]["old"], "Old Movie");
        assert_eq!(record.metadata["changes"]["title"]["new"], "The Matrix");
        assert_eq!(record.metadata["changes"]["tmdb_id"]["new"], 603);
        assert_eq!(record.metadata["changes"]["tvdb_id"]["new"], 456);
        let _ = updated.try_recv().expect("item updated event");

        // Adopting the id another movie holds is refused with its title.
        let e2 = Env::new(backend).await;
        let fx = Fixture::new(&e2.db);
        let a = fx.insert_movie(Item::new("Maybe Matrix")).await;
        set_identity(&e2.db, a, Some(1), None, None, false).await;
        let b = fx.insert_movie(Item::new("The Matrix")).await;
        set_identity(&e2.db, b, Some(603), None, None, false).await;
        let error = e2
            .lib
            .fix_match_adopt(
                &admin(),
                &a.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "603".into(),
                    provider: Some("tmdb".into()),
                    candidate_provider: Some("tmdb".into()),
                },
            )
            .await
            .unwrap_err();
        match &error {
            FixMatchError::AlreadyInLibrary {
                id,
                title,
                media_type,
            } => {
                assert_eq!(*id, b);
                assert_eq!(title, "The Matrix");
                assert_eq!(media_type, "movie");
                assert_eq!(
                    error.to_string(),
                    "The Matrix is already in your library. Use \"Not this movie\" on the files to move them there."
                );
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(e2.lookup.fetch_calls().len(), 0);

        // A candidate from another provider, an invalid id and a missing id.
        let mismatch = e2
            .lib
            .fix_match_adopt(
                &admin(),
                &a.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "123".into(),
                    provider: None,
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(mismatch, FixMatchError::ProviderMismatch { .. }));
        for (provider_id, expected) in [("abc", "invalid"), ("", "missing")] {
            let error = e2
                .lib
                .fix_match_adopt(
                    &admin(),
                    &a.to_string(),
                    &FixMatchAdoptInput {
                        provider_id: provider_id.into(),
                        ..FixMatchAdoptInput::default()
                    },
                )
                .await
                .unwrap_err();
            match expected {
                "invalid" => assert!(matches!(error, FixMatchError::InvalidProviderId)),
                _ => assert!(matches!(error, FixMatchError::ProviderIdRequired)),
            }
        }
        // Read-only callers are refused before any lookup.
        let readonly = Principal::new(
            Uuid::new_v4(),
            Role::Readonly,
            Restrictions::default(),
            None,
            AuthMethod::Session,
        );
        assert!(matches!(
            e2.lib
                .fix_match_adopt(&readonly, &a.to_string(), &FixMatchAdoptInput::default())
                .await,
            Err(FixMatchError::NotAllowed)
        ));
    }
}

#[tokio::test]
async fn movie_adopt_refuses_restricted_writes_and_fetch_failures() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let movie = fx
            .insert_movie(Item::new("Old Movie").year(1999).category("movie").age(0))
            .await;
        set_identity(&e.db, movie, Some(1), None, None, false).await;
        e.lookup.with_fetch("tmdb", 603, "movie", movie_metadata());
        let limited = restricted(&["movie"], Some(12));
        assert!(matches!(
            e.lib
                .fix_match_adopt(
                    &limited,
                    &movie.to_string(),
                    &FixMatchAdoptInput {
                        provider_id: "603".into(),
                        provider: Some("tmdb".into()),
                        candidate_provider: Some("tmdb".into()),
                    },
                )
                .await,
            Err(FixMatchError::Restricted)
        ));
        let row = item_row(&e.db, movie).await;
        assert_eq!(row.title, "Old Movie");
        assert_eq!(e.nfo.calls(), Vec::<Uuid>::new());

        // The category limit refuses too, before the write: the metadata
        // classifies as anime_movie, which the stored `movie` item may not
        // be moved into.
        let categories = restricted(&["movie"], None);
        assert!(matches!(
            e.lib
                .fix_match_adopt(
                    &categories,
                    &movie.to_string(),
                    &FixMatchAdoptInput {
                        provider_id: "603".into(),
                        provider: Some("tmdb".into()),
                        candidate_provider: Some("tmdb".into()),
                    },
                )
                .await,
            Err(FixMatchError::Restricted)
        ));

        let e2 = Env::new(backend).await;
        let fx = Fixture::new(&e2.db);
        let movie = fx.insert_movie(Item::new("Old Movie").year(1999)).await;
        set_identity(&e2.db, movie, Some(1), None, None, false).await;
        e2.lookup.fail_fetch();
        let error = e2
            .lib
            .fix_match_adopt(
                &admin(),
                &movie.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "603".into(),
                    ..FixMatchAdoptInput::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, FixMatchError::FetchFailed(_)), "{error:?}");
        assert_eq!(item_row(&e2.db, movie).await.title, "Old Movie");
    }
}

fn show_metadata() -> ProviderMetadata {
    ProviderMetadata {
        provider_type: "tvdb".into(),
        provider_id: 81189,
        media_type: "tv_show".into(),
        title: "Breaking Bad".into(),
        original_title: Some("Breaking Bad".into()),
        year: Some(2008),
        tmdb_id: Some(1396),
        tvdb_id: Some(81189),
        imdb_id: Some("tt0903747".into()),
        metadata_json: Some(
            json!({
                "title": "Breaking Bad",
                "first_air_date": "2008-01-20",
                "original_language": "en",
                "content_rating": "TV-MA",
                "genres": ["Drama"],
                "seasons": [
                    {"season_number": 1, "tvdb_season_id": 111},
                    {"season_number": 2, "tvdb_season_id": 222},
                    {"season_number": 3, "tvdb_season_id": 333}
                ],
                "id": 81189,
                "provider": "tvdb"
            })
            .to_string(),
        ),
        episodes: Vec::new(),
    }
}

struct ShowRig {
    show: Uuid,
    old_episodes: Vec<Uuid>,
    files: Vec<Uuid>,
    lp: Uuid,
}

async fn setup_show(e: &Env, fx: &Fixture<'_>) -> ShowRig {
    let lp = fx.insert_library_path_of("/tv", "series").await;
    let show = fx.insert_show(Item::new("Wrong Show").year(2008)).await;
    set_identity(&e.db, show, Some(1), Some(22), Some("tmdb"), false).await;
    set_season_order(&e.db, show, Some("dvd")).await;
    let ep1 = fx
        .insert_episode_with(show, &Episode::new(1, 1).title("Old Oner").monitored(true))
        .await;
    let ep2 = fx
        .insert_episode_with(show, &Episode::new(1, 2).title("Old Two").monitored(false))
        .await;
    let ep3 = fx
        .insert_episode_with(
            show,
            &Episode::new(2, 1).title("Old Two One").monitored(false),
        )
        .await;
    let f1 = fx
        .insert_episode_file(&[ep1], File::new().library(lp).size(100))
        .await;
    let f2 = fx
        .insert_episode_file(&[ep2], File::new().library(lp).size(200))
        .await;
    let f3 = fx
        .insert_episode_file(&[ep3], File::new().library(lp).size(300))
        .await;
    ShowRig {
        show,
        old_episodes: vec![ep1, ep2, ep3],
        files: vec![f1, f2, f3],
        lp,
    }
}

fn show_lib(e: &Env, lp: Uuid) -> Library {
    e.lib_with_paths(vec![library_path(lp, "series", Some("tmdb"))])
}

fn exact_episode_metadata() -> ProviderMetadata {
    let mut fetched = show_metadata();
    fetched.provider_type = "tmdb".into();
    fetched.provider_id = 1396;
    fetched.tmdb_id = Some(1396);
    fetched.tvdb_id = Some(81189);
    fetched.metadata_json = Some(
        json!({
            "title": "Breaking Bad",
            "first_air_date": "2008-01-20",
            "original_language": "en",
            "content_rating": "TV-MA",
            "genres": ["Drama"],
            "seasons": [
                {"season_number": 1, "tvdb_season_id": null}
            ],
            "id": 1396,
            "provider": "tmdb"
        })
        .to_string(),
    );
    fetched
}

/// A show on `first_episode` or `future` picks episodes within a season, which
/// a provider switch must not turn into the whole season.
#[tokio::test]
async fn show_adopt_keeps_episode_level_monitoring() {
    use mydia_library::edits::MonitoringPreset;
    /// What the show listed before the switch.
    #[derive(PartialEq, Debug, Clone, Copy)]
    enum Old {
        Same,
        NoPremiere,
        Empty,
    }
    for backend in backends() {
        for (preset, old, expected) in [
            (MonitoringPreset::FirstEpisode, Old::Same, vec![(1, 1)]),
            // S01E01 is new, and S01E02 may be the user's choice.
            (
                MonitoringPreset::FirstEpisode,
                Old::NoPremiere,
                vec![(1, 1), (1, 2)],
            ),
            // No episode to pick from before the switch.
            (MonitoringPreset::FirstEpisode, Old::Empty, vec![(1, 1)]),
            // The old rows are undated, so all count as upcoming.
            (
                MonitoringPreset::Future,
                Old::Same,
                vec![(1, 1), (1, 2), (2, 1), (3, 1)],
            ),
        ] {
            let e = Env::new(backend).await;
            let fx = Fixture::new(&e.db);
            let rig = setup_show(&e, &fx).await;
            let lib = show_lib(&e, rig.lp);
            if old == Old::NoPremiere {
                episodes::Entity::update_many()
                    .col_expr(episodes::Column::EpisodeNumber, 9.into())
                    .filter(episodes::Column::Id.eq(DbUuid(rig.old_episodes[0])))
                    .exec(e.db.conn())
                    .await
                    .unwrap();
            }
            lib.apply_episode_monitoring(&admin(), rig.show, preset)
                .await
                .unwrap();
            if old == Old::Empty {
                media_files::Entity::delete_many()
                    .filter(media_files::Column::Id.is_in(rig.files.iter().copied().map(DbUuid)))
                    .exec(e.db.conn())
                    .await
                    .unwrap();
                episodes::Entity::delete_many()
                    .filter(episodes::Column::MediaItemId.eq(DbUuid(rig.show)))
                    .exec(e.db.conn())
                    .await
                    .unwrap();
            }
            e.lookup
                .with_fetch("tvdb", 81189, "tv_show", show_metadata());
            e.lookup.with_season(
                "tvdb",
                81189,
                1,
                vec![episode(1, 1, "101"), episode(1, 2, "102")],
            );
            e.lookup
                .with_season("tvdb", 81189, 2, vec![episode(2, 1, "201")]);
            e.lookup
                .with_season("tvdb", 81189, 3, vec![episode(3, 1, "301")]);
            lib.fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap();
            let mut on: Vec<(i32, i32)> = episodes::Entity::find()
                .filter(episodes::Column::MediaItemId.eq(DbUuid(rig.show)))
                .filter(episodes::Column::Monitored.eq(true))
                .all(e.db.conn())
                .await
                .unwrap()
                .iter()
                .map(|e| (e.season_number, e.episode_number))
                .collect();
            on.sort_unstable();
            assert_eq!(on, expected, "{backend:?} {preset:?} {old:?}");
        }
    }
}

#[tokio::test]
async fn show_adopt_switches_provider_rebuilds_episodes_and_demotes_files() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        e.lookup
            .with_fetch("tvdb", 81189, "tv_show", show_metadata());
        e.lookup.with_season(
            "tvdb",
            81189,
            1,
            vec![episode(1, 1, "101"), episode(1, 2, "102")],
        );
        e.lookup
            .with_season("tvdb", 81189, 2, vec![episode(2, 1, "201")]);
        e.lookup
            .with_season("tvdb", 81189, 3, vec![episode(3, 1, "301")]);
        let mut activity = e.bus.subscribe::<ActivityRecord>();
        let mut updated = e.bus.subscribe::<mydia_library::ItemUpdated>();

        let outcome = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(outcome.title, "Breaking Bad");
        assert_eq!(outcome.message, "Match changed to Breaking Bad");

        // Seasons are fetched with the TVDB season id and original language.
        assert_eq!(
            e.lookup.season_calls(),
            vec![
                ("tvdb".into(), 81189, 1, Some(111), Some("en".into())),
                ("tvdb".into(), 81189, 2, Some(222), Some("en".into())),
                ("tvdb".into(), 81189, 3, Some(333), Some("en".into())),
            ]
        );
        assert_eq!(e.keeps.calls(), vec![rig.show]);

        let row = item_row(&e.db, rig.show).await;
        assert_eq!(row.title, "Breaking Bad");
        assert_eq!(row.year, Some(2008));
        assert_eq!(row.tmdb_id, None);
        assert_eq!(row.tvdb_id, Some(81189));
        assert_eq!(row.metadata_source.as_deref(), Some("tvdb"));
        // The library's provider is TMDB, so the switch pins the show.
        assert!(row.metadata_source_pinned);
        assert_eq!(row.season_order, None);
        assert_eq!(row.content_rating_age, Some(17));
        assert!(row.seasons_refreshed_at.is_some());

        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(rig.show)))
            .all(e.db.conn())
            .await
            .unwrap();
        assert_eq!(eps.len(), 4, "{backend:?}");
        assert!(eps.iter().all(|ep| !rig.old_episodes.contains(&ep.id.0)));
        assert!(eps.iter().all(|ep| ep.monitored.is_some()));
        // Season 1 had a monitored episode: its rebuilt episodes stay monitored.
        let s1: Vec<_> = eps.iter().filter(|e| e.season_number == 1).collect();
        assert_eq!(s1.len(), 2);
        assert!(s1.iter().all(|e| e.monitored == Some(true)));
        // Season 2 was unmonitored: its rebuilt episode stays unmonitored.
        let s2 = eps.iter().find(|e| e.season_number == 2).unwrap();
        assert_eq!(s2.monitored, Some(false));
        // Season 3 is new: the show's new-season monitoring applies.
        let s3 = eps.iter().find(|e| e.season_number == 3).unwrap();
        assert_eq!(s3.monitored, Some(true));
        assert!(
            eps.iter()
                .any(|e| e.provider_episode_id.as_deref() == Some("301"))
        );

        // Episode files left `media_files` and came back as import candidates
        // under the show's pre-switch identity and each episode's parsed info.
        let files = media_files::Entity::find()
            .filter(
                media_files::Column::EpisodeId.is_in(rig.old_episodes.iter().map(|id| DbUuid(*id))),
            )
            .all(e.db.conn())
            .await
            .unwrap();
        assert!(files.is_empty());
        let candidates = import_candidates::Entity::find()
            .all(e.db.conn())
            .await
            .unwrap();
        assert_eq!(candidates.len(), 3, "{backend:?}");
        let parsed: HashSet<(i32, i32)> = candidates
            .iter()
            .map(|c| {
                let info: Value = serde_json::from_str(c.parsed_info.as_deref().unwrap()).unwrap();
                assert_eq!(info["type"], "tv_show");
                let season = i32::try_from(info["season"].as_i64().unwrap()).unwrap();
                let episodes = info["episodes"].as_array().unwrap();
                assert_eq!(episodes.len(), 1);
                (
                    season,
                    i32::try_from(episodes[0].as_i64().unwrap()).unwrap(),
                )
            })
            .collect();
        assert_eq!(parsed, HashSet::from([(1, 1), (1, 2), (2, 1)]));
        assert!(candidates.iter().all(|c| {
            c.provider_type.as_deref() == Some("tmdb")
                && c.provider_id.as_deref() == Some("1")
                && c.title.as_deref() == Some("Wrong Show")
                && c.year == Some(2008)
                && c.media_type.as_deref() == Some("tv_show")
        }));

        let record = activity.try_recv().expect("activity record");
        assert_eq!(record.metadata["reason"], "Provider switched to tvdb");
        assert_eq!(record.metadata["changes"]["tvdb_id"]["old"], 22);
        assert_eq!(record.metadata["changes"]["tvdb_id"]["new"], 81189);
        assert_eq!(record.metadata["changes"]["tmdb_id"]["new"], Value::Null);
        let _ = updated.try_recv().expect("item updated event");
    }
}

#[tokio::test]
async fn show_switch_to_tmdb_fetches_seasons_without_tvdb_ids() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let lp = fx.insert_library_path_of("/tv", "series").await;
        let show = fx.insert_show(Item::new("Wrong Show").year(2008)).await;
        set_identity(&e.db, show, None, Some(22), Some("tvdb"), false).await;
        let ep = fx
            .insert_episode_with(show, &Episode::new(1, 1).monitored(true))
            .await;
        fx.insert_episode_file(&[ep], File::new().library(lp)).await;
        let lib = e.lib_with_paths(vec![library_path(lp, "series", Some("tvdb"))]);
        e.lookup
            .with_fetch("tmdb", 1396, "tv_show", exact_episode_metadata());
        e.lookup
            .with_season("tmdb", 1396, 1, vec![episode(1, 1, "101")]);
        let outcome = lib
            .fix_match_adopt(
                &admin(),
                &show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "1396".into(),
                    provider: Some("tmdb".into()),
                    candidate_provider: Some("tmdb".into()),
                },
            )
            .await
            .unwrap();
        assert_eq!(outcome.title, "Breaking Bad");
        assert_eq!(
            e.lookup.season_calls(),
            vec![("tmdb".into(), 1396, 1, None, Some("en".into()))]
        );
        let row = item_row(&e.db, show).await;
        assert_eq!(row.tmdb_id, Some(1396));
        assert_eq!(row.tvdb_id, None);
        assert_eq!(row.metadata_source.as_deref(), Some("tmdb"));
        // Pinned because the library uses TVDB and the fix moved to TMDB.
        assert!(row.metadata_source_pinned);
    }
}

#[tokio::test]
async fn show_switch_failures_and_refusals_leave_the_show_unharmed() {
    for backend in backends() {
        // A season fetch failure happens before any mutation.
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        e.lookup
            .with_fetch("tvdb", 81189, "tv_show", show_metadata());
        e.lookup
            .with_season("tvdb", 81189, 1, vec![episode(1, 1, "101")]);
        e.lookup
            .with_season("tvdb", 81189, 3, vec![episode(3, 1, "301")]);
        e.lookup.fail_season("tvdb", 81189, 2);
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, FixMatchError::SeasonFetchFailed { season: 2, .. }),
            "{error:?}"
        );
        assert_eq!(e.keeps.calls(), Vec::<Uuid>::new());
        assert_show_untouched(&e, &rig).await;
        let candidates = import_candidates::Entity::find()
            .all(e.db.conn())
            .await
            .unwrap();
        assert!(candidates.is_empty());

        // Missing tvdb_season_id for a TVDB target is a hard failure.
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        let mut bad = show_metadata();
        bad.metadata_json = Some(
            json!({
                "title": "Breaking Bad",
                "seasons": [{"season_number": 1}]
            })
            .to_string(),
        );
        e.lookup.with_fetch("tvdb", 81189, "tv_show", bad);
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            FixMatchError::MissingTvdbSeasonId { season: 1 }
        ));
        assert_show_untouched(&e, &rig).await;

        // No episodes at all.
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        let mut empty = show_metadata();
        empty.metadata_json = Some(json!({"title": "Empty", "seasons": []}).to_string());
        e.lookup.with_fetch("tvdb", 81189, "tv_show", empty);
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, FixMatchError::NoEpisodes), "{error:?}");
        assert_show_untouched(&e, &rig).await;

        // A failed keep carry rolls the whole transaction back.
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        e.keeps.fail();
        let mut single = show_metadata();
        single.metadata_json = Some(
            json!({
                "title": "Breaking Bad",
                "seasons": [{"season_number": 1, "tvdb_season_id": 111}]
            })
            .to_string(),
        );
        e.lookup.with_fetch("tvdb", 81189, "tv_show", single);
        e.lookup.with_season(
            "tvdb",
            81189,
            1,
            vec![episode(1, 1, "101"), episode(1, 2, "102")],
        );
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, FixMatchError::ProviderSwitchFailed(_)),
            "{error:?}"
        );
        assert_show_untouched(&e, &rig).await;
        let candidates = import_candidates::Entity::find()
            .all(e.db.conn())
            .await
            .unwrap();
        assert!(candidates.is_empty());

        // Fewer episodes created than fetched rolls the switch back.
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        let mut one_season = show_metadata();
        one_season.metadata_json = Some(
            json!({
                "title": "Breaking Bad",
                "seasons": [{"season_number": 1, "tvdb_season_id": 111}]
            })
            .to_string(),
        );
        e.lookup.with_fetch("tvdb", 81189, "tv_show", one_season);
        // Two episodes claiming episode 1 with different provider ids: the
        // second insert hits the unique number index and is swallowed.
        e.lookup.with_season(
            "tvdb",
            81189,
            1,
            vec![episode(1, 1, "101"), episode(1, 1, "102")],
        );
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                FixMatchError::IncompleteEpisodeRecreation {
                    expected: 2,
                    actual: 1
                }
            ),
            "{error:?}"
        );
        assert_show_untouched(&e, &rig).await;
        let candidates = import_candidates::Entity::find()
            .all(e.db.conn())
            .await
            .unwrap();
        assert!(candidates.is_empty());
        assert!(e.nfo.calls().is_empty());
    }
}

async fn assert_show_untouched(e: &Env, rig: &ShowRig) {
    let row = item_row(&e.db, rig.show).await;
    assert_eq!(row.title, "Wrong Show");
    assert_eq!(row.tmdb_id, Some(1));
    assert_eq!(row.tvdb_id, Some(22));
    assert_eq!(row.metadata_source.as_deref(), Some("tmdb"));
    assert_eq!(row.season_order.as_deref(), Some("dvd"));
    assert_eq!(row.seasons_refreshed_at, None);
    let eps = episodes::Entity::find()
        .filter(episodes::Column::MediaItemId.eq(DbUuid(rig.show)))
        .all(e.db.conn())
        .await
        .unwrap();
    let ids: HashSet<Uuid> = eps.iter().map(|ep| ep.id.0).collect();
    assert_eq!(ids, rig.old_episodes.iter().copied().collect());
    let files = media_files::Entity::find()
        .filter(media_files::Column::Id.is_in(rig.files.iter().map(|id| DbUuid(*id))))
        .all(e.db.conn())
        .await
        .unwrap();
    assert_eq!(files.len(), 3);
}

#[tokio::test]
async fn show_adopt_refuses_an_id_another_show_holds() {
    for backend in backends() {
        let e = Env::new(backend).await;
        let fx = Fixture::new(&e.db);
        let rig = setup_show(&e, &fx).await;
        let lib = show_lib(&e, rig.lp);
        let holder = fx.insert_show(Item::new("Holder Show")).await;
        set_identity(&e.db, holder, Some(1396), Some(81189), None, false).await;
        let error = lib
            .fix_match_adopt(
                &admin(),
                &rig.show.to_string(),
                &FixMatchAdoptInput {
                    provider_id: "81189".into(),
                    provider: Some("tvdb".into()),
                    candidate_provider: Some("tvdb".into()),
                },
            )
            .await
            .unwrap_err();
        match &error {
            FixMatchError::AlreadyInLibrary {
                id,
                title,
                media_type,
            } => {
                assert_eq!(*id, holder);
                assert_eq!(title, "Holder Show");
                assert_eq!(media_type, "tv_show");
                assert!(error.to_string().contains("Use \"Not this show\""));
            }
            other => panic!("unexpected error: {other:?}"),
        }
        assert_eq!(e.lookup.season_calls().len(), 0);
        assert_show_untouched(&e, &rig).await;
    }
}
