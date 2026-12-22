//! Duplicate pruning (Elixir `Mydia.Library.Prune`: grouping, eligibility,
//! ranking, plan, execute, undo) and the misfile classification and scan
//! (`Mydia.Library.Misfile`) on both database backends. Ports
//! `prune_test.exs`, `prune/*_test.exs` and `misfile_test.exs`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeZone as _, Utc};
use common::{Episode, Fixture, Item};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_library::Library;
use mydia_library::duplicates::names::Target;
use mydia_library::duplicates::{
    Aborted, Duplicates, Group, GroupFile, MisfileReason, ProfileScorer, RankerKind, Refusal,
    RefusalReason, ScoredFile, SubjectType, eligibility, misfile, ranker,
};
use mydia_library::entities::{import_candidates, media_files};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::test_support::FakeS3;
use sea_orm::{ConnectionTrait as _, EntityTrait as _, Statement};
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

// ---- Harness ----

/// Library roots by id, as the settings slice answers.
struct Roots(HashMap<Uuid, String>);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(Vec::new())
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| self.0.get(id).map(|p| (*id, p.clone())))
            .collect())
    }
}

struct Env {
    _db: TestDb,
    db: Db,
    dup: Duplicates,
    events: EventBus,
    /// The local library, rooted in `_dir`.
    lib: Uuid,
    root: String,
    _dir: tempfile::TempDir,
}

impl Env {
    async fn new(backend: mydia_db::Backend) -> Env {
        Env::with(backend, None, None).await
    }

    /// With a second, S3 library (`s3_lib`) served by `fake`.
    async fn with(
        backend: mydia_db::Backend,
        s3: Option<(&FakeS3, Uuid)>,
        scorer: Option<Arc<dyn ProfileScorer>>,
    ) -> Env {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db().clone();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let lib = Fixture::new(&db).insert_library_path(&root).await;
        let mut roots = HashMap::from([(lib, root.clone())]);
        if let Some((_, id)) = s3 {
            execute_all(
                &db,
                &[&format!(
                    "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                     VALUES ('{id}', 's3://media/tv', 'series', '{TS}', '{TS}')"
                )],
            )
            .await;
            roots.insert(id, "s3://media/tv".to_owned());
        }
        let events = EventBus::new(64);
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap(),
        ));
        let mut library = Library::new(db.clone(), clock.clone(), events.clone())
            .with_library_paths(Arc::new(Roots(roots)))
            .with_jobs(Arc::new(mydia_jobs::Jobs::new(db.clone(), clock)));
        if let Some((fake, _)) = s3 {
            library = library.with_storage_backends(vec![fake.backend("media")]);
        }
        let mut dup = Duplicates::new(library);
        if let Some(s) = scorer {
            dup = dup.with_scorer(s);
        }
        Env {
            _db: test_db,
            db,
            dup,
            events,
            lib,
            root,
            _dir: dir,
        }
    }

    fn fx(&self) -> Fixture<'_> {
        Fixture::new(&self.db)
    }

    async fn movie(&self, title: &str, year: i32) -> Uuid {
        self.fx().insert_movie(Item::new(title).year(year)).await
    }

    async fn show(&self, title: &str) -> Uuid {
        self.fx().insert_show(Item::new(title).year(2013)).await
    }

    async fn episode(&self, show: Uuid, season: i32, number: i32) -> Uuid {
        self.fx()
            .insert_episode_with(show, &Episode::new(season, number))
            .await
    }

    /// A file of `owner` in the local library.
    async fn file(&self, owner: Owner, path: &str, f: F) -> Uuid {
        insert_file(&self.db, owner, Some(self.lib), Some(path), &f).await
    }

    async fn groups(&self) -> Vec<Group> {
        self.dup.groups().await.unwrap()
    }

    async fn group(&self, subject: Uuid) -> Group {
        self.groups()
            .await
            .into_iter()
            .find(|g| g.subject_id == subject)
            .unwrap_or_else(|| panic!("no group for {subject}"))
    }

    async fn trashed_at(&self, id: Uuid) -> Option<String> {
        media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .map(|t| t.get().to_rfc3339())
    }
}

const TS: &str = "2026-08-18T21:01:36Z";

#[derive(Clone, Copy)]
enum Owner {
    Movie(Uuid),
    Episode(Uuid),
}

/// File attributes. Defaults: analyzed, a 1320 s duration, nothing else.
#[derive(Clone)]
struct F {
    resolution: Option<&'static str>,
    codec: Option<&'static str>,
    bitrate: Option<i32>,
    size: Option<i64>,
    metadata: Option<Value>,
    analyzed: bool,
    extra_kind: Option<&'static str>,
    inserted_at: &'static str,
}

impl F {
    fn new() -> F {
        F {
            resolution: None,
            codec: None,
            bitrate: None,
            size: None,
            metadata: Some(json!({"container": "mkv", "duration": 1320.0})),
            analyzed: true,
            extra_kind: None,
            inserted_at: TS,
        }
    }

    fn duration(mut self, seconds: f64) -> F {
        self.metadata = Some(json!({"container": "mkv", "duration": seconds}));
        self
    }

    fn metadata(mut self, m: Value) -> F {
        self.metadata = Some(m);
        self
    }

    fn quality(
        mut self,
        resolution: Option<&'static str>,
        codec: Option<&'static str>,
        bitrate: Option<i32>,
    ) -> F {
        self.resolution = resolution;
        self.codec = codec;
        self.bitrate = bitrate;
        self
    }

    fn size(mut self, s: i64) -> F {
        self.size = Some(s);
        self
    }

    fn unanalyzed(mut self) -> F {
        self.analyzed = false;
        self
    }

    fn extra(mut self, kind: &'static str) -> F {
        self.extra_kind = Some(kind);
        self
    }
}

fn text(v: Option<&str>) -> String {
    v.map_or_else(
        || "NULL".to_owned(),
        |s| format!("'{}'", s.replace('\'', "''")),
    )
}

fn num<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "NULL".to_owned(), |n| n.to_string())
}

async fn insert_file(db: &Db, owner: Owner, lib: Option<Uuid>, path: Option<&str>, f: &F) -> Uuid {
    let id = Uuid::new_v4();
    let (item, episode) = match owner {
        Owner::Movie(m) => (Some(m), None),
        Owner::Episode(e) => (None, Some(e)),
    };
    let metadata = f.metadata.as_ref().map(Value::to_string);
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, relative_path, \
             resolution, codec, bitrate, size, metadata, analyzed_at, extra_kind, inserted_at, updated_at) \
             VALUES ('{id}', {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, {}, '{}', '{TS}')",
            text(item.map(|u| u.to_string()).as_deref()),
            text(episode.map(|u| u.to_string()).as_deref()),
            text(lib.map(|u| u.to_string()).as_deref()),
            text(path),
            text(f.resolution),
            text(f.codec),
            num(f.bitrate),
            num(f.size),
            text(metadata.as_deref()),
            if f.analyzed { format!("'{TS}'") } else { "NULL".to_owned() },
            text(f.extra_kind),
            f.inserted_at,
        )],
    )
    .await;
    id
}

fn paths(files: &[&GroupFile]) -> Vec<String> {
    let mut out: Vec<String> = files
        .iter()
        .map(|f| f.relative_path().unwrap().to_owned())
        .collect();
    out.sort();
    out
}

fn records(rx: &mut Receiver<ActivityRecord>) -> Vec<ActivityRecord> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

// ---- Grouping (grouping_test.exs) ----

#[tokio::test]
async fn groups_an_episode_holding_two_active_files() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let ep = env.episode(show, 1, 1).await;
        let a = env.file(Owner::Episode(ep), "a.mkv", F::new()).await;
        let b = env.file(Owner::Episode(ep), "b.mkv", F::new()).await;

        let groups = env.groups().await;
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.subject_type, SubjectType::Episode);
        assert_eq!(g.subject_id, ep);
        assert_eq!(g.media_item.id.0, show);
        let mut ids: Vec<Uuid> = g.files.iter().map(GroupFile::id).collect();
        ids.sort();
        let mut want = vec![a, b];
        want.sort();
        assert_eq!(ids, want);
        assert_eq!(g.label(), "Harbor Lights S01E01");
    }
}

#[tokio::test]
async fn groups_a_movie_holding_two_active_files() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Zephyr Station", 2030).await;
        env.file(Owner::Movie(movie), "a.mkv", F::new()).await;
        env.file(Owner::Movie(movie), "b.mkv", F::new()).await;

        let groups = env.groups().await;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].subject_type, SubjectType::Movie);
        assert_eq!(groups[0].subject_id, movie);
        assert_eq!(groups[0].files.len(), 2);
        assert_eq!(groups[0].label(), "Zephyr Station");
    }
}

#[tokio::test]
async fn ignores_items_with_exactly_one_file() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Solo", 2020).await;
        env.file(Owner::Movie(movie), "a.mkv", F::new()).await;
        assert!(env.groups().await.is_empty());
    }
}

#[tokio::test]
async fn ignores_trashed_files_when_counting() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Solo", 2020).await;
        env.file(Owner::Movie(movie), "a.mkv", F::new()).await;
        let b = env.file(Owner::Movie(movie), "b.mkv", F::new()).await;
        execute_all(
            &env.db,
            &[&format!(
                "UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{b}'"
            )],
        )
        .await;
        assert!(env.groups().await.is_empty());
    }
}

#[tokio::test]
async fn group_files_carry_their_library_root() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Rooted", 2020).await;
        env.file(Owner::Movie(movie), "a.mkv", F::new()).await;
        env.file(Owner::Movie(movie), "b.mkv", F::new()).await;
        let g = &env.groups().await[0];
        assert!(
            g.files
                .iter()
                .all(|f| f.root.as_deref() == Some(env.root.as_str()))
        );
    }
}

// ---- Eligibility (eligibility_test.exs) ----

async fn muppets(env: &Env, files: &[(&str, F)]) -> Group {
    let movie = env.movie("Muppets Most Wanted", 2014).await;
    for (path, f) in files {
        env.file(Owner::Movie(movie), path, f.clone()).await;
    }
    env.group(movie).await
}

fn refused(group: &Group) -> Refusal {
    eligibility::check(group).unwrap_err()
}

#[tokio::test]
async fn refuses_two_orphaned_rows_sharing_no_path() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Muppets Most Wanted", 2014).await;
        // Identical rows trivially agree on duration: the registration
        // problem is the more actionable reason and must win.
        for _ in 0..2 {
            insert_file(
                &env.db,
                Owner::Movie(movie),
                None,
                None,
                &F::new().duration(6000.0),
            )
            .await;
        }
        let g = env.group(movie).await;
        assert_eq!(refused(&g), Refusal::DuplicateRegistration { path: None });
    }
}

#[tokio::test]
async fn refuses_when_any_file_has_no_duration() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                ("a.mkv", F::new().duration(6000.0)),
                ("b.avi", F::new().metadata(json!({"container": "avi"}))),
            ],
        )
        .await;
        match refused(&g) {
            Refusal::Unanalyzed {
                unanalyzed_count,
                paths,
            } => {
                assert_eq!(unanalyzed_count, 1);
                assert_eq!(paths, vec![Some("b.avi".to_owned())]);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn refuses_a_zero_duration_rather_than_dividing_by_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                ("a.mkv", F::new().duration(0.0)),
                ("b.mkv", F::new().duration(6000.0)),
            ],
        )
        .await;
        assert_eq!(refused(&g).reason(), RefusalReason::Unanalyzed);
    }
}

#[tokio::test]
async fn refuses_the_extras_shape_on_duration() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                (
                    "MU/Monsters University (2013).mkv",
                    F::new().duration(6360.0),
                ),
                ("MU/Campus Life.mkv", F::new().duration(280.0)),
            ],
        )
        .await;
        match refused(&g) {
            Refusal::DurationMismatch {
                spread,
                tolerance,
                longest,
                shortest,
            } => {
                assert!(spread > 0.02);
                assert!((tolerance - 0.02).abs() < f64::EPSILON);
                assert!((longest - 6360.0).abs() < f64::EPSILON);
                assert!((shortest - 280.0).abs() < f64::EPSILON);
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn refuses_the_cross_show_shape() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                ("Comme des tetes/S03E24.mkv", F::new().duration(1405.0)),
                ("Les mots/S03E24.mkv", F::new().duration(120.0)),
            ],
        )
        .await;
        assert_eq!(refused(&g).reason(), RefusalReason::DurationMismatch);
    }
}

#[tokio::test]
async fn accepts_durations_inside_the_tolerance() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                (
                    "Muppets Most Wanted (2014) 1080p.mkv",
                    F::new().duration(6000.0),
                ),
                (
                    "Muppets Most Wanted (2014) 720p.mkv",
                    F::new().duration(5900.0),
                ),
            ],
        )
        .await;
        assert_eq!(eligibility::check(&g), Ok(()));
    }
}

#[tokio::test]
async fn refuses_durations_just_outside_the_tolerance() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = muppets(
            &env,
            &[
                ("a.mkv", F::new().duration(6000.0)),
                ("b.mkv", F::new().duration(5800.0)),
            ],
        )
        .await;
        assert_eq!(refused(&g).reason(), RefusalReason::DurationMismatch);
    }
}

#[tokio::test]
async fn refuses_nothing_to_prune_for_an_empty_group() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let mut g = muppets(&env, &[("a.mkv", F::new()), ("b.mkv", F::new())]).await;
        g.files.clear();
        assert_eq!(refused(&g), Refusal::NothingToPrune { count: 0 });
    }
}

async fn episode_group(
    env: &Env,
    title: &str,
    season: i32,
    number: i32,
    files: &[&str],
    seconds: f64,
) -> Group {
    let show = env.show(title).await;
    let ep = env.episode(show, season, number).await;
    for path in files {
        env.file(Owner::Episode(ep), path, F::new().duration(seconds))
            .await;
    }
    env.group(ep).await
}

#[tokio::test]
async fn refuses_two_names_that_disagree() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = episode_group(
            &env,
            "FROM",
            4,
            2,
            &[
                "FROM/Season 04/From.S04E02.Fray.WEB-DL.1080p.UkrEng.mkv",
                "FROM/Season 04/From.S04E03.Crepe.1080p.AMZN.WEB-DL.H.264-MeM.mkv",
            ],
            3246.0,
        )
        .await;
        let reason = refused(&g).reason();
        assert!(
            matches!(
                reason,
                RefusalReason::NameMismatch | RefusalReason::EpisodeMismatch
            ),
            "{reason:?}"
        );
    }
}

#[tokio::test]
async fn accepts_two_releases_of_the_same_episode() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = episode_group(
            &env,
            "Rick and Morty",
            2,
            3,
            &[
                "Rick and Morty/Season 02/Rick.and.Morty.S02E03.1080p.BluRay.x265-RARBG.mp4",
                "Rick and Morty/Season 02/Rick.and.Morty.S02E03.480p.WEBRip.x264.mp4",
            ],
            1320.0,
        )
        .await;
        assert_eq!(eligibility::check(&g), Ok(()));
    }
}

#[tokio::test]
async fn recovers_the_season_from_folder_structure() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = episode_group(
            &env,
            "Show Name",
            3,
            5,
            &[
                "Show Name/Season 03/Show.Name.E05.1080p.WEB.mkv",
                "Show Name/Season 03/Show.Name.E05.720p.WEB.mkv",
            ],
            1320.0,
        )
        .await;
        assert_eq!(eligibility::check(&g), Ok(()));
    }
}

async fn zephyr(env: &Env, files: &[(&str, F)]) -> Group {
    let movie = env.movie("Zephyr Station", 2030).await;
    for (path, f) in files {
        env.file(Owner::Movie(movie), path, f.clone()).await;
    }
    env.group(movie).await
}

fn suspects(g: &Group) -> Vec<String> {
    paths(&eligibility::suspect_files(g))
}

#[tokio::test]
async fn suspects_flag_the_file_from_another_titles_folder() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = zephyr(
            &env,
            &[
                (
                    "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
                    F::new().duration(6000.0),
                ),
                (
                    "Starveil (2031)/Starveil.2031.1080p.mkv",
                    F::new().duration(7000.0),
                ),
            ],
        )
        .await;
        // The gate stops at duration and never reaches the name check.
        assert_eq!(refused(&g).reason(), RefusalReason::DurationMismatch);
        assert_eq!(
            suspects(&g),
            vec!["Starveil (2031)/Starveil.2031.1080p.mkv"]
        );
    }
}

#[tokio::test]
async fn suspects_leave_bonus_content_in_the_features_folder() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let bonus = "Zephyr Station (2030)/Gag Reel.mkv";
        let g = zephyr(
            &env,
            &[
                (
                    "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
                    F::new().duration(6000.0),
                ),
                (bonus, F::new().duration(280.0)),
            ],
        )
        .await;
        // Precondition: the bonus name does not bind, or this proves nothing.
        assert!(mydia_library::duplicates::names::unbound(
            bonus,
            &Target::from_item(&g.media_item)
        ));
        assert!(suspects(&g).is_empty());
    }
}

#[tokio::test]
async fn suspects_never_include_a_classified_extra() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let extra = "Zephyr Station (2030)/Featurettes/Outtakes.mkv";
        let g = zephyr(
            &env,
            &[
                (
                    "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
                    F::new().duration(6000.0),
                ),
                (extra, F::new().duration(600.0).extra("other")),
            ],
        )
        .await;
        assert!(mydia_library::duplicates::names::unbound(
            extra,
            &Target::from_item(&g.media_item)
        ));
        assert!(suspects(&g).is_empty());
    }
}

#[tokio::test]
async fn suspects_include_every_unbound_file_when_none_binds() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = zephyr(
            &env,
            &[
                (
                    "Starveil (2031)/Starveil.2031.1080p.mkv",
                    F::new().duration(7000.0),
                ),
                (
                    "Quillmoor (2029)/Quillmoor.2029.1080p.mkv",
                    F::new().duration(5000.0),
                ),
            ],
        )
        .await;
        assert_eq!(
            suspects(&g),
            vec![
                "Quillmoor (2029)/Quillmoor.2029.1080p.mkv",
                "Starveil (2031)/Starveil.2031.1080p.mkv"
            ]
        );
    }
}

#[tokio::test]
async fn suspects_flag_another_shows_file_in_an_episode_group() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = episode_group(
            &env,
            "Harbor Lights",
            1,
            1,
            &[
                "Harbor Lights/Season 01/Harbor.Lights.S01E01.mkv",
                "Quillmoor/Season 01/Quillmoor.S01E01.mkv",
            ],
            3000.0,
        )
        .await;
        assert_eq!(
            suspects(&g),
            vec!["Quillmoor/Season 01/Quillmoor.S01E01.mkv"]
        );
    }
}

#[tokio::test]
async fn suspects_flag_the_wrong_episode_file_in_the_shows_own_folder() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = episode_group(
            &env,
            "Harbor Lights",
            1,
            1,
            &[
                "Harbor Lights/Season 01/Harbor.Lights.S01E01.mkv",
                "Harbor Lights/Season 01/Harbor.Lights.S01E02.mkv",
            ],
            3000.0,
        )
        .await;
        assert_eq!(refused(&g).reason(), RefusalReason::EpisodeMismatch);
        assert_eq!(
            suspects(&g),
            vec!["Harbor Lights/Season 01/Harbor.Lights.S01E02.mkv"]
        );
    }
}

// ---- Ranker (ranker_test.exs) ----

async fn ranked(env: &Env, files: &[(&str, F)]) -> Group {
    let movie = env.movie("Ranked", 2020).await;
    for (path, f) in files {
        env.file(Owner::Movie(movie), path, f.clone()).await;
    }
    env.group(movie).await
}

async fn decide(g: Group, keeper: Option<Uuid>) -> ranker::Decision {
    ranker::decide(g, keeper, None).await.unwrap()
}

fn rel(f: &GroupFile) -> &str {
    f.relative_path().unwrap()
}

#[tokio::test]
async fn ranker_prefers_higher_resolution() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = ranked(
            &env,
            &[
                (
                    "low.avi",
                    F::new().quality(Some("360p"), Some("mpeg4"), Some(2_006_830)),
                ),
                (
                    "high.mp4",
                    F::new().quality(Some("1080p"), Some("hevc"), Some(2_002_656)),
                ),
            ],
        )
        .await;
        let d = decide(g, None).await;
        assert_eq!(rel(&d.keeper), "high.mp4");
        assert_eq!(
            d.losers.iter().map(rel).collect::<Vec<_>>(),
            vec!["low.avi"]
        );
        assert_eq!(d.ranker, RankerKind::Fallback);
        assert_eq!(
            d.reason,
            "No quality profile, ranked by resolution then bitrate (1080p, hevc, 2.0 Mbps)"
        );
    }
}

#[tokio::test]
async fn ranker_prefers_higher_bitrate_over_a_more_efficient_codec() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = ranked(
            &env,
            &[
                (
                    "kARiDo.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(8_817_626))
                        .size(1_581_811_675),
                ),
                (
                    "AniDub.mp4",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(4_981_199))
                        .size(956_867_074),
                ),
                (
                    "Sokudo.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("av1"), Some(2_898_871))
                        .size(520_011_219),
                ),
            ],
        )
        .await;
        let d = decide(g, None).await;
        assert_eq!(rel(&d.keeper), "kARiDo.mkv");
        assert_eq!(
            d.losers.iter().map(rel).collect::<Vec<_>>(),
            vec!["AniDub.mp4", "Sokudo.mkv"]
        );
    }
}

#[tokio::test]
async fn ranker_falls_through_to_size_then_codec() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = ranked(
            &env,
            &[
                (
                    "small.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(4_000_000))
                        .size(1_000_000),
                ),
                (
                    "big.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(4_000_000))
                        .size(2_000_000),
                ),
            ],
        )
        .await;
        assert_eq!(rel(&decide(g, None).await.keeper), "big.mkv");

        let g = ranked(
            &env,
            &[
                (
                    "h264.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(4_000_000))
                        .size(1_000_000),
                ),
                (
                    "av1.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("av1"), Some(4_000_000))
                        .size(1_000_000),
                ),
            ],
        )
        .await;
        assert_eq!(rel(&decide(g, None).await.keeper), "av1.mkv");
    }
}

#[tokio::test]
async fn ranker_is_deterministic_on_a_total_tie() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let f = F::new()
            .quality(Some("1080p"), Some("h264"), Some(4_000_000))
            .size(1_000_000);
        let g = ranked(&env, &[("a.mkv", f.clone()), ("b.mkv", f)]).await;
        let first = decide(g.clone(), None).await.keeper.id();
        assert_eq!(decide(g, None).await.keeper.id(), first);
    }
}

#[tokio::test]
async fn ranker_treats_a_missing_resolution_as_worst() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = ranked(
            &env,
            &[
                ("unknown.avi", F::new().size(900_000_000)),
                (
                    "known.mkv",
                    F::new()
                        .quality(Some("480p"), Some("mpeg4"), Some(1_874_724))
                        .size(800_000_000),
                ),
            ],
        )
        .await;
        assert_eq!(rel(&decide(g, None).await.keeper), "known.mkv");
    }
}

/// Scores by resolution pixels; unanalyzed files are unscorable.
struct PixelScorer;

#[async_trait]
impl ProfileScorer for PixelScorer {
    async fn score(
        &self,
        _profile: Uuid,
        media_type: &str,
        files: &[ScoredFile],
    ) -> Result<Vec<Option<f64>>, String> {
        assert_eq!(media_type, "movie");
        Ok(files
            .iter()
            .map(|f| {
                f.analyzed.then_some(match f.resolution.as_deref() {
                    Some("4K") => 100.0,
                    Some("1080p") => 60.0,
                    _ => 10.0,
                })
            })
            .collect())
    }
}

async fn profiled(env: &Env, files: &[(&str, F)]) -> Group {
    let profile = Uuid::new_v4();
    let movie = env.movie("Profiled", 2020).await;
    execute_all(
        &env.db,
        &[
            &format!(
                "INSERT INTO quality_profiles (id, name, quality_standards, inserted_at, updated_at) \
                 VALUES ('{profile}', 'p-{profile}', '{{}}', '{TS}', '{TS}')"
            ),
            &format!("UPDATE media_items SET quality_profile_id = '{profile}' WHERE id = '{movie}'"),
        ],
    )
    .await;
    for (path, f) in files {
        env.file(Owner::Movie(movie), path, f.clone()).await;
    }
    env.group(movie).await
}

#[tokio::test]
async fn ranker_uses_the_quality_profile_when_every_file_scores() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = profiled(
            &env,
            &[
                (
                    "low.mkv",
                    F::new()
                        .quality(Some("480p"), Some("mpeg4"), Some(9_000_000))
                        .size(500_000_000),
                ),
                (
                    "high.mkv",
                    F::new()
                        .quality(Some("4K"), Some("hevc"), None)
                        .size(20_000_000_000),
                ),
            ],
        )
        .await;
        let d = ranker::decide(g, None, Some(&PixelScorer)).await.unwrap();
        assert_eq!(d.ranker, RankerKind::Profile);
        assert_eq!(rel(&d.keeper), "high.mkv");
        assert_eq!(
            d.losers.iter().map(rel).collect::<Vec<_>>(),
            vec!["low.mkv"]
        );
        assert_eq!(d.reason, "Highest quality profile score (4K, hevc)");
    }
}

#[tokio::test]
async fn ranker_falls_back_for_the_whole_group_when_any_file_is_unscorable() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = profiled(
            &env,
            &[
                (
                    "analyzed.mkv",
                    F::new()
                        .quality(Some("1080p"), Some("h264"), Some(4_000_000))
                        .size(1_000_000),
                ),
                (
                    "unanalyzed.mkv",
                    F::new()
                        .quality(Some("480p"), Some("mpeg4"), Some(500_000))
                        .size(400_000)
                        .unanalyzed(),
                ),
            ],
        )
        .await;
        let d = ranker::decide(g, None, Some(&PixelScorer)).await.unwrap();
        assert_eq!(d.ranker, RankerKind::Fallback);
        assert_eq!(rel(&d.keeper), "analyzed.mkv");
    }
}

#[tokio::test]
async fn ranker_honours_an_explicit_keeper_and_ignores_an_unknown_one() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let g = ranked(
            &env,
            &[
                (
                    "high.mkv",
                    F::new().quality(Some("1080p"), Some("hevc"), Some(8_000_000)),
                ),
                (
                    "low.mkv",
                    F::new().quality(Some("720p"), Some("h264"), Some(2_000_000)),
                ),
            ],
        )
        .await;
        let chosen = g.files.iter().find(|f| rel(f) == "low.mkv").unwrap().id();
        let d = decide(g.clone(), Some(chosen)).await;
        assert_eq!(d.keeper.id(), chosen);
        assert_eq!(
            d.losers.iter().map(rel).collect::<Vec<_>>(),
            vec!["high.mkv"]
        );

        assert_eq!(
            rel(&decide(g, Some(Uuid::new_v4())).await.keeper),
            "high.mkv"
        );
    }
}

// ---- Prune (prune_test.exs) ----

/// Path, resolution, codec, bitrate and size of a release.
type Release = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    i32,
    i64,
);

const S02E03: [Release; 2] = [
    (
        "Harbor Lights/Season 02/Harbor.Lights.S02E03.1080p.BluRay.x265.mp4",
        Some("1080p"),
        Some("hevc"),
        2_002_656,
        3_000_000_000,
    ),
    (
        "Harbor Lights/Season 02/Harbor.Lights.S02E03.360p.WEBRip.x264.mp4",
        Some("360p"),
        Some("h264"),
        1_000_000,
        1_000_000_000,
    ),
];

/// Episode `number` of season 2 of `show`, holding the two copies of
/// `S02E03` (renamed to the episode): `(episode, keeper, loser)`.
async fn same_episode_twice(env: &Env, show: Uuid, number: i32) -> (Uuid, Uuid, Uuid) {
    let ep = env.episode(show, 2, number).await;
    let mut ids = Vec::new();
    for (path, res, codec, bitrate, size) in S02E03 {
        let path = path.replace("S02E03", &format!("S02E{number:02}"));
        let f = F::new()
            .duration(1320.0)
            .quality(res, codec, Some(bitrate))
            .size(size);
        ids.push(env.file(Owner::Episode(ep), &path, f).await);
    }
    (ep, ids[0], ids[1])
}

/// A movie with its own file plus a stray from another title's folder,
/// refused on duration: `(movie, own, stray)`.
async fn misfiled_movie(env: &Env) -> (Uuid, Uuid, Uuid) {
    let movie = env.movie("Zephyr Station", 2030).await;
    let own = env
        .file(
            Owner::Movie(movie),
            "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
            F::new().duration(6000.0),
        )
        .await;
    let stray = env
        .file(
            Owner::Movie(movie),
            "Starveil (2031)/Starveil.2031.1080p.mkv",
            F::new().duration(7000.0),
        )
        .await;
    (movie, own, stray)
}

async fn tidepool(env: &Env) -> (Uuid, Uuid) {
    let movie = env.movie("Tidepool Academy", 2013).await;
    env.file(
        Owner::Movie(movie),
        "TA/Tidepool Academy (2013).mkv",
        F::new().duration(6360.0),
    )
    .await;
    let extra = env
        .file(
            Owner::Movie(movie),
            "TA/Orientation Week.mkv",
            F::new().duration(280.0),
        )
        .await;
    (movie, extra)
}

fn none() -> HashMap<Uuid, Uuid> {
    HashMap::new()
}

#[tokio::test]
async fn plan_separates_prunable_decisions_from_refusals() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        same_episode_twice(&env, show, 3).await;
        let (movie, _) = tidepool(&env).await;

        let plan = env.dup.plan(&none()).await.unwrap();
        assert_eq!(plan.decisions.len(), 1);
        assert!(rel(&plan.decisions[0].keeper).contains("1080p"));
        assert_eq!(plan.refusals.len(), 1);
        assert_eq!(plan.refusals[0].0.subject_id, movie);
        assert_eq!(plan.refusals[0].1.reason(), RefusalReason::DurationMismatch);
    }
}

#[tokio::test]
async fn execute_trashes_the_selected_losers_and_leaves_the_keeper() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let mut rx = env.events.subscribe::<ActivityRecord>();
        let show = env.show("Harbor Lights").await;
        let (ep, keeper, loser) = same_episode_twice(&env, show, 3).await;
        // The loser exists on disk: its bytes move to the trash.
        let loser_path = Path::new(&env.root).join(S02E03[1].0);
        std::fs::create_dir_all(loser_path.parent().unwrap()).unwrap();
        std::fs::write(&loser_path, b"loser").unwrap();

        let result = env.dup.execute(&[loser], "admin", &none()).await.unwrap();
        assert_eq!(
            result.trashed.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![loser]
        );
        assert!(result.failed.is_empty());
        assert!(result.aborted.is_empty());
        assert_eq!(result.trashed[0].trashed_reason.as_deref(), Some("pruned"));
        assert!(env.trashed_at(loser).await.is_some());
        assert!(env.trashed_at(keeper).await.is_none());
        assert!(!loser_path.exists());

        let recs = records(&mut rx);
        assert_eq!(recs.len(), 1);
        let r = &recs[0];
        assert_eq!(r.kind, "media_file.pruned");
        assert_eq!(r.category, "media");
        assert_eq!(r.actor_type.as_deref(), Some("user"));
        assert_eq!(r.actor_id.as_deref(), Some("admin"));
        assert_eq!(r.resource_type.as_deref(), Some("episode"));
        assert_eq!(r.resource_id, Some(ep));
        assert_eq!(
            r.metadata,
            json!({
                "title": "Harbor Lights",
                "media_type": "tv_show",
                "kept": S02E03[0].0,
                "kept_id": keeper.to_string(),
                "trashed": [S02E03[1].0],
                "trashed_ids": [loser.to_string()],
                "bytes_reclaimed": 1_000_000_000_i64,
            })
        );
    }
}

#[tokio::test]
async fn execute_reports_an_unreachable_s3_loser_as_failed() {
    for backend in backends() {
        let fake = FakeS3::start("b").await;
        let s3 = Uuid::new_v4();
        let env = Env::with(backend, Some((&fake, s3)), None).await;
        let show = env.show("Harbor Lights").await;
        let ep = env.episode(show, 2, 3).await;
        let mut ids = Vec::new();
        for (path, res, codec, bitrate, size) in S02E03 {
            let f = F::new().quality(res, codec, Some(bitrate)).size(size);
            ids.push(insert_file(&env.db, Owner::Episode(ep), Some(s3), Some(path), &f).await);
        }
        fake.set_status_override(Some(500));

        let result = env.dup.execute(&[ids[1]], "admin", &none()).await.unwrap();
        assert!(result.trashed.is_empty());
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].0, ids[1]);
        assert!(
            result.failed[0].1.starts_with("trash_move_failed"),
            "{}",
            result.failed[0].1
        );
        assert!(env.trashed_at(ids[1]).await.is_none());
        assert!(env.trashed_at(ids[0]).await.is_none());
    }
}

#[tokio::test]
async fn execute_refuses_a_file_from_a_refused_group() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, extra) = tidepool(&env).await;
        let result = env.dup.execute(&[extra], "admin", &none()).await.unwrap();
        assert!(result.trashed.is_empty());
        assert_eq!(
            result.aborted,
            vec![(extra, Aborted::Refused(RefusalReason::DurationMismatch))]
        );
        assert!(env.trashed_at(extra).await.is_none());
    }
}

#[tokio::test]
async fn execute_refuses_to_trash_a_proposed_keeper() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (_, keeper, loser) = same_episode_twice(&env, show, 3).await;
        let result = env
            .dup
            .execute(&[keeper, loser], "admin", &none())
            .await
            .unwrap();
        assert_eq!(
            result.trashed.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![loser]
        );
        assert_eq!(result.aborted, vec![(keeper, Aborted::WouldLeaveNoFile)]);
    }
}

#[tokio::test]
async fn execute_reports_an_id_in_no_group() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let stranger = Uuid::new_v4();
        let result = env
            .dup
            .execute(&[stranger], "admin", &none())
            .await
            .unwrap();
        assert_eq!(result.aborted, vec![(stranger, Aborted::NotInAnyGroup)]);
    }
}

#[tokio::test]
async fn execute_honours_a_keeper_override() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (ep, ranked_keeper, overridden) = same_episode_twice(&env, show, 3).await;
        let keepers = HashMap::from([(ep, overridden)]);
        let result = env
            .dup
            .execute(&[ranked_keeper], "admin", &keepers)
            .await
            .unwrap();
        assert_eq!(
            result.trashed.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![ranked_keeper]
        );
        assert!(result.failed.is_empty() && result.aborted.is_empty());
        assert!(env.trashed_at(ranked_keeper).await.is_some());
        assert!(env.trashed_at(overridden).await.is_none());
    }
}

#[tokio::test]
async fn execute_never_empties_a_group_under_an_override() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (ep, ranked_keeper, overridden) = same_episode_twice(&env, show, 3).await;
        let keepers = HashMap::from([(ep, overridden)]);
        let result = env
            .dup
            .execute(&[ranked_keeper, overridden], "admin", &keepers)
            .await
            .unwrap();
        assert_eq!(
            result.trashed.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![ranked_keeper]
        );
        assert_eq!(
            result.aborted,
            vec![(overridden, Aborted::WouldLeaveNoFile)]
        );
        assert!(env.trashed_at(overridden).await.is_none());
    }
}

#[tokio::test]
async fn undo_restores_a_trashed_file() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (_, _, loser) = same_episode_twice(&env, show, 3).await;
        let loser_path = Path::new(&env.root).join(S02E03[1].0);
        std::fs::create_dir_all(loser_path.parent().unwrap()).unwrap();
        std::fs::write(&loser_path, b"loser").unwrap();
        env.dup.execute(&[loser], "admin", &none()).await.unwrap();
        assert!(env.trashed_at(loser).await.is_some());

        let result = env.dup.undo(&[loser], "admin").await.unwrap();
        assert_eq!(
            result.restored.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![loser]
        );
        assert!(result.failed.is_empty());
        assert!(env.trashed_at(loser).await.is_none());
        assert!(loser_path.exists());
    }
}

#[tokio::test]
async fn undo_skips_ids_that_are_not_trashed_or_unknown() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (_, keeper, loser) = same_episode_twice(&env, show, 3).await;

        let result = env
            .dup
            .undo(&[keeper, Uuid::new_v4()], "admin")
            .await
            .unwrap();
        assert!(result.restored.is_empty() && result.failed.is_empty());

        env.dup.execute(&[loser], "admin", &none()).await.unwrap();
        let result = env.dup.undo(&[loser, keeper], "admin").await.unwrap();
        assert_eq!(
            result.restored.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![loser]
        );
        assert!(env.trashed_at(loser).await.is_none());
    }
}

#[tokio::test]
async fn undo_records_one_prune_undone_per_episode() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let (ep_a, _, loser_a) = same_episode_twice(&env, show, 3).await;
        let (ep_b, _, loser_b) = same_episode_twice(&env, show, 4).await;
        env.dup.execute(&[loser_a], "admin", &none()).await.unwrap();
        env.dup.execute(&[loser_b], "admin", &none()).await.unwrap();
        let mut rx = env.events.subscribe::<ActivityRecord>();

        let result = env.dup.undo(&[loser_a, loser_b], "admin").await.unwrap();
        assert_eq!(result.restored.len(), 2);
        assert!(result.failed.is_empty());

        let recs = records(&mut rx);
        assert_eq!(recs.len(), 2);
        let by_resource: HashMap<Uuid, &ActivityRecord> =
            recs.iter().map(|r| (r.resource_id.unwrap(), r)).collect();
        for (ep, number) in [(ep_a, 3), (ep_b, 4)] {
            let r = by_resource[&ep];
            assert_eq!(r.kind, "media_file.prune_undone");
            assert_eq!(r.resource_type.as_deref(), Some("episode"));
            assert_eq!(r.metadata["title"], "Harbor Lights");
            assert_eq!(
                r.metadata["restored"],
                json!([S02E03[1].0.replace("S02E03", &format!("S02E{number:02}"))])
            );
            assert_eq!(r.metadata["bytes_restored"], 1_000_000_000_i64);
        }
    }
}

#[tokio::test]
async fn plan_suspects_name_the_stray_and_leave_eligible_groups_out() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (movie, _, stray) = misfiled_movie(&env).await;
        let show = env.show("Harbor Lights").await;
        let (ep, _, _) = same_episode_twice(&env, show, 3).await;

        let plan = env.dup.plan(&none()).await.unwrap();
        assert_eq!(
            plan.suspects[&movie].iter().copied().collect::<Vec<_>>(),
            vec![stray]
        );
        assert!(!plan.suspects.contains_key(&ep));
    }
}

// ---- Misfile (misfile_test.exs) ----

async fn harbor_files(env: &Env, files: &[(i32, &str)]) -> (Uuid, Vec<GroupFile>) {
    let show = env.show("Harbor Lights").await;
    let mut eps = HashMap::new();
    for (number, path) in files {
        let ep = if let Some(e) = eps.get(number) {
            *e
        } else {
            let e = env.episode(show, 1, *number).await;
            eps.insert(*number, e);
            e
        };
        env.file(Owner::Episode(ep), path, F::new()).await;
    }
    // Every file, as the scan loads them (with their library root).
    let rows = media_files::Entity::find()
        .all(env.db.conn())
        .await
        .unwrap();
    let files = rows
        .into_iter()
        .map(|m| GroupFile {
            model: m,
            root: Some(env.root.clone()),
        })
        .collect();
    (show, files)
}

fn episode_of(
    env_files: &[GroupFile],
    numbers: &HashMap<Uuid, i32>,
) -> impl Fn(&GroupFile) -> Option<(i32, i32)> {
    let map: HashMap<Uuid, i32> = env_files
        .iter()
        .filter_map(|f| numbers.get(&f.id()).map(|n| (f.id(), *n)))
        .collect();
    move |f: &GroupFile| map.get(&f.id()).map(|n| (1, *n))
}

#[tokio::test]
async fn classify_flags_another_shows_file_in_that_shows_folder() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, files) = harbor_files(
            &env,
            &[
                (1, "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv"),
                (2, "Quillmoor/Season 01/Quillmoor.S01E02.1080p.mkv"),
            ],
        )
        .await;
        let numbers: HashMap<Uuid, i32> = files
            .iter()
            .map(|f| (f.id(), if rel(f).contains("E01") { 1 } else { 2 }))
            .collect();
        let target = Target::from_parts("Harbor Lights", None, None);
        let c = misfile::classify(&files, &target, episode_of(&files, &numbers), false);
        let got: Vec<(&str, MisfileReason)> =
            c.suspects.iter().map(|(f, r)| (rel(f), *r)).collect();
        assert_eq!(
            got,
            vec![(
                "Quillmoor/Season 01/Quillmoor.S01E02.1080p.mkv",
                MisfileReason::Unbound
            )]
        );
        assert!(!c.nothing_binds);
    }
}

#[tokio::test]
async fn classify_flags_a_wrong_episode_file_in_the_shows_own_folder() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, files) = harbor_files(
            &env,
            &[(1, "Harbor Lights/Season 01/Harbor.Lights.S01E05.1080p.mkv")],
        )
        .await;
        let numbers: HashMap<Uuid, i32> = files.iter().map(|f| (f.id(), 1)).collect();
        let target = Target::from_parts("Harbor Lights", None, None);
        let c = misfile::classify(&files, &target, episode_of(&files, &numbers), false);
        assert_eq!(c.suspects.len(), 1);
        assert_eq!(c.suspects[0].1, MisfileReason::WrongEpisode);
    }
}

#[tokio::test]
async fn classify_reports_nothing_binds_when_no_file_binds() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Zephyr Station", 2030).await;
        env.file(
            Owner::Movie(movie),
            "Starveil (2031)/Starveil.2031.1080p.mkv",
            F::new(),
        )
        .await;
        let rows = media_files::Entity::find()
            .all(env.db.conn())
            .await
            .unwrap();
        let files: Vec<GroupFile> = rows
            .into_iter()
            .map(|m| GroupFile {
                model: m,
                root: Some(env.root.clone()),
            })
            .collect();
        let target = Target::from_parts("Zephyr Station", None, None);
        let c = misfile::classify(&files, &target, |_| None, false);
        assert_eq!(c.suspects.len(), 1);
        assert_eq!(c.suspects[0].1, MisfileReason::Unbound);
        assert!(c.nothing_binds);
    }
}

#[tokio::test]
async fn strict_titles_flag_a_stray_whose_title_the_parser_still_binds() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, files) = harbor_files(
            &env,
            &[
                (1, "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv"),
                (2, "Vardo/Season 01/Vardo.S01E02.1080p.mkv"),
            ],
        )
        .await;
        let numbers: HashMap<Uuid, i32> = files
            .iter()
            .map(|f| (f.id(), if rel(f).contains("E01") { 1 } else { 2 }))
            .collect();
        let target = Target::from_parts("Harbor Lights", None, None);
        // Precondition: the parser's own flag misses it (similarity 0.61).
        assert!(!mydia_library::duplicates::names::unbound(
            "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
            &target
        ));
        assert!(
            misfile::classify(&files, &target, episode_of(&files, &numbers), false)
                .suspects
                .is_empty()
        );
        let c = misfile::classify(&files, &target, episode_of(&files, &numbers), true);
        let got: Vec<(&str, MisfileReason)> =
            c.suspects.iter().map(|(f, r)| (rel(f), *r)).collect();
        assert_eq!(
            got,
            vec![(
                "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
                MisfileReason::Unbound
            )]
        );
    }
}

#[tokio::test]
async fn scan_finds_a_lone_stray_that_collides_with_nothing() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let e1 = env.episode(show, 1, 1).await;
        let e2 = env.episode(show, 1, 2).await;
        env.file(
            Owner::Episode(e1),
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv",
            F::new(),
        )
        .await;
        let stray = env
            .file(
                Owner::Episode(e2),
                "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
                F::new(),
            )
            .await;

        let findings = env.dup.scan_misfiled().await.unwrap();
        assert_eq!(findings.len(), 1);
        let f = &findings[0];
        assert_eq!(f.media_item.id.0, show);
        assert_eq!(f.file_count, 2);
        assert_eq!(
            f.suspects
                .iter()
                .map(|(g, r)| (g.id(), *r))
                .collect::<Vec<_>>(),
            vec![(stray, MisfileReason::Unbound)]
        );
        assert!(!f.nothing_binds);
    }
}

#[tokio::test]
async fn scan_ignores_classified_extras_and_items_with_nothing_wrong() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie = env.movie("Zephyr Station", 2030).await;
        env.file(
            Owner::Movie(movie),
            "Zephyr Station (2030)/Zephyr.Station.2030.1080p.mkv",
            F::new(),
        )
        .await;
        env.file(
            Owner::Movie(movie),
            "Starveil (2031)/Featurettes/Outtakes.mkv",
            F::new().extra("featurette"),
        )
        .await;
        assert!(env.dup.scan_misfiled().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn scan_skips_trashed_files() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let e1 = env.episode(show, 1, 1).await;
        env.file(
            Owner::Episode(e1),
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv",
            F::new(),
        )
        .await;
        let stray = env
            .file(
                Owner::Episode(e1),
                "Vardo/Season 01/Vardo.S01E01.1080p.mkv",
                F::new(),
            )
            .await;
        execute_all(
            &env.db,
            &[&format!(
                "UPDATE media_files SET trashed_at = '{TS}' WHERE id = '{stray}'"
            )],
        )
        .await;
        assert!(env.dup.scan_misfiled().await.unwrap().is_empty());
    }
}

// ---- Send to Review (Prune.send_to_review/2, Misfile.send_to_review/2,
// ImportCandidates.Store.return_to_review/2) ----

impl Env {
    async fn row_exists(&self, id: Uuid) -> bool {
        media_files::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await
            .unwrap()
            .is_some()
    }

    async fn candidates(&self) -> Vec<import_candidates::Model> {
        import_candidates::Entity::find()
            .all(self.db.conn())
            .await
            .unwrap()
    }

    /// `args` of every queued job of `worker`.
    async fn job_args(&self, worker: &str) -> Vec<Value> {
        let rows = self
            .db
            .conn()
            .query_all_raw(Statement::from_string(
                self.db.conn().get_database_backend(),
                format!(
                    "SELECT CAST(args AS TEXT) AS args FROM oban_jobs WHERE worker = '{worker}'"
                ),
            ))
            .await
            .unwrap();
        rows.iter()
            .map(|r| serde_json::from_str(&r.try_get::<String>("", "args").unwrap()).unwrap())
            .collect()
    }
}

#[tokio::test]
async fn send_to_review_detaches_a_refused_groups_file_and_records_the_activity() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (movie, own, stray) = misfiled_movie(&env).await;
        let mut rx = env.events.subscribe::<ActivityRecord>();

        let result = env.dup.send_to_review(&[stray], "42").await.unwrap();
        assert_eq!(
            result.returned.iter().map(|f| f.id.0).collect::<Vec<_>>(),
            vec![stray],
            "{backend:?}"
        );
        assert!(result.failed.is_empty() && result.aborted.is_empty());
        // The row goes; the keeper stays.
        assert!(!env.row_exists(stray).await);
        assert!(env.row_exists(own).await);

        // A candidate at the file's path, held out of unattended promotion
        // and queued for a review-policy rematch.
        let candidates = env.candidates().await;
        assert_eq!(candidates.len(), 1, "{backend:?}");
        let c = &candidates[0];
        assert_eq!(c.relative_path, "Starveil (2031)/Starveil.2031.1080p.mkv");
        assert_eq!(c.library_path_id.0, env.lib);
        assert_eq!(c.media_type.as_deref(), Some("movie"));
        assert!(c.returned_at.is_some());
        assert!(c.dismissed_at.is_none());
        assert_eq!(c.queued_op.as_deref(), Some("rematch"));
        assert!(c.queued_at.is_some() && c.queue_error.is_none());
        assert_eq!(
            env.job_args("Mydia.Jobs.RematchImportCandidates").await,
            vec![json!({"library_path_id": env.lib.to_string()})]
        );

        let recs = records(&mut rx);
        let returned: Vec<_> = recs
            .iter()
            .filter(|r| r.kind == "media_file.returned_to_review")
            .collect();
        assert_eq!(returned.len(), 1, "{backend:?}");
        let r = returned[0];
        assert_eq!(r.category, "media");
        assert_eq!(r.actor_type.as_deref(), Some("user"));
        assert_eq!(r.actor_id.as_deref(), Some("42"));
        assert_eq!(r.resource_type.as_deref(), Some("media_item"));
        assert_eq!(r.resource_id, Some(movie));
        assert_eq!(
            r.metadata,
            json!({
                "title": "Zephyr Station",
                "media_type": "movie",
                "file_path": "Starveil (2031)/Starveil.2031.1080p.mkv",
                "file_id": stray.to_string(),
            })
        );
    }
}

#[tokio::test]
async fn send_to_review_records_an_episode_file_against_its_episode() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let e1 = env.episode(show, 1, 1).await;
        let e2 = env.episode(show, 1, 2).await;
        env.file(
            Owner::Episode(e1),
            "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv",
            F::new(),
        )
        .await;
        let stray = env
            .file(
                Owner::Episode(e2),
                "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
                F::new(),
            )
            .await;
        let mut rx = env.events.subscribe::<ActivityRecord>();

        let result = env
            .dup
            .send_misfiled_to_review(&[stray], "7")
            .await
            .unwrap();
        assert_eq!(result.returned.len(), 1, "{backend:?}");
        assert!(result.aborted.is_empty() && result.failed.is_empty());
        let c = &env.candidates().await[0];
        // The candidate's type is the owning show's, not a movie default.
        assert_eq!(c.media_type.as_deref(), Some("tv_show"));
        let recs = records(&mut rx);
        let r = recs
            .iter()
            .find(|r| r.kind == "media_file.returned_to_review")
            .unwrap();
        assert_eq!(r.resource_type.as_deref(), Some("episode"));
        assert_eq!(r.resource_id, Some(e2));
        assert_eq!(r.metadata["title"], "Harbor Lights");
        assert_eq!(r.metadata["media_type"], "tv_show");
    }
}

#[tokio::test]
async fn send_to_review_keeps_an_existing_candidates_match_and_clears_its_dismissal() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, _, stray) = misfiled_movie(&env).await;
        execute_all(
            &env.db,
            &[&format!(
                "INSERT INTO import_candidates (id, library_path_id, relative_path, anchor_key, \
                 provider_type, provider_id, title, attempts, dismissed_at, discovered_at, \
                 inserted_at, updated_at) VALUES ('{}', '{}', \
                 'Starveil (2031)/Starveil.2031.1080p.mkv', 'starveil', 'tmdb', '99', 'Starveil', 2, \
                 '{TS}', '{TS}', '{TS}', '{TS}')",
                Uuid::new_v4(),
                env.lib
            )],
        )
        .await;

        let result = env.dup.send_to_review(&[stray], "1").await.unwrap();
        assert_eq!(result.returned.len(), 1, "{backend:?}");
        let candidates = env.candidates().await;
        assert_eq!(candidates.len(), 1);
        let c = &candidates[0];
        assert!(c.dismissed_at.is_none());
        assert!(c.returned_at.is_some());
        assert_eq!(c.queued_op.as_deref(), Some("rematch"));
        // Attributes the return does not supply are kept.
        assert_eq!(c.provider_id.as_deref(), Some("99"));
        assert_eq!(c.title.as_deref(), Some("Starveil"));
        assert_eq!(c.attempts, 2);
    }
}

#[tokio::test]
async fn send_to_review_refuses_ids_it_cannot_verify() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let (_, own, stray) = misfiled_movie(&env).await;
        let show = env.show("Harbor Lights").await;
        let (_, keeper, _) = same_episode_twice(&env, show, 3).await;
        let stranger = Uuid::new_v4();

        // Every file of the refused group, a file of an eligible group, and
        // an unknown id: nothing is detached.
        let result = env
            .dup
            .send_to_review(&[own, stray, keeper, stranger, stranger], "1")
            .await
            .unwrap();
        assert!(result.returned.is_empty(), "{backend:?}");
        // The group's files keep insertion order (equal timestamps tie by id).
        let (group, rest) = result.aborted.split_at(2);
        let mut group = group.to_vec();
        group.sort_by_key(|(id, _)| *id);
        let mut expected = vec![
            (own, Aborted::WouldLeaveNoFile),
            (stray, Aborted::WouldLeaveNoFile),
        ];
        expected.sort_by_key(|(id, _)| *id);
        assert_eq!(group, expected, "{backend:?}");
        assert_eq!(
            rest,
            [
                (keeper, Aborted::NotInAnyGroup),
                (stranger, Aborted::NotInAnyGroup)
            ]
        );
        assert!(env.row_exists(own).await && env.row_exists(stray).await);
        assert!(env.candidates().await.is_empty());
    }
}

#[tokio::test]
async fn send_misfiled_to_review_re_verifies_suspects() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let e1 = env.episode(show, 1, 1).await;
        let e2 = env.episode(show, 1, 2).await;
        let own = env
            .file(
                Owner::Episode(e1),
                "Harbor Lights/Season 01/Harbor.Lights.S01E01.1080p.mkv",
                F::new(),
            )
            .await;
        let stray = env
            .file(
                Owner::Episode(e2),
                "Vardo/Season 01/Vardo.S01E02.1080p.mkv",
                F::new(),
            )
            .await;

        // The item's own file is no suspect; an unknown id is not either.
        let stranger = Uuid::new_v4();
        let result = env
            .dup
            .send_misfiled_to_review(&[own, stranger], "1")
            .await
            .unwrap();
        assert!(result.returned.is_empty(), "{backend:?}");
        assert_eq!(
            result.aborted,
            vec![
                (own, Aborted::NotASuspect),
                (stranger, Aborted::NotASuspect)
            ]
        );
        assert!(env.candidates().await.is_empty());

        let result = env
            .dup
            .send_misfiled_to_review(&[stray], "1")
            .await
            .unwrap();
        assert_eq!(result.returned.len(), 1);
        assert!(env.row_exists(own).await && !env.row_exists(stray).await);
        // Once detached it is no longer a suspect.
        let again = env
            .dup
            .send_misfiled_to_review(&[stray], "1")
            .await
            .unwrap();
        assert_eq!(again.aborted, vec![(stray, Aborted::NotASuspect)]);
    }
}

#[tokio::test]
async fn send_misfiled_to_review_never_empties_an_item() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show = env.show("Harbor Lights").await;
        let e1 = env.episode(show, 1, 1).await;
        // Nothing binds: every file of the item is a suspect.
        let a = env
            .file(
                Owner::Episode(e1),
                "Vardo/Season 01/Vardo.S01E01.1080p.mkv",
                F::new(),
            )
            .await;
        let result = env.dup.send_misfiled_to_review(&[a], "1").await.unwrap();
        assert!(result.returned.is_empty(), "{backend:?}");
        assert_eq!(result.aborted, vec![(a, Aborted::WouldLeaveNoFile)]);
        assert!(env.row_exists(a).await);
    }
}
