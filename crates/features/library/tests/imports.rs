//! Import runs, matching, review actions, promotion, drains and boot
//! reconciliation on both backends against real temporary directories.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::float_cmp,
    clippy::similar_names,
    reason = "test code: setup failures must fail the test"
)]

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, TimeZone as _, Utc};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_jobs::{Engine, Jobs};
use mydia_library::Library;
use mydia_library::hooks::{
    CandidateMatchOutcome, CandidateMatchResult, LibraryPathData, LibraryPathDirectory,
    MetadataFetchError, MetadataLookup, ProviderEpisode, ProviderMetadata, RequestAutoApprover,
    ScanRecord,
};
use mydia_library::imports::ingest::PromotionError;
use mydia_library::imports::jobs::{ApplyImportCandidatesWorker, ImportRunWorker};
use mydia_library::imports::review::{BulkSelection, CandidateStatus, QueueApplyResult};
use mydia_library::imports::run_files;
use mydia_library::imports::runs::{ImportMode, ImportPhaseOutcome};
use mydia_library::scan::OutstandingCandidate;
use sea_orm::{ConnectionTrait as _, Statement};
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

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

#[derive(Default)]
struct Dir {
    paths: Mutex<Vec<LibraryPathData>>,
}

#[async_trait]
impl LibraryPathDirectory for Dir {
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

#[expect(
    clippy::struct_excessive_bools,
    reason = "test fake toggles independent matching guards"
)]
#[derive(Default)]
struct FakeInner {
    fetch_calls: usize,
    match_calls: usize,
    fail_fetch: Option<MetadataFetchError>,
    fetch_not_found: bool,
    extra_match: bool,
    low_confidence: bool,
    cross_provider_tmdb: bool,
    /// How long each match call takes on the test clock.
    slow: Option<(Arc<FixedClock>, TimeDelta)>,
}

#[derive(Clone, Default)]
struct FakeLookup {
    inner: Arc<Mutex<FakeInner>>,
}

impl FakeLookup {
    fn set_fetch_error(&self, error: MetadataFetchError) {
        self.inner.lock().unwrap().fail_fetch = Some(error);
    }

    fn set_extra(&self, extra: bool) {
        self.inner.lock().unwrap().extra_match = extra;
    }

    fn set_low_confidence(&self, low: bool) {
        self.inner.lock().unwrap().low_confidence = low;
    }

    fn set_cross_provider(&self, tmdb: bool) {
        self.inner.lock().unwrap().cross_provider_tmdb = tmdb;
    }

    fn match_calls(&self) -> usize {
        self.inner.lock().unwrap().match_calls
    }

    fn fetch_calls(&self) -> usize {
        self.inner.lock().unwrap().fetch_calls
    }
}

fn tv_episode_number(path: &str) -> i32 {
    if let Some(pos) = path.find("S01E") {
        path[pos + 4..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .unwrap_or(1)
    } else {
        1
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
        let mut inner = self.inner.lock().unwrap();
        inner.fetch_calls += 1;
        if let Some(error) = inner.fail_fetch.clone() {
            return Err(error);
        }
        if inner.fetch_not_found {
            return Err(MetadataFetchError::NotFound);
        }
        match (provider_type, provider_id) {
            ("tmdb", 603) => Ok(ProviderMetadata {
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
                    r#"{"title":"The Matrix","release_date":"1999-03-30","content_rating":"R"}"#
                        .into(),
                ),
                episodes: Vec::new(),
            }),
            ("tmdb", 990_101) => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 990_101,
                media_type: "movie".into(),
                title: "Harbor Lights".into(),
                original_title: Some("Harbor Lights".into()),
                year: Some(1999),
                tmdb_id: Some(990_101),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(
                    r#"{"title":"Harbor Lights","release_date":"1999-03-30","content_rating":"R"}"#
                        .into(),
                ),
                episodes: Vec::new(),
            }),
            ("tvdb", 81189) if media_type == "tv_show" => Ok(ProviderMetadata {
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
                    r#"{"title":"Breaking Bad","first_air_date":"2008-01-20"}"#.into(),
                ),
                episodes: if fetch_episodes {
                    vec![
                        ProviderEpisode {
                            season_number: 1,
                            episode_number: 1,
                            title: Some("Pilot".into()),
                            air_date: None,
                            absolute_number: None,
                            provider_episode_id: Some("101".into()),
                            metadata_json: None,
                        },
                        ProviderEpisode {
                            season_number: 1,
                            episode_number: 2,
                            title: Some("Cat's in the Bag".into()),
                            air_date: None,
                            absolute_number: None,
                            provider_episode_id: Some("102".into()),
                            metadata_json: None,
                        },
                    ]
                } else {
                    Vec::new()
                },
            }),
            ("tmdb", 1396) if media_type == "tv_show" => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 1396,
                media_type: "tv_show".into(),
                title: "Breaking Bad".into(),
                original_title: Some("Breaking Bad".into()),
                year: Some(2008),
                tmdb_id: Some(1396),
                tvdb_id: Some(81189),
                imdb_id: Some("tt0903747".into()),
                metadata_json: Some(
                    r#"{"title":"Breaking Bad","first_air_date":"2008-01-20"}"#.into(),
                ),
                episodes: Vec::new(),
            }),
            ("tmdb", 7001) if media_type == "movie" => Ok(ProviderMetadata {
                provider_type: "tmdb".into(),
                provider_id: 7001,
                media_type: "movie".into(),
                title: "Anime Film".into(),
                original_title: Some("Anime Film".into()),
                year: Some(2020),
                tmdb_id: Some(7001),
                tvdb_id: None,
                imdb_id: None,
                metadata_json: Some(
                    r#"{"title":"Anime Film","release_date":"2020-01-01","genres":["Animation"],"origin_country":["JP"],"original_language":"ja"}"#
                        .into(),
                ),
                episodes: Vec::new(),
            }),
            ("tvdb", 9001) if media_type == "tv_show" => Ok(ProviderMetadata {
                provider_type: "tvdb".into(),
                provider_id: 9001,
                media_type: "tv_show".into(),
                title: "Anime Show".into(),
                original_title: Some("Anime Show".into()),
                year: Some(2021),
                tmdb_id: None,
                tvdb_id: Some(9001),
                imdb_id: None,
                metadata_json: Some(
                    r#"{"title":"Anime Show","first_air_date":"2021-01-01","genres":["Animation"],"origin_country":["JP"],"original_language":"ja"}"#
                        .into(),
                ),
                episodes: if fetch_episodes {
                    vec![ProviderEpisode {
                        season_number: 1,
                        episode_number: 1,
                        title: Some("Episode One".into()),
                        air_date: None,
                        absolute_number: None,
                        provider_episode_id: Some("9001-101".into()),
                        metadata_json: None,
                    }]
                } else {
                    Vec::new()
                },
            }),
            _ => Err(MetadataFetchError::NotFound),
        }
    }

    async fn match_candidates(
        &self,
        _library_path: &LibraryPathData,
        candidates: &[OutstandingCandidate],
    ) -> Result<HashMap<Uuid, CandidateMatchOutcome>, String> {
        let mut inner = self.inner.lock().unwrap();
        inner.match_calls += 1;
        if let Some((clock, takes)) = &inner.slow {
            clock.advance(*takes);
        }
        let extra = inner.extra_match;
        let low = inner.low_confidence;
        let cross = inner.cross_provider_tmdb;
        let mut out = HashMap::new();
        for candidate in candidates {
            let lower = candidate.relative_path.to_lowercase();
            let outcome = if lower.contains("unknown") {
                CandidateMatchOutcome::NoMatch
            } else if lower.contains("broken") {
                CandidateMatchOutcome::Error("relay down".into())
            } else if lower.contains("matrix") {
                CandidateMatchOutcome::Matched(CandidateMatchResult {
                    candidate_id: candidate.id,
                    provider_type: "tmdb".into(),
                    provider_id: "603".into(),
                    title: "The Matrix".into(),
                    year: Some(1999),
                    media_type: "movie".into(),
                    confidence: if low { 0.5 } else { 0.95 },
                    from_local_db: false,
                    season: None,
                    episodes: Vec::new(),
                    is_sample: false,
                    is_trailer: false,
                    is_extra: extra,
                })
            } else if lower.contains("harbor") {
                CandidateMatchOutcome::Matched(CandidateMatchResult {
                    candidate_id: candidate.id,
                    provider_type: "tmdb".into(),
                    provider_id: "990101".into(),
                    title: "Harbor Lights".into(),
                    year: Some(1999),
                    media_type: "movie".into(),
                    confidence: 0.95,
                    from_local_db: false,
                    season: None,
                    episodes: Vec::new(),
                    is_sample: false,
                    is_trailer: false,
                    is_extra: false,
                })
            } else if lower.contains("breaking") {
                let episode = tv_episode_number(&candidate.relative_path);
                if cross {
                    CandidateMatchOutcome::Matched(CandidateMatchResult {
                        candidate_id: candidate.id,
                        provider_type: "tmdb".into(),
                        provider_id: "1396".into(),
                        title: "Breaking Bad".into(),
                        year: Some(2008),
                        media_type: "tv_show".into(),
                        confidence: 0.95,
                        from_local_db: false,
                        season: Some(1),
                        episodes: vec![episode],
                        is_sample: false,
                        is_trailer: false,
                        is_extra: false,
                    })
                } else {
                    CandidateMatchOutcome::Matched(CandidateMatchResult {
                        candidate_id: candidate.id,
                        provider_type: "tvdb".into(),
                        provider_id: "81189".into(),
                        title: "Breaking Bad".into(),
                        year: Some(2008),
                        media_type: "tv_show".into(),
                        confidence: 0.95,
                        from_local_db: false,
                        season: Some(1),
                        episodes: vec![episode],
                        is_sample: false,
                        is_trailer: false,
                        is_extra: false,
                    })
                }
            } else if lower.contains("anime") {
                let media_type = candidate.media_type.as_deref().unwrap_or("movie");
                if media_type == "tv_show" {
                    CandidateMatchOutcome::Matched(CandidateMatchResult {
                        candidate_id: candidate.id,
                        provider_type: "tvdb".into(),
                        provider_id: "9001".into(),
                        title: "Anime Show".into(),
                        year: Some(2021),
                        media_type: "tv_show".into(),
                        confidence: 0.95,
                        from_local_db: false,
                        season: Some(1),
                        episodes: vec![1],
                        is_sample: false,
                        is_trailer: false,
                        is_extra: false,
                    })
                } else {
                    CandidateMatchOutcome::Matched(CandidateMatchResult {
                        candidate_id: candidate.id,
                        provider_type: "tmdb".into(),
                        provider_id: "7001".into(),
                        title: "Anime Film".into(),
                        year: Some(2020),
                        media_type: "movie".into(),
                        confidence: 0.95,
                        from_local_db: false,
                        season: None,
                        episodes: Vec::new(),
                        is_sample: false,
                        is_trailer: false,
                        is_extra: false,
                    })
                }
            } else {
                CandidateMatchOutcome::NoMatch
            };
            out.insert(candidate.id, outcome);
        }
        Ok(out)
    }
}

fn path_data(id: Uuid, path: &str, kind: &str, tv_source: Option<&str>) -> LibraryPathData {
    LibraryPathData {
        id: id.to_string(),
        path: path.to_owned(),
        r#type: kind.to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: tv_source.map(str::to_owned),
    }
}

struct Env {
    _db: TestDb,
    db: Db,
    root: tempfile::TempDir,
    lp_id: Uuid,
    lib: Library,
    events: EventBus,
    jobs: Arc<Jobs>,
    lookup: FakeLookup,
    clock: Arc<FixedClock>,
}

async fn env(
    backend: mydia_db::Backend,
    kind: &str,
    tv_source: Option<&str>,
    files: &[&str],
) -> Env {
    let test_db = TestDb::migrated(backend).await;
    let db = test_db.db().clone();
    mydia_db::migrate(&db, run_files::migrations())
        .await
        .unwrap();
    let clock = Arc::new(FixedClock::new(now()));
    let root = tempfile::tempdir().unwrap();
    for relative in files {
        let full = root.path().join(relative);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, b"x").unwrap();
    }
    let lp_id = Uuid::new_v4();
    let root_path = root.path().display().to_string();
    execute_all(
        &db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{lp_id}', '{root_path}', '{kind}', '{TS}', '{TS}')"
        )],
    )
    .await;
    let dir = Arc::new(Dir::default());
    dir.paths
        .lock()
        .unwrap()
        .push(path_data(lp_id, &root_path, kind, tv_source));
    let lookup = FakeLookup::default();
    let events = EventBus::new(32);
    let lib = Library::new(db.clone(), clock.clone(), events.clone())
        .with_library_paths(dir)
        .with_metadata_lookup(Arc::new(lookup.clone()) as Arc<dyn MetadataLookup>);
    let jobs = Arc::new(Jobs::new(db.clone(), clock.clone()));
    Env {
        _db: test_db,
        db,
        root,
        lp_id,
        lib,
        events,
        jobs,
        lookup,
        clock,
    }
}

impl Env {
    async fn run_import_job(&self) {
        let engine = Engine::builder((*self.jobs).clone())
            .worker(Arc::new(ImportRunWorker::new(self.lib.clone())))
            .queues([("imports", 1)])
            .manual()
            .build()
            .unwrap();
        let ran = engine.run_once("imports").await.unwrap();
        assert_eq!(ran.len(), 1, "expected one import job to run");
    }

    async fn run_apply_job(&self) {
        let engine = Engine::builder((*self.jobs).clone())
            .worker(Arc::new(ApplyImportCandidatesWorker::new(self.lib.clone())))
            .queues([("default", 1)])
            .manual()
            .build()
            .unwrap();
        let ran = engine.run_once("default").await.unwrap();
        assert_eq!(ran.len(), 1, "expected one apply job to run");
    }

    async fn query(&self, sql: &str) -> Vec<HashMap<String, String>> {
        let rows = self
            .db
            .conn()
            .query_all_raw(Statement::from_string(
                self.db.conn().get_database_backend(),
                sql,
            ))
            .await
            .unwrap();
        rows.into_iter()
            .map(|row| {
                let mut map = HashMap::new();
                for (i, col) in row.column_names().iter().enumerate() {
                    let value: Option<String> = row
                        .try_get_by_index::<Option<mydia_db::types::DbUuid>>(i)
                        .ok()
                        .flatten()
                        .map(|u| u.0.to_string())
                        .or_else(|| {
                            row.try_get_by_index::<Option<mydia_db::types::UtcSeconds>>(i)
                                .ok()
                                .flatten()
                                .map(|t| t.get().to_rfc3339())
                        })
                        .or_else(|| row.try_get_by_index::<Option<String>>(i).ok().flatten())
                        .or_else(|| {
                            row.try_get_by_index::<Option<i64>>(i)
                                .ok()
                                .flatten()
                                .map(|n| n.to_string())
                        })
                        .or_else(|| {
                            row.try_get_by_index::<Option<i32>>(i)
                                .ok()
                                .flatten()
                                .map(|n| n.to_string())
                        })
                        .or_else(|| {
                            row.try_get_by_index::<Option<f64>>(i)
                                .ok()
                                .flatten()
                                .map(|n| n.to_string())
                        })
                        .or_else(|| {
                            row.try_get_by_index::<Option<bool>>(i)
                                .ok()
                                .flatten()
                                .map(|b| b.to_string())
                        });
                    map.insert(col.clone(), value.unwrap_or_default());
                }
                map
            })
            .collect()
    }
}

#[expect(clippy::too_many_arguments, reason = "test helper mirrors the row")]
async fn insert_candidate(
    db: &Db,
    lp_id: Uuid,
    relative_path: &str,
    anchor: &str,
    media_type: &str,
    provider: Option<(&str, &str, &str)>,
    parsed_info: &str,
    queued_op: Option<&str>,
) -> Uuid {
    let id = Uuid::new_v4();
    let (ptype, pid, title) = match provider {
        Some((pt, pi, title)) => (format!("'{pt}'"), format!("'{pi}'"), format!("'{title}'")),
        None => ("NULL".into(), "NULL".into(), "NULL".into()),
    };
    let queued = queued_op.map_or_else(|| "NULL".into(), |op| format!("'{op}'"));
    let queued_at = queued_op.map_or_else(|| "NULL".into(), |_| format!("'{TS}'"));
    let confidence = if provider.is_some() { "0.95" } else { "NULL" };
    execute_all(
        db,
        &[&format!(
            "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
             size, parsed_info, provider_type, provider_id, title, media_type, confidence, \
             attempts, queued_op, queued_at, discovered_at, inserted_at, updated_at) \
             VALUES ('{id}', '{lp_id}', '{relative_path}', '{anchor}', 1, \
             '{parsed_info}', {ptype}, {pid}, {title}, '{media_type}', {confidence}, 0, \
             {queued}, {queued_at}, '{TS}', '{TS}', '{TS}')"
        )],
    )
    .await;
    id
}

#[tokio::test]
async fn unattended_import_promotes_a_confident_movie_end_to_end() {
    for backend in backends() {
        let e = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        let run = e
            .lib
            .start_import_run(&admin(), e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;
        let done = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(done.status, "done", "{done:?}");
        assert_eq!(done.phase, "finished");
        assert_eq!(done.files_discovered, 1);
        assert_eq!(done.files_matched, 1);
        assert_eq!(done.files_linked, 1);
        assert_eq!(done.error, None);
        assert_eq!(e.lookup.fetch_calls(), 1);

        let items = e.query("SELECT title, year FROM media_items").await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["title"], "The Matrix");
        assert_eq!(items[0]["year"], "1999");
        let files = e
            .query("SELECT relative_path, media_item_id FROM media_files")
            .await;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["relative_path"], "The.Matrix.1999.1080p.mkv");
        assert!(e.query("SELECT id FROM import_candidates").await.is_empty());

        let page = e
            .lib
            .import_run_titles(&admin(), run.id, 0, None)
            .await
            .unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.titles[0].title, "The Matrix");
        assert_eq!(page.titles[0].files, 1);

        let states: Vec<String> = e
            .query("SELECT CAST(state AS TEXT) AS state FROM oban_jobs")
            .await
            .into_iter()
            .map(|r| r["state"].clone())
            .collect();
        assert_eq!(states, ["completed"]);
    }
}

type ApprovedCall = (String, Option<i32>, Option<i32>, Uuid, Option<Uuid>);

#[derive(Default)]
struct RecordingApprover {
    calls: Mutex<Vec<ApprovedCall>>,
}

#[async_trait]
impl RequestAutoApprover for RecordingApprover {
    async fn auto_approve(
        &self,
        media_type: &str,
        tmdb_id: Option<i32>,
        tvdb_id: Option<i32>,
        media_item_id: Uuid,
        approved_by: Option<Uuid>,
    ) -> Result<usize, String> {
        self.calls.lock().unwrap().push((
            media_type.to_owned(),
            tmdb_id,
            tvdb_id,
            media_item_id,
            approved_by,
        ));
        Ok(1)
    }
}

/// `MetadataEnricher.persist_media_item/1` creates the item through
/// `Media.create_media_item(Scope.system(), ..)`, which auto-approves matching
/// pending requests: promoting a scanned file for a new item must call the
/// `RequestAutoApprover` hook once (system actor), and re-promoting files for
/// the same existing item must not.
#[tokio::test]
async fn scan_promotion_of_a_new_item_auto_approves_matching_requests() {
    for backend in backends() {
        let mut e = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        let approver = Arc::new(RecordingApprover::default());
        e.lib = e
            .lib
            .clone()
            .with_request_auto_approver(approver.clone() as Arc<dyn RequestAutoApprover>);
        e.lib
            .start_import_run(&admin(), e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;

        let items = e.query("SELECT id, tmdb_id FROM media_items").await;
        assert_eq!(items.len(), 1, "{backend:?}");
        let calls = approver.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1, "{backend:?}: {calls:?}");
        assert_eq!(calls[0].0, "movie", "{backend:?}");
        assert_eq!(
            calls[0].1.map(|id| id.to_string()),
            Some(items[0]["tmdb_id"].clone())
        );
        assert_eq!(calls[0].3.to_string(), items[0]["id"], "{backend:?}");
        assert_eq!(calls[0].4, None, "{backend:?}: system actor");
    }
}

/// `MetadataEnricher.persist_media_item/1` creates the item through
/// `Media.create_media_item(Scope.system(), ..)`, which records the
/// `media_item.added` activity as `system`/`media_context` with the item's
/// title, type, year and TMDB id, matching `Library::add_media`.
#[tokio::test]
async fn scan_promotion_of_a_new_item_publishes_media_item_added() {
    for backend in backends() {
        let e = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        let mut records = e.events.subscribe::<ActivityRecord>();
        e.lib
            .start_import_run(&admin(), e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;

        let items = e.query("SELECT id, tmdb_id FROM media_items").await;
        assert_eq!(items.len(), 1, "{backend:?}");
        let mut added = Vec::new();
        while let Ok(record) = records.try_recv() {
            if record.kind == "media_item.added" {
                added.push(record);
            }
        }
        assert_eq!(
            added,
            vec![ActivityRecord {
                category: "media".into(),
                kind: "media_item.added".into(),
                actor_type: Some("system".into()),
                actor_id: Some("media_context".into()),
                resource_type: Some("media_item".into()),
                resource_id: Some(Uuid::parse_str(&items[0]["id"]).unwrap()),
                severity: Severity::Info,
                metadata: json!({
                    "title": "The Matrix",
                    "media_type": "movie",
                    "year": 1999,
                    "tmdb_id": 603,
                }),
            }],
            "{backend:?}"
        );
    }
}

/// `CandidatePromotion.stamp_pin/2` pins shows only, and
/// `MediaItem.put_content_rating_age/1` derives the age on the create itself:
/// an age-limited user does not see an item without one.
#[tokio::test]
async fn scan_promotion_of_a_movie_sets_its_rating_age_and_never_pins_a_provider() {
    for backend in backends() {
        let e = env(
            backend,
            "movies",
            Some("tvdb"),
            &["Harbor.Lights.1999.1080p.mkv"],
        )
        .await;
        e.lib
            .start_import_run(&admin(), e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;

        let items = e
            .query(
                "SELECT CAST(content_rating_age AS TEXT) AS age, \
                 CASE WHEN metadata_source_pinned THEN 'yes' ELSE 'no' END AS pinned \
                 FROM media_items",
            )
            .await;
        assert_eq!(items.len(), 1, "{backend:?}");
        assert_eq!(items[0]["age"], "17", "{backend:?}");
        assert_eq!(items[0]["pinned"], "no", "{backend:?}");
    }
}

#[tokio::test]
async fn import_run_titles_group_files_and_follow_the_library() {
    for backend in backends() {
        let e = env(
            backend,
            "mixed",
            None,
            &[
                "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv",
                "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E02.mkv",
                "The.Matrix.1999.1080p.mkv",
            ],
        )
        .await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;

        let page = e.lib.import_run_titles(&p, run.id, 0, None).await.unwrap();
        let listed: Vec<_> = page
            .titles
            .iter()
            .map(|t| (t.title.as_str(), t.media_type.as_str(), t.files))
            .collect();
        assert_eq!(
            listed,
            [("Breaking Bad", "tv_show", 2), ("The Matrix", "movie", 1)]
        );
        let second = e
            .lib
            .import_run_titles(&p, run.id, 1, Some(1))
            .await
            .unwrap();
        assert_eq!(second.total, 2);
        assert_eq!(second.titles, page.titles[1..]);

        // Titles the caller may not see are left out.
        let mut limited = admin();
        limited.role = Role::User;
        limited.restrictions.allowed_categories = Some(vec!["movie".into()]);
        let seen = e
            .lib
            .import_run_titles(&limited, run.id, 0, None)
            .await
            .unwrap();
        assert_eq!(seen.total, 1);
        assert_eq!(seen.titles[0].title, "The Matrix");

        // A removed file goes with its row, and clearing the results with the run.
        execute_all(
            &e.db,
            &["DELETE FROM media_files WHERE media_item_id IS NOT NULL"],
        )
        .await;
        let page = e.lib.import_run_titles(&p, run.id, 0, None).await.unwrap();
        assert_eq!(page.total, 1);
        e.lib.clear_library_import_state(&p, e.lp_id).await.unwrap();
        assert!(
            e.query("SELECT media_file_id FROM import_run_files")
                .await
                .is_empty()
        );
        assert_eq!(e.query("SELECT id FROM media_files").await.len(), 2);
    }
}

#[tokio::test]
async fn review_import_records_matches_then_accept_queue_promotes_episodes() {
    for backend in backends() {
        let e = env(
            backend,
            "series",
            Some("tvdb"),
            &[
                "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv",
                "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E02.mkv",
            ],
        )
        .await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;
        let done = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.files_discovered, 2);
        assert_eq!(done.files_matched, 2);
        assert_eq!(done.files_linked, 0);
        assert!(e.query("SELECT id FROM media_files").await.is_empty());

        let cands = e
            .query("SELECT provider_id, title, confidence FROM import_candidates ORDER BY relative_path")
            .await;
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0]["provider_id"], "81189");
        assert_eq!(cands[0]["title"], "Breaking Bad");
        assert!(cands[0]["confidence"].starts_with("0.95"));

        let queued = e
            .lib
            .queue_apply_candidates(
                &p,
                BulkSelection {
                    library_path_id: Some(e.lp_id),
                    status: Some(CandidateStatus::Pending),
                    all_matching: true,
                    ..BulkSelection::default()
                },
                Some(&e.jobs),
            )
            .await
            .unwrap();
        assert_eq!(
            queued,
            QueueApplyResult {
                queued: 1,
                skipped: 0
            }
        );
        e.run_apply_job().await;

        let shows = e.query("SELECT title, type FROM media_items").await;
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0]["type"], "tv_show");
        assert_eq!(shows[0]["title"], "Breaking Bad");
        let eps = e
            .query(
                "SELECT season_number, episode_number, title FROM episodes ORDER BY episode_number",
            )
            .await;
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0]["title"], "Pilot");
        assert_eq!(eps[1]["title"], "Cat's in the Bag");
        let files = e
            .query("SELECT relative_path, episode_id, media_item_id FROM media_files ORDER BY relative_path")
            .await;
        assert_eq!(files.len(), 2);
        assert_eq!(
            files[0]["relative_path"],
            "Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv"
        );
        assert_eq!(files[0]["media_item_id"], "");
        assert!(!files[0]["episode_id"].is_empty());
        let links = e
            .query("SELECT media_file_id, episode_id FROM media_file_episodes")
            .await;
        assert_eq!(links.len(), 2);
        assert!(e.query("SELECT id FROM import_candidates").await.is_empty());
    }
}

#[tokio::test]
async fn match_failures_record_backoff_and_clear_outstanding() {
    for backend in backends() {
        let e = env(
            backend,
            "movies",
            None,
            &[
                "Unknown.Movie.2020.1080p.mkv",
                "Broken.Movie.2021.1080p.mkv",
            ],
        )
        .await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;
        let done = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(done.status, "done");
        assert_eq!(done.files_matched, 2);
        assert_eq!(done.files_linked, 0);

        let rows = e
            .query(
                "SELECT provider_id, attempts, last_error, next_retry_at \
                 FROM import_candidates ORDER BY relative_path",
            )
            .await;
        assert_eq!(rows.len(), 2);
        for row in &rows {
            assert_eq!(row["provider_id"], "");
            assert_eq!(row["attempts"], "1");
            assert_eq!(row["last_error"], "no_match");
            assert!(!row["next_retry_at"].is_empty());
        }
        let outstanding = e
            .lib
            .count_outstanding_candidates(e.lp_id, mydia_db::types::UtcSeconds::new(now()))
            .await
            .unwrap();
        assert_eq!(outstanding, 0);
    }
}

/// A long match phase outlives the retry time of the files it failed to match
/// first. They were looked up, so they are not outstanding.
#[tokio::test]
async fn retries_that_fall_due_while_matching_do_not_fail_the_run() {
    for backend in backends() {
        // One more than a page, so a second page follows the first failures.
        let files: Vec<String> = (1..=51)
            .map(|n| format!("Unknown.Movie.{n:02}.2020.1080p.mkv"))
            .collect();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        let e = env(backend, "movies", None, &files).await;
        e.lookup.inner.lock().unwrap().slow = Some((e.clock.clone(), TimeDelta::days(30)));
        let run = e
            .lib
            .start_import_run(&admin(), e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        e.run_import_job().await;
        let done = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(done.error, None, "{backend:?}");
        assert_eq!(done.status, "done", "{backend:?}");
        assert_eq!(done.files_matched, 51, "{backend:?}");
    }
}

#[tokio::test]
async fn unattended_guards_keep_returned_extra_low_confidence_and_cross_provider_in_review() {
    for backend in backends() {
        // Returned candidate: matched but never promoted.
        let e = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Unattended, Some(&e.jobs))
            .await
            .unwrap();
        assert_eq!(
            e.lib.run_import_scan_phase(run.id).await.unwrap(),
            ImportPhaseOutcome::Completed
        );
        execute_all(
            &e.db,
            &[&format!(
                "UPDATE import_candidates SET returned_at = '{TS}'"
            )],
        )
        .await;
        assert_eq!(
            e.lib.run_import_match_phase(run.id).await.unwrap(),
            ImportPhaseOutcome::Completed
        );
        let row = e
            .query("SELECT provider_id FROM import_candidates")
            .await
            .pop()
            .unwrap();
        assert_eq!(row["provider_id"], "603");
        assert!(e.query("SELECT id FROM media_files").await.is_empty());

        // Extra file stays in review.
        let extra = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        extra.lookup.set_extra(true);
        let run = extra
            .lib
            .start_import_run(&p, extra.lp_id, ImportMode::Unattended, Some(&extra.jobs))
            .await
            .unwrap();
        extra.run_import_job().await;
        assert_eq!(
            extra
                .lib
                .load_import_run(run.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "done"
        );
        assert!(extra.query("SELECT id FROM media_files").await.is_empty());
        assert_eq!(
            extra
                .query("SELECT provider_id FROM import_candidates")
                .await[0]["provider_id"],
            "603"
        );

        // Below threshold stays in review.
        let low = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        low.lookup.set_low_confidence(true);
        let run = low
            .lib
            .start_import_run(&p, low.lp_id, ImportMode::Unattended, Some(&low.jobs))
            .await
            .unwrap();
        low.run_import_job().await;
        assert_eq!(
            low.lib
                .load_import_run(run.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "done"
        );
        assert!(low.query("SELECT id FROM media_files").await.is_empty());

        // Cross-provider TV match in a TVDB library stays in review.
        let cross = env(
            backend,
            "series",
            Some("tvdb"),
            &["Breaking Bad (2008)/Season 01/Breaking.Bad.S01E01.mkv"],
        )
        .await;
        cross.lookup.set_cross_provider(true);
        let run = cross
            .lib
            .start_import_run(&p, cross.lp_id, ImportMode::Unattended, Some(&cross.jobs))
            .await
            .unwrap();
        cross.run_import_job().await;
        assert_eq!(
            cross
                .lib
                .load_import_run(run.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "done"
        );
        assert!(cross.query("SELECT id FROM media_files").await.is_empty());
        assert_eq!(
            cross
                .query("SELECT provider_type FROM import_candidates")
                .await[0]["provider_type"],
            "tmdb"
        );
    }
}

#[tokio::test]
async fn stop_and_boot_reconciliation_release_runs_and_requeue_stranded_drains() {
    for backend in backends() {
        // Stop requested before the scan starts finishes as stopped.
        let e = env(backend, "movies", None, &["The.Matrix.1999.1080p.mkv"]).await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        let stopping = e.lib.stop_import_run(&p, run.id).await.unwrap();
        assert_eq!(stopping.status, "stopping");
        e.run_import_job().await;
        let stopped = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(stopped.status, "stopped");
        assert_eq!(stopped.phase, "finished");
        assert_eq!(stopped.error, None);
        assert!(e.query("SELECT id FROM import_candidates").await.is_empty());
        assert_eq!(e.lookup.match_calls(), 0);

        // An active run whose job is queued is left alone; one with no job is
        // released as interrupted failed.
        let e2 = env(backend, "movies", None, &[]).await;
        let live = e2
            .lib
            .start_import_run(&p, e2.lp_id, ImportMode::Review, Some(&e2.jobs))
            .await
            .unwrap();
        assert_eq!(e2.lib.reconcile_interrupted_runs().await.unwrap(), 0);
        assert_eq!(
            e2.lib
                .load_import_run(live.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "running"
        );

        let e3 = env(backend, "movies", None, &[]).await;
        let orphan = e3
            .lib
            .start_import_run(&p, e3.lp_id, ImportMode::Review, None)
            .await
            .unwrap();
        assert_eq!(e3.lib.reconcile_interrupted_runs().await.unwrap(), 1);
        let failed = e3.lib.load_import_run(orphan.id).await.unwrap().unwrap();
        assert_eq!(failed.status, "failed");
        assert_eq!(failed.phase, "finished");
        assert!(failed.error.unwrap().contains("interrupted"));

        // Stranded queued candidates get one drain job each, idempotently.
        insert_candidate(
            &e3.db,
            e3.lp_id,
            "a.mkv",
            "a",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("accept"),
        )
        .await;
        insert_candidate(
            &e3.db,
            e3.lp_id,
            "b.mkv",
            "b",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("delete"),
        )
        .await;
        let stats = e3.lib.requeue_stranded_drains().await.unwrap();
        assert_eq!(stats.enqueued, 2);
        let again = e3.lib.requeue_stranded_drains().await.unwrap();
        assert_eq!(again.enqueued, 0);
        let workers: Vec<String> = e3
            .query(
                "SELECT worker FROM oban_jobs WHERE worker LIKE 'Mydia.Jobs.%ImportCandidates' \
                 ORDER BY worker",
            )
            .await
            .into_iter()
            .map(|r| r["worker"].clone())
            .collect();
        assert_eq!(
            workers,
            [
                "Mydia.Jobs.ApplyImportCandidates",
                "Mydia.Jobs.DeleteImportCandidates"
            ]
        );
    }
}

/// A recreated container has a new host name, so a row another name was
/// running is still a row the stopped server left behind.
#[tokio::test]
async fn boot_reconciliation_ignores_which_host_left_a_job_executing() {
    for backend in backends() {
        let e = env(backend, "movies", None, &[]).await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        insert_candidate(
            &e.db,
            e.lp_id,
            "a.mkv",
            "a",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("accept"),
        )
        .await;
        let stats = e.lib.requeue_stranded_drains().await.unwrap();
        assert_eq!(stats.enqueued, 1, "{backend:?}");
        let node = match backend {
            mydia_db::Backend::Sqlite => r#"'["old-container"]'"#,
            mydia_db::Backend::Postgres => "ARRAY['old-container', 'producer']",
        };
        let sql = format!("UPDATE oban_jobs SET state = 'executing', attempted_by = {node}");
        execute_all(&e.db, &[&sql]).await;

        assert_eq!(e.lib.reconcile_interrupted_runs().await.unwrap(), 1);
        let failed = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(failed.status, "failed", "{backend:?}");
        let stats = e.lib.requeue_stranded_drains().await.unwrap();
        assert_eq!((stats.retired, stats.enqueued), (1, 1), "{backend:?}");
        let states = e
            .query("SELECT CAST(state AS TEXT) AS state FROM oban_jobs ORDER BY id")
            .await;
        let states: Vec<&str> = states.iter().map(|row| row["state"].as_str()).collect();
        assert_eq!(
            states,
            ["cancelled", "cancelled", "available"],
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn apply_drain_clears_terminal_errors_and_retries_nonterminal_ones_until_final() {
    for backend in backends() {
        let e = env(backend, "movies", None, &[]).await;
        let p = admin();
        insert_candidate(
            &e.db,
            e.lp_id,
            "no-match.mkv",
            "no-match",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("accept"),
        )
        .await;
        let stats = e
            .lib
            .drain_accepted_candidates(e.lp_id, true, false)
            .await
            .unwrap();
        assert_eq!(stats.failed, 1);
        assert_eq!(stats.remaining, 0);
        let row = e
            .query("SELECT queued_op, queue_error FROM import_candidates WHERE relative_path = 'no-match.mkv'")
            .await
            .pop()
            .unwrap();
        assert_eq!(row["queued_op"], "");
        assert_eq!(row["queue_error"], "No provider match to import from.");

        // Nonterminal provider failure stays queued until the final attempt.
        insert_candidate(
            &e.db,
            e.lp_id,
            "The.Matrix.1999.mkv",
            "matrix",
            "movie",
            Some(("tmdb", "603", "The Matrix")),
            r#"{"type":"movie"}"#,
            Some("accept"),
        )
        .await;
        e.lookup
            .set_fetch_error(MetadataFetchError::Unavailable("relay down".into()));
        let stats = e
            .lib
            .drain_accepted_candidates(e.lp_id, true, false)
            .await
            .unwrap();
        assert_eq!(stats.remaining, 1);
        let row = e
            .query("SELECT queued_op FROM import_candidates WHERE relative_path = 'The.Matrix.1999.mkv'")
            .await
            .pop()
            .unwrap();
        assert_eq!(row["queued_op"], "accept");
        assert!(e.query("SELECT id FROM media_files").await.is_empty());

        let stats = e
            .lib
            .drain_accepted_candidates(e.lp_id, true, true)
            .await
            .unwrap();
        assert_eq!(stats.remaining, 0);
        let row = e
            .query("SELECT queued_op, queue_error FROM import_candidates WHERE relative_path = 'The.Matrix.1999.mkv'")
            .await
            .pop()
            .unwrap();
        assert_eq!(row["queued_op"], "");
        assert!(row["queue_error"].starts_with("Import failed after several attempts:"));

        // A provider the metadata never had is terminal (not_found).
        let e2 = env(backend, "movies", None, &[]).await;
        insert_candidate(
            &e2.db,
            e2.lp_id,
            "The.Matrix.1999.mkv",
            "matrix",
            "movie",
            Some(("tmdb", "603", "The Matrix")),
            r#"{"type":"movie"}"#,
            Some("accept"),
        )
        .await;
        e2.lookup.set_fetch_error(MetadataFetchError::NotFound);
        let stats = e2
            .lib
            .drain_accepted_candidates(e2.lp_id, true, false)
            .await
            .unwrap();
        assert_eq!(stats.remaining, 0);
        let row = e2
            .query("SELECT queue_error FROM import_candidates")
            .await
            .pop()
            .unwrap();
        assert_eq!(
            row["queue_error"],
            "The matched title no longer exists at the provider. Re-match this group."
        );
        let _ = p;
    }
}

#[tokio::test]
async fn delete_drain_removes_files_and_records_failures_and_owned_paths() {
    for backend in backends() {
        let e = env(
            backend,
            "movies",
            None,
            &["gone.mkv", "missing.mkv", "owned.mkv"],
        )
        .await;
        let root = e.root.path().to_string_lossy().into_owned();
        // Queued delete for a real file: deleted.
        insert_candidate(
            &e.db,
            e.lp_id,
            "gone.mkv",
            "gone",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("delete"),
        )
        .await;
        // Queued delete whose path became a media file owned by the library:
        // skipped and row dropped.
        let show = Uuid::new_v4();
        let episode = Uuid::new_v4();
        execute_all(
            &e.db,
            &[
                &format!(
                    "INSERT INTO media_items (id, type, title, inserted_at, updated_at) \
                     VALUES ('{show}', 'tv_show', 'Show', '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO episodes (id, media_item_id, season_number, episode_number, \
                     inserted_at, updated_at) \
                     VALUES ('{episode}', '{show}', 1, 1, '{TS}', '{TS}')"
                ),
                &format!(
                    "INSERT INTO media_files (id, episode_id, library_path_id, relative_path, \
                     inserted_at, updated_at) \
                     VALUES ('{}', '{episode}', '{}', 'owned.mkv', '{TS}', '{TS}')",
                    Uuid::new_v4(),
                    e.lp_id
                ),
            ],
        )
        .await;
        insert_candidate(
            &e.db,
            e.lp_id,
            "owned.mkv",
            "owned",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("delete"),
        )
        .await;
        // Queued delete for a file that no longer exists: row restored with
        // queue_error.
        insert_candidate(
            &e.db,
            e.lp_id,
            "missing.mkv",
            "missing",
            "movie",
            None,
            r#"{"type":"movie"}"#,
            Some("delete"),
        )
        .await;
        std::fs::remove_file(Path::new(&root).join("missing.mkv")).unwrap();

        let stats = e.lib.drain_delete_candidates(e.lp_id).await.unwrap();
        assert_eq!(stats.deleted, 2);
        assert_eq!(stats.skipped, 1);
        assert_eq!(stats.failed, 0);
        assert!(!Path::new(&root).join("gone.mkv").exists());
        assert!(Path::new(&root).join("owned.mkv").exists());
        // `File.rm/1` treats a file already gone as deleted, so no row is
        // restored with a failure.
        let rows = e
            .query("SELECT relative_path, queued_op, queue_error FROM import_candidates")
            .await;
        assert!(rows.is_empty());
    }
}

#[tokio::test]
async fn import_run_scan_skips_samples_trailers_and_extras() {
    for backend in backends() {
        let e = env(
            backend,
            "movies",
            None,
            &[
                "Film/film.mkv",
                "Film/Sample/film-sample.mkv",
                "Film/film-trailer.mkv",
                "Film/Extras/behind the scenes.mkv",
            ],
        )
        .await;
        let p = admin();
        let run = e
            .lib
            .start_import_run(&p, e.lp_id, ImportMode::Review, Some(&e.jobs))
            .await
            .unwrap();
        assert_eq!(
            e.lib.run_import_scan_phase(run.id).await.unwrap(),
            ImportPhaseOutcome::Completed
        );
        let done = e.lib.load_import_run(run.id).await.unwrap().unwrap();
        assert_eq!(done.files_discovered, 1, "{backend:?}");
        let cands = e
            .query("SELECT relative_path, parsed_info FROM import_candidates")
            .await;
        assert_eq!(cands.len(), 1, "{backend:?}");
        assert_eq!(cands[0]["relative_path"], "Film/film.mkv");
        assert!(cands[0]["parsed_info"].contains("\"is_sample\":false"));
        assert!(cands[0]["parsed_info"].contains("\"is_trailer\":false"));
        assert!(cands[0]["parsed_info"].contains("\"is_extra\":false"));
    }
}

#[tokio::test]
async fn promoted_anime_movie_and_series_are_auto_classified() {
    for backend in backends() {
        let movie = env(backend, "movies", None, &["Anime.2020.mkv"]).await;
        let run = movie
            .lib
            .start_import_run(
                &admin(),
                movie.lp_id,
                ImportMode::Unattended,
                Some(&movie.jobs),
            )
            .await
            .unwrap();
        movie.run_import_job().await;
        assert_eq!(
            movie
                .lib
                .load_import_run(run.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "done",
            "{backend:?}"
        );
        let items = movie.query("SELECT title, category FROM media_items").await;
        assert_eq!(items.len(), 1, "{backend:?}");
        assert_eq!(items[0]["category"], "anime_movie");

        let series = env(
            backend,
            "series",
            None,
            &["Anime Show/Season 01/Anime.Show.S01E01.mkv"],
        )
        .await;
        let run = series
            .lib
            .start_import_run(
                &admin(),
                series.lp_id,
                ImportMode::Unattended,
                Some(&series.jobs),
            )
            .await
            .unwrap();
        series.run_import_job().await;
        assert_eq!(
            series
                .lib
                .load_import_run(run.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "done",
            "{backend:?}"
        );
        let items = series
            .query("SELECT title, category FROM media_items")
            .await;
        assert_eq!(items.len(), 1, "{backend:?}");
        assert_eq!(items[0]["category"], "anime_series");
        assert_eq!(
            series
                .query("SELECT COUNT(*) AS n FROM media_file_episodes")
                .await[0]["n"],
            "1"
        );
    }
}

#[tokio::test]
async fn rematch_drain_ingests_matches_and_counts_matcher_errors() {
    for backend in backends() {
        let e = env(
            backend,
            "movies",
            None,
            &[
                "The.Matrix.1999.mkv",
                "Unknown.Movie.2020.mkv",
                "Broken.Movie.2021.mkv",
            ],
        )
        .await;
        for path in [
            "The.Matrix.1999.mkv",
            "Unknown.Movie.2020.mkv",
            "Broken.Movie.2021.mkv",
        ] {
            insert_candidate(
                &e.db,
                e.lp_id,
                path,
                path,
                "movie",
                None,
                r#"{"type":"movie"}"#,
                Some("rematch"),
            )
            .await;
        }
        let stats = e.lib.drain_rematch_candidates(e.lp_id).await.unwrap();
        assert_eq!(stats.files, 2);
        assert_eq!(stats.failures, 1);
        assert_eq!(stats.remaining, 0);
        assert!(e.query("SELECT id FROM media_files").await.is_empty());
        let rows = e
            .query(
                "SELECT relative_path, queued_op, provider_id, title, last_error \
                 FROM import_candidates ORDER BY relative_path",
            )
            .await;
        assert_eq!(rows.len(), 3);
        let matrix = rows
            .iter()
            .find(|r| r["relative_path"] == "The.Matrix.1999.mkv")
            .unwrap();
        assert_eq!(matrix["queued_op"], "");
        assert_eq!(matrix["provider_id"], "603");
        assert_eq!(matrix["title"], "The Matrix");
        let unknown = rows
            .iter()
            .find(|r| r["relative_path"] == "Unknown.Movie.2020.mkv")
            .unwrap();
        assert_eq!(unknown["queued_op"], "");
        assert_eq!(unknown["last_error"], "no_match");
        let broken = rows
            .iter()
            .find(|r| r["relative_path"] == "Broken.Movie.2021.mkv")
            .unwrap();
        assert_eq!(broken["queued_op"], "");
        assert_eq!(broken["provider_id"], "");
        assert_eq!(broken["last_error"], "");
    }
}

#[test]
fn promotion_error_messages_match_queue_errors() {
    assert_eq!(
        PromotionError::NoMatch.queue_message(),
        "No provider match to import from."
    );
    assert_eq!(
        PromotionError::UnresolvedEpisode.queue_message(),
        "Couldn't tell which episode this file is. Check that its name has a season and episode number."
    );
}
