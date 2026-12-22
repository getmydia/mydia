//! Maintenance jobs (`LibraryMove`, `LibraryRename`, `LibraryReorganize`,
//! `SidecarCleanup`) and scan/maintenance REST triggers on both SQLite and
//! Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::Utc;
use common::fakes::RecordingNotifier;
use common::{Fixture, Item};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{Engine, HistoryFilter, Jobs};
use mydia_library::entities::{media_files, media_items};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory, MediaServerNotifier};
use mydia_library::maintenance::move_item;
use mydia_library::maintenance::sidecars;
use mydia_library::maintenance::{
    LIBRARY_MOVE, LIBRARY_RENAME, LIBRARY_REORGANIZE, LibraryRenameCompleted, LibraryRenameStarted,
    LibraryReorganizeCompleted, LibraryReorganizeStarted, MEDIA_RECLASSIFY,
    MediaReclassifyCompleted, SIDECAR_CLEANUP, SidecarCleanupCompleted, SidecarCleanupStarted,
};
use mydia_library::{Library, LibraryFeature};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, IntoActiveModel as _, Set};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct TestPaths {
    paths: Vec<LibraryPathData>,
    categories: HashMap<String, BTreeMap<String, String>>,
}

impl TestPaths {
    fn new(paths: Vec<LibraryPathData>) -> Self {
        Self {
            paths,
            categories: HashMap::new(),
        }
    }

    fn with_categories(mut self, lp_id: &str, cats: BTreeMap<String, String>) -> Self {
        self.categories.insert(lp_id.to_owned(), cats);
        self
    }

    fn lp(id: Uuid, path: &str, auto_rename: bool, auto_organize: bool) -> LibraryPathData {
        LibraryPathData {
            id: id.to_string(),
            path: path.to_owned(),
            r#type: "mixed".to_owned(),
            monitored: true,
            scan_interval: None,
            last_scan_at: None,
            auto_organize,
            auto_import: true,
            write_nfo: false,
            auto_rename,
            tv_metadata_source: None,
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for TestPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.paths.iter().filter(|p| p.monitored).cloned().collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.paths.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                let s = id.to_string();
                self.paths
                    .iter()
                    .find(|p| p.id == s)
                    .map(|p| (*id, p.path.clone()))
            })
            .collect())
    }

    async fn category_paths(&self, id: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(self.categories.get(id).cloned().unwrap_or_default())
    }
}

struct TestAuth;

#[async_trait]
impl Authenticator for TestAuth {
    async fn authenticate(&self, creds: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(token) = creds.bearer.as_deref() else {
            return Ok(None);
        };
        let role = match token {
            "admin" => Role::Admin,
            "user" => Role::User,
            "guest" => Role::Guest,
            _ => return Ok(None),
        };
        Ok(Some(Principal::new(
            Uuid::new_v4(),
            role,
            Restrictions::default(),
            None,
            AuthMethod::Bearer,
        )))
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _perm: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

async fn make_state(
    tdb: &TestDb,
    trash_dir: Option<&str>,
    paths: Arc<dyn LibraryPathDirectory>,
) -> (AppState, Jobs, Engine) {
    make_state_with(tdb, trash_dir, paths, None).await
}

async fn make_state_with(
    tdb: &TestDb,
    trash_dir: Option<&str>,
    paths: Arc<dyn LibraryPathDirectory>,
    notifier: Option<Arc<dyn MediaServerNotifier>>,
) -> (AppState, Jobs, Engine) {
    let mut env = HashMap::new();
    if let Some(dir) = trash_dir {
        env.insert("MYDIA_TRASH_DIR".to_owned(), dir.to_owned());
    }
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env,
    };
    let config = ConfigHandle::new(load(&opts, tdb.db()).await.unwrap(), opts);
    let clock: Arc<dyn mydia_core::clock::Clock> = Arc::new(FixedClock::new(Utc::now()));
    let events = EventBus::new(128);
    let jobs = Jobs::new(tdb.db().clone(), clock.clone());
    let mut builder = ServicesBuilder::default();
    builder.insert::<dyn LibraryPathDirectory>(paths).unwrap();
    if let Some(notifier) = notifier {
        builder.insert::<dyn MediaServerNotifier>(notifier).unwrap();
    }
    builder.insert::<Jobs>(Arc::new(jobs.clone())).unwrap();
    builder
        .insert::<dyn Authenticator>(Arc::new(TestAuth))
        .unwrap();
    let state = AppState {
        db: tdb.db().clone(),
        config,
        clock: clock.clone(),
        events: events.clone(),
        services: builder.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    let workers = LibraryFeature.workers(&state);
    let engine = Engine::builder(jobs.clone())
        .workers(workers)
        .node("test-node")
        .manual()
        .build()
        .unwrap();
    (state, jobs, engine)
}

async fn insert_lp_row(db: &Db, id: Uuid, path: &str) {
    execute_all(
        db,
        &[&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{id}', '{}', 'mixed', '{}', '{}')",
            path.replace('\'', "''"),
            common::TS,
            common::TS,
        )],
    )
    .await;
}

async fn insert_movie_file_with_rel(
    db: &Db,
    item_id: Uuid,
    lp_id: Uuid,
    rel_path: &str,
    size: Option<i64>,
    resolution: Option<&str>,
    codec: Option<&str>,
) -> Uuid {
    let file_id = Uuid::new_v4();
    let res_sql = resolution.map_or_else(|| "NULL".to_owned(), |r| format!("'{r}'"));
    let codec_sql = codec.map_or_else(|| "NULL".to_owned(), |c| format!("'{c}'"));
    let size_sql = size.map_or_else(|| "NULL".to_owned(), |s| s.to_string());
    let meta_sql = if resolution.is_some() {
        r#"'{"source":"BluRay"}'"#
    } else {
        "NULL"
    };
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
             size, resolution, codec, metadata, inserted_at, updated_at) \
             VALUES ('{file_id}', '{item_id}', '{lp_id}', '{}', {size_sql}, {res_sql}, {codec_sql}, {meta_sql}, '{}', '{}')",
            rel_path.replace('\'', "''"),
            common::TS,
            common::TS,
        )],
    )
    .await;
    file_id
}

fn drain_rx<E: mydia_events::Event + Clone>(
    rx: &mut tokio::sync::broadcast::Receiver<E>,
) -> Vec<E> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

#[tokio::test]
async fn library_move_plans_previews_executes_and_handles_cancel() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src_lib");
        let dst_dir = tmp.path().join("dst_lib");
        let trash_dir = tmp.path().join("trash");
        std::fs::create_dir_all(src_dir.join("The Matrix (1999)")).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();

        let video_rel = "The Matrix (1999)/The Matrix (1999).mkv";
        let video_abs = src_dir.join(video_rel);
        let sidecar_abs = src_dir.join("The Matrix (1999)/The Matrix (1999).en.srt");
        let leftover_abs = src_dir.join("The Matrix (1999)/extras/behind.txt");
        std::fs::create_dir_all(leftover_abs.parent().unwrap()).unwrap();
        std::fs::write(&video_abs, b"fake-video-payload-12345").unwrap();
        std::fs::write(&sidecar_abs, b"1\n00:00:01,000 --> 00:00:02,000\nHi\n").unwrap();
        std::fs::write(&leftover_abs, b"behind the scenes").unwrap();

        let src_lp_id = Uuid::new_v4();
        let dst_lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), src_lp_id, src_dir.to_str().unwrap()).await;
        insert_lp_row(tdb.db(), dst_lp_id, dst_dir.to_str().unwrap()).await;

        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(
                Item::new("The Matrix")
                    .id(item_id)
                    .year(1999)
                    .library(src_lp_id),
            )
            .await;
        let file_id = insert_movie_file_with_rel(
            tdb.db(),
            item_id,
            src_lp_id,
            video_rel,
            Some(24),
            None,
            None,
        )
        .await;

        let dst_lp = TestPaths::lp(dst_lp_id, dst_dir.to_str().unwrap(), false, false);
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![
            TestPaths::lp(src_lp_id, src_dir.to_str().unwrap(), false, false),
            dst_lp.clone(),
        ]));
        let notifier = RecordingNotifier::default();
        let (state, jobs, engine) = make_state_with(
            &tdb,
            Some(trash_dir.to_str().unwrap()),
            paths,
            Some(Arc::new(notifier.clone())),
        )
        .await;
        let lib = Library::from_state(&state);

        let item = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();

        let prev = move_item::preview(&lib, &item, &dst_lp).await.unwrap();
        assert_eq!(prev.files, 1);
        assert_eq!(prev.skipped, 0);
        assert_eq!(prev.bytes, 24);
        assert_eq!(prev.examples.len(), 1);

        // Retarget item's library_path_id to dst_lp as Elixir LibraryMove.move_item/3 does
        let mut active = item.into_active_model();
        active.library_path_id = Set(Some(DbUuid(dst_lp_id)));
        active.update(tdb.db().conn()).await.unwrap();

        let mut activity_rx = state.events.subscribe::<ActivityRecord>();

        jobs.insert(LIBRARY_MOVE.new_job(json!({
            "media_item_id": item_id.to_string(),
            "target_library_path_id": dst_lp_id.to_string(),
            "from_library_path_id": src_lp_id.to_string(),
        })))
        .await
        .unwrap();

        engine.drain("default").await.unwrap();

        let moved_file = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(moved_file.library_path_id, Some(DbUuid(dst_lp_id)));
        let new_rel = moved_file.relative_path.unwrap();
        assert!(dst_dir.join(&new_rel).exists(), "dest video missing");
        let new_sidecar = dst_dir.join("The Matrix (1999)/The Matrix (1999).en.srt");
        assert!(new_sidecar.exists(), "dest sidecar missing");
        let new_leftover = dst_dir.join("The Matrix (1999)/extras/behind.txt");
        assert!(new_leftover.exists(), "dest leftover missing");
        assert!(!video_abs.exists(), "source video should be removed");
        assert!(!sidecar_abs.exists(), "source sidecar should be removed");
        // `LibraryMove` ends with `MediaServerNotifier.notify_all(path: target.path)`.
        assert_eq!(
            notifier.calls(),
            vec![Some(dst_dir.to_str().unwrap().to_owned())],
            "{backend:?}"
        );

        // Now test cancel / rollback when target library path is missing/disabled.
        let missing_lp = Uuid::new_v4();
        insert_lp_row(tdb.db(), missing_lp, "/nonexistent/missing_lp").await;
        let mut active2 = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap()
            .into_active_model();
        active2.library_path_id = Set(Some(DbUuid(missing_lp)));
        active2.update(tdb.db().conn()).await.unwrap();

        jobs.insert(LIBRARY_MOVE.new_job(json!({
            "media_item_id": item_id.to_string(),
            "target_library_path_id": missing_lp.to_string(),
            "from_library_path_id": dst_lp_id.to_string(),
        })))
        .await
        .unwrap();

        engine.drain("default").await.unwrap();

        let restored = media_items::Entity::find_by_id(DbUuid(item_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.library_path_id, Some(DbUuid(dst_lp_id)));

        let activities = drain_rx(&mut activity_rx);
        let kinds: Vec<&str> = activities.iter().map(|a| a.kind.as_str()).collect();
        assert!(kinds.contains(&"media_item.library_moved"), "{kinds:?}");
        assert!(
            kinds.contains(&"media_item.library_move_failed"),
            "{kinds:?}"
        );
    }
}

#[tokio::test]
async fn library_rename_renames_files_sidecars_and_emits_events() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("movies");
        let trash = tmp.path().join("trash");
        std::fs::create_dir_all(root.join("The Matrix (1999)")).unwrap();

        let old_rel = "The Matrix (1999)/The.Matrix.1999.1080p.BluRay.x264-GROUP.mkv";
        let old_abs = root.join(old_rel);
        let old_srt = root.join("The Matrix (1999)/The.Matrix.1999.1080p.BluRay.x264-GROUP.en.srt");
        std::fs::write(&old_abs, b"video").unwrap();
        std::fs::write(&old_srt, b"sub").unwrap();

        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(Item::new("The Matrix").id(item_id).year(1999))
            .await;
        let file_id = insert_movie_file_with_rel(
            tdb.db(),
            item_id,
            lp_id,
            old_rel,
            None,
            Some("1080p"),
            Some("x264"),
        )
        .await;

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            root.to_str().unwrap(),
            true,
            false,
        )]));
        let (state, jobs, engine) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;

        let mut started_rx = state.events.subscribe::<LibraryRenameStarted>();
        let mut completed_rx = state.events.subscribe::<LibraryRenameCompleted>();

        jobs.insert(LIBRARY_RENAME.new_job(json!({ "library_path_id": lp_id.to_string() })))
            .await
            .unwrap();
        engine.drain("media").await.unwrap();

        let updated = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        let new_rel = updated.relative_path.unwrap();
        assert_eq!(
            new_rel,
            "The Matrix (1999)/The Matrix (1999) [BluRay-1080p] [x264]-GROUP.mkv"
        );
        assert!(root.join(&new_rel).exists());
        assert!(!old_abs.exists());
        assert!(
            root.join("The Matrix (1999)/The Matrix (1999) [BluRay-1080p] [x264]-GROUP.en.srt")
                .exists()
        );
        assert!(!old_srt.exists());

        let started = drain_rx(&mut started_rx);
        let completed = drain_rx(&mut completed_rx);
        assert_eq!(started.len(), 1);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].renamed, 1);
        assert_eq!(completed[0].errors, 0);
    }
}

#[tokio::test]
async fn library_reorganize_moves_category_paths_and_prunes_empty_dirs() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("library");
        let anime_dir = root.join("anime_movies");
        let trash = tmp.path().join("trash");
        std::fs::create_dir_all(root.join("unsorted")).unwrap();
        std::fs::create_dir_all(&anime_dir).unwrap();

        let old_rel = "unsorted/Akira (1988).mkv";
        std::fs::write(root.join(old_rel), b"akira-bytes").unwrap();

        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(
                Item::new("Akira")
                    .id(item_id)
                    .year(1988)
                    .category("anime_movie")
                    .library(lp_id),
            )
            .await;
        let file_id =
            insert_movie_file_with_rel(tdb.db(), item_id, lp_id, old_rel, None, None, None).await;

        let mut cats = BTreeMap::new();
        cats.insert("anime_movie".to_owned(), "anime_movies".to_owned());
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(
            TestPaths::new(vec![TestPaths::lp(
                lp_id,
                root.to_str().unwrap(),
                false,
                true,
            )])
            .with_categories(&lp_id.to_string(), cats),
        );
        let (state, jobs, engine) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;

        let mut started_rx = state.events.subscribe::<LibraryReorganizeStarted>();
        let mut completed_rx = state.events.subscribe::<LibraryReorganizeCompleted>();

        let app = LibraryFeature.routes().with_state(state);
        let (status, plan) = get_json(&app, &format!("/paths/{lp_id}/reorganize/preview")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            plan,
            json!({ "total": 1, "moved": 1, "skipped": 0, "errors": 0 })
        );
        assert!(root.join(old_rel).exists(), "a preview moves nothing");

        jobs.insert(LIBRARY_REORGANIZE.new_job(json!({ "library_path_id": lp_id.to_string() })))
            .await
            .unwrap();
        engine.drain("media").await.unwrap();

        let updated = media_files::Entity::find_by_id(DbUuid(file_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            updated.relative_path.as_deref(),
            Some("anime_movies/Akira (1988)/Akira (1988).mkv")
        );
        assert!(anime_dir.join("Akira (1988)/Akira (1988).mkv").exists());
        assert!(
            !root.join("unsorted").exists(),
            "empty source dir should be pruned"
        );

        assert_eq!(drain_rx(&mut started_rx).len(), 1);
        let completed = drain_rx(&mut completed_rx);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].moved, 1);
    }
}

async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(uri)
        .header(header::AUTHORIZATION, "Bearer admin")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(request).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// Two files with one destination, and a stranger already there: nothing is
/// overwritten, in the plan or in the run.
#[tokio::test]
async fn library_reorganize_never_replaces_another_file() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("library");
        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        for (title, rels) in [
            ("Quiet Harbor", vec!["a/q.mkv", "b/q.mkv"]),
            ("Tin Lantern", vec!["c/t.mkv"]),
        ] {
            let item_id = Uuid::new_v4();
            Fixture::new(tdb.db())
                .insert_movie(Item::new(title).id(item_id).year(2001).library(lp_id))
                .await;
            for rel in rels {
                std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
                std::fs::write(root.join(rel), rel).unwrap();
                insert_movie_file_with_rel(tdb.db(), item_id, lp_id, rel, None, None, None).await;
            }
        }
        let stranger = root.join("Tin Lantern (2001)/t.mkv");
        std::fs::create_dir_all(stranger.parent().unwrap()).unwrap();
        std::fs::write(&stranger, "stranger").unwrap();

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            root.to_str().unwrap(),
            false,
            true,
        )]));
        let (state, jobs, engine) = make_state(&tdb, None, paths).await;
        let mut completed_rx = state.events.subscribe::<LibraryReorganizeCompleted>();
        let app = LibraryFeature.routes().with_state(state);
        let (_, plan) = get_json(&app, &format!("/paths/{lp_id}/reorganize/preview")).await;
        assert_eq!(
            plan,
            json!({ "total": 3, "moved": 1, "skipped": 0, "errors": 2 })
        );

        jobs.insert(LIBRARY_REORGANIZE.new_job(json!({ "library_path_id": lp_id.to_string() })))
            .await
            .unwrap();
        engine.drain("media").await.unwrap();
        let completed = drain_rx(&mut completed_rx);
        assert_eq!((completed[0].moved, completed[0].errors), (1, 2));
        assert_eq!(std::fs::read_to_string(&stranger).unwrap(), "stranger");
        assert_eq!(
            std::fs::read_to_string(root.join("c/t.mkv")).unwrap(),
            "c/t.mkv"
        );
        let left = ["a/q.mkv", "b/q.mkv"]
            .iter()
            .filter(|rel| root.join(rel).exists())
            .count();
        assert_eq!(left, 1, "one file moved, the other stayed");
    }
}

/// A run that cannot start still ends, so the page's spinner does too.
#[tokio::test]
async fn failed_reorganize_and_reclassify_report_completion() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(Vec::new()));
        let (state, jobs, engine) = make_state(&tdb, None, paths).await;
        let mut reorganized = state.events.subscribe::<LibraryReorganizeCompleted>();
        let mut reclassified = state.events.subscribe::<MediaReclassifyCompleted>();
        let args = json!({ "library_path_id": Uuid::new_v4().to_string() });
        jobs.insert(LIBRARY_REORGANIZE.new_job(args.clone()))
            .await
            .unwrap();
        jobs.insert(MEDIA_RECLASSIFY.new_job(args)).await.unwrap();
        engine.drain("media").await.unwrap();
        assert_eq!(
            drain_rx(&mut reorganized)[0].error.as_deref(),
            Some("library_unavailable")
        );
        assert_eq!(
            drain_rx(&mut reclassified)[0].error.as_deref(),
            Some("library_path_not_found")
        );
    }
}

/// `BulkRename.preview/1` and `SidecarCleanup.preview/1` over the API.
#[tokio::test]
async fn rename_and_sidecar_previews_list_the_work_and_change_nothing() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("library");
        let trash = tmp.path().join("trash");
        let lp_id = Uuid::new_v4();
        let gone = Uuid::new_v4();
        let s3 = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(
                Item::new("Quiet Harbor")
                    .id(item_id)
                    .year(2001)
                    .library(lp_id),
            )
            .await;
        for rel in ["one/raw.mkv", "two/x.mkv", "two/y.mkv"] {
            std::fs::create_dir_all(root.join(rel).parent().unwrap()).unwrap();
            std::fs::write(root.join(rel), b"v").unwrap();
            insert_movie_file_with_rel(tdb.db(), item_id, lp_id, rel, None, None, None).await;
        }
        std::fs::create_dir_all(root.join("one")).unwrap();
        std::fs::write(root.join("one/lost.nfo"), b"12345").unwrap();

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![
            TestPaths::lp(lp_id, root.to_str().unwrap(), true, true),
            TestPaths::lp(gone, tmp.path().join("gone").to_str().unwrap(), true, true),
            TestPaths::lp(s3, "s3://bucket/media", true, true),
        ]));
        let (state, _, _) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;
        let app = LibraryFeature.routes().with_state(state);

        let (status, plan) = get_json(&app, &format!("/paths/{lp_id}/rename/preview")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (plan["total"].as_u64(), plan["changed"].as_u64()),
            (Some(3), Some(3))
        );
        let conflicts: Vec<_> = plan["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["current_filename"].as_str(), c["reason"].as_str()))
            .collect();
        assert_eq!(
            conflicts,
            [
                (Some("x.mkv"), Some("duplicate_target")),
                (Some("y.mkv"), Some("duplicate_target"))
            ]
        );
        assert_eq!(plan["sample"].as_array().unwrap().len(), 1);
        assert_eq!(plan["sample"][0]["current_filename"], "raw.mkv");
        assert!(root.join("one/raw.mkv").exists());

        let (status, plan) =
            get_json(&app, &format!("/paths/{lp_id}/sidecar-cleanup/preview")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (plan["count"].as_u64(), plan["bytes"].as_u64()),
            (Some(1), Some(5))
        );
        let folder = &plan["folders"][0];
        assert!(folder["path"].as_str().unwrap().ends_with("/one"));
        assert!(
            folder["files"][0]
                .as_str()
                .unwrap()
                .ends_with("/one/lost.nfo")
        );
        assert!(root.join("one/lost.nfo").exists());

        for (id, action, code) in [
            (gone, "rename", "library_unavailable"),
            (gone, "sidecar-cleanup", "library_unavailable"),
            (s3, "sidecar-cleanup", "s3_unsupported"),
        ] {
            let (status, body) = get_json(&app, &format!("/paths/{id}/{action}/preview")).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
            assert!(body.to_string().contains(code), "{body}");
        }
    }
}

#[tokio::test]
async fn sidecar_cleanup_previews_and_moves_only_orphans() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("movies");
        let trash = tmp.path().join("trash");
        let folder = root.join("Dune (2021)");
        std::fs::create_dir_all(&folder).unwrap();

        let live_rel = "Dune (2021)/Dune (2021).mkv";
        std::fs::write(root.join(live_rel), b"dune").unwrap();
        std::fs::write(folder.join("Dune (2021).en.srt"), b"owned").unwrap();
        let orphan_srt = folder.join("OldRelease.en.srt");
        std::fs::write(&orphan_srt, b"orphan-sub").unwrap();
        let poster = folder.join("poster.jpg");
        std::fs::write(&poster, b"poster").unwrap();
        let movie_nfo = folder.join("movie.nfo");
        std::fs::write(&movie_nfo, b"<movie/>").unwrap();

        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(Item::new("Dune").id(item_id).year(2021))
            .await;
        insert_movie_file_with_rel(tdb.db(), item_id, lp_id, live_rel, None, None, None).await;

        let lp = TestPaths::lp(lp_id, root.to_str().unwrap(), false, false);
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![lp.clone()]));
        let (state, jobs, engine) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;
        let lib = Library::from_state(&state);

        let preview = sidecars::preview_orphans(&lib, &lp).await.unwrap();
        assert_eq!(preview.count, 1);
        assert_eq!(preview.bytes, 10);
        let found_paths: Vec<String> = preview.folders.into_iter().flat_map(|(_, ps)| ps).collect();
        assert_eq!(found_paths, vec![mydia_core::paths::to_stored(&orphan_srt)]);

        let mut started_rx = state.events.subscribe::<SidecarCleanupStarted>();
        let mut completed_rx = state.events.subscribe::<SidecarCleanupCompleted>();

        jobs.insert(SIDECAR_CLEANUP.new_job(json!({
            "library_path_id": lp_id.to_string(),
            "paths": found_paths,
        })))
        .await
        .unwrap();
        engine.drain("media").await.unwrap();

        assert!(!orphan_srt.exists(), "orphan should be moved to container");
        assert!(folder.join("Dune (2021).en.srt").exists());
        assert!(poster.exists());
        assert!(movie_nfo.exists());

        assert_eq!(drain_rx(&mut started_rx).len(), 1);
        let completed = drain_rx(&mut completed_rx);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].moved, 1);
        assert!(completed[0].container.is_some());
    }
}

/// `LibraryMove.Sidecars.for/1` passes every sidecar form — subtitles,
/// `.nfo`, `.edl` and `-thumb` images alike — through
/// `Subtitles.Sidecars.owned_by/2`: the sibling whose basename is the longest
/// prefix of the entry owns it. In a multi-version folder `Movie.Extended.nfo`
/// and `Movie.Extended.edl` belong to `Movie.Extended.mkv` only, never to
/// `Movie.mkv` beside it.
#[tokio::test]
async fn sidecars_follow_longest_prefix_ownership_in_multi_version_folders() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("movies");
        let trash = tmp.path().join("trash");
        let folder = root.join("Movie (2010)");
        std::fs::create_dir_all(&folder).unwrap();

        let base_rel = "Movie (2010)/Movie.mkv";
        let extended_rel = "Movie (2010)/Movie.Extended.mkv";
        for (name, bytes) in [
            ("Movie.mkv", &b"base"[..]),
            ("Movie.Extended.mkv", &b"extended"[..]),
            ("Movie.nfo", &b"<movie/>"[..]),
            ("Movie.en.srt", &b"base-sub"[..]),
            ("Movie-thumb.jpg", &b"base-thumb"[..]),
            ("Movie.Extended.nfo", &b"<movie/>"[..]),
            ("Movie.Extended.edl", &b"0.0 1.0 0"[..]),
            ("Movie.Extended.en.srt", &b"extended-sub"[..]),
            ("Movie.Extended-thumb.jpg", &b"extended-thumb"[..]),
        ] {
            std::fs::write(folder.join(name), bytes).unwrap();
        }

        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(Item::new("Movie").id(item_id).year(2010))
            .await;
        let base_id = insert_movie_file_with_rel(
            tdb.db(),
            item_id,
            lp_id,
            base_rel,
            None,
            Some("720p"),
            None,
        )
        .await;
        let extended_id = insert_movie_file_with_rel(
            tdb.db(),
            item_id,
            lp_id,
            extended_rel,
            None,
            Some("1080p"),
            None,
        )
        .await;

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            root.to_str().unwrap(),
            false,
            false,
        )]));
        let (state, _, _) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;
        let lib = Library::from_state(&state);
        let base = media_files::Entity::find_by_id(DbUuid(base_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        let extended = media_files::Entity::find_by_id(DbUuid(extended_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        let root_str = root.to_str().unwrap();

        let names = |paths: Vec<String>| -> Vec<String> {
            let mut names: Vec<String> = paths
                .into_iter()
                .map(|p| {
                    std::path::Path::new(&p)
                        .file_name()
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned()
                })
                .collect();
            names.sort();
            names
        };
        assert_eq!(
            names(sidecars::sidecars_for(&lib, &base, root_str).await.unwrap()),
            vec!["Movie-thumb.jpg", "Movie.en.srt", "Movie.nfo"],
            "{backend:?}"
        );
        assert_eq!(
            names(
                sidecars::sidecars_for(&lib, &extended, root_str)
                    .await
                    .unwrap()
            ),
            vec![
                "Movie.Extended-thumb.jpg",
                "Movie.Extended.edl",
                "Movie.Extended.en.srt",
                "Movie.Extended.nfo",
            ],
            "{backend:?}"
        );
    }
}

/// `Movie.mkv` beside `Movie.mp4` tie on the longest prefix, so
/// `FileRanking.best/1` picks the winner; the losing sibling takes none of
/// their shared sidecars.
#[tokio::test]
async fn sidecars_tie_break_by_file_ranking() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("movies");
        let trash = tmp.path().join("trash");
        let folder = root.join("Movie (2010)");
        std::fs::create_dir_all(&folder).unwrap();

        let hd_rel = "Movie (2010)/Movie.mkv";
        let sd_rel = "Movie (2010)/Movie.mp4";
        for (name, bytes) in [
            ("Movie.mkv", &b"hd"[..]),
            ("Movie.mp4", &b"sd"[..]),
            ("Movie.nfo", &b"<movie/>"[..]),
            ("Movie.en.srt", &b"sub"[..]),
            ("Movie-thumb.jpg", &b"thumb"[..]),
        ] {
            std::fs::write(folder.join(name), bytes).unwrap();
        }

        let lp_id = Uuid::new_v4();
        insert_lp_row(tdb.db(), lp_id, root.to_str().unwrap()).await;
        let item_id = Uuid::new_v4();
        Fixture::new(tdb.db())
            .insert_movie(Item::new("Movie").id(item_id).year(2010))
            .await;
        let hd_id =
            insert_movie_file_with_rel(tdb.db(), item_id, lp_id, hd_rel, None, Some("1080p"), None)
                .await;
        let sd_id =
            insert_movie_file_with_rel(tdb.db(), item_id, lp_id, sd_rel, None, Some("720p"), None)
                .await;

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            root.to_str().unwrap(),
            false,
            false,
        )]));
        let (state, _, _) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;
        let lib = Library::from_state(&state);
        let hd = media_files::Entity::find_by_id(DbUuid(hd_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        let sd = media_files::Entity::find_by_id(DbUuid(sd_id))
            .one(tdb.db().conn())
            .await
            .unwrap()
            .unwrap();
        let root_str = root.to_str().unwrap();

        let mut hd_sidecars = sidecars::sidecars_for(&lib, &hd, root_str).await.unwrap();
        hd_sidecars.sort();
        let expected: Vec<String> = ["Movie-thumb.jpg", "Movie.en.srt", "Movie.nfo"]
            .into_iter()
            .map(|n| mydia_core::paths::to_stored(&folder.join(n)))
            .collect();
        assert_eq!(hd_sidecars, expected, "{backend:?}");
        assert!(
            sidecars::sidecars_for(&lib, &sd, root_str)
                .await
                .unwrap()
                .is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn scan_and_maintenance_routes_enqueue_jobs_with_admin_auth() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("lib");
        let trash = tmp.path().join("trash");
        std::fs::create_dir_all(&root).unwrap();
        let lp_id = Uuid::new_v4();

        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![TestPaths::lp(
            lp_id,
            root.to_str().unwrap(),
            true,
            true,
        )]));
        let (state, jobs, _engine) = make_state(&tdb, Some(trash.to_str().unwrap()), paths).await;
        let app = LibraryFeature.routes().with_state(state);

        // Guests cannot trigger a scan (editors may, as in Elixir)
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/scan")
                    .header(header::AUTHORIZATION, "Bearer guest")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Admin scan trigger enqueues LibraryScanner
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/scan")
                    .header(header::AUTHORIZATION, "Bearer admin")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({ "library_path_id": lp_id.to_string() }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert!(body.get("job_id").and_then(Value::as_i64).is_some());

        // Maintenance triggers
        for (suffix, worker_name, req_body) in [
            ("reorganize", LIBRARY_REORGANIZE.name, ""),
            ("rename", LIBRARY_RENAME.name, ""),
            ("sidecar-cleanup", SIDECAR_CLEANUP.name, r#"{"paths":[]}"#),
        ] {
            let uri = format!("/paths/{lp_id}/{suffix}");
            let mut builder = Request::builder()
                .method("POST")
                .uri(&uri)
                .header(header::AUTHORIZATION, "Bearer admin");
            let body = if req_body.is_empty() {
                Body::empty()
            } else {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(req_body)
            };
            let resp = app
                .clone()
                .oneshot(builder.body(body).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::ACCEPTED, "failed for {uri}");

            let hist = jobs
                .history(&HistoryFilter {
                    worker: Some(worker_name.to_owned()),
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(hist.len(), 1, "missing job for {worker_name}");
        }

        // Unknown library path -> 404
        let missing = Uuid::new_v4();
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/paths/{missing}/rename"))
                    .header(header::AUTHORIZATION, "Bearer admin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}

/// `SidecarCleanup` is local-only in Elixir: an `s3://` library is refused
/// (`{:error, :s3_unsupported}`) and none of its paths is an orphan.
#[tokio::test]
async fn sidecar_cleanup_refuses_an_s3_library() {
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let lp_id = Uuid::new_v4();
        let lp = TestPaths::lp(lp_id, "s3://wasabi/media", false, false);
        let paths: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths::new(vec![lp.clone()]));
        let (state, _, _) = make_state(&tdb, None, paths).await;
        let lib = Library::from_state(&state);

        assert!(matches!(
            sidecars::preview_orphans(&lib, &lp).await,
            Err(sidecars::SidecarError::S3Unsupported)
        ));
        assert!(matches!(
            sidecars::cleanup_orphans(&lib, &lp, &[], Utc::now()).await,
            Err(sidecars::SidecarError::S3Unsupported)
        ));
        assert!(!sidecars::is_orphan(&lib, "s3://wasabi/media/A/stale.en.srt", &lp).await);
    }
}
