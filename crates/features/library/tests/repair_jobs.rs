//! Tests for `Mydia.Jobs.MonitoringRepair`, `Mydia.Jobs.ShowFileRepair`,
//! `Mydia.Media.CategoryClassifier`, and `Mydia.Jobs.MediaReclassify` on both
//! SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use common::{Episode, Fixture, Item};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_db::types::DbUuid;
use mydia_db::{Backend, Db};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{Engine, HistoryFilter, JobState, Jobs};
use mydia_library::edits::ItemUpdated;
use mydia_library::entities::{import_candidates, media_file_episodes, media_files, media_items};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::maintenance::MONITORING_REPAIR;
use mydia_library::maintenance::monitoring_repair::{
    self, Decision, RepairOneOutcome, enqueue_monitoring_repair,
};
use mydia_library::maintenance::reclassify::{
    self, MEDIA_RECLASSIFY, MediaReclassifyCompleted, MediaReclassifyStarted,
};
use mydia_library::maintenance::show_file_repair::{
    self, SHOW_FILE_REPAIR, enqueue_show_file_repair,
};
use mydia_library::{Library, LibraryFeature};
use mydia_system::{ActivityCreated, System};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

struct TestPaths(Vec<LibraryPathData>);

impl TestPaths {
    fn lp(id: Uuid, path: &str) -> LibraryPathData {
        LibraryPathData {
            id: id.to_string(),
            path: path.to_owned(),
            r#type: "mixed".to_owned(),
            monitored: true,
            scan_interval: None,
            last_scan_at: None,
            auto_organize: false,
            auto_import: true,
            write_nfo: false,
            auto_rename: false,
            tv_metadata_source: None,
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for TestPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.0.clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.0.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                let s = id.to_string();
                self.0
                    .iter()
                    .find(|p| p.id == s)
                    .map(|p| (*id, p.path.clone()))
            })
            .collect())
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
    now: DateTime<Utc>,
    paths: Vec<LibraryPathData>,
) -> (AppState, Jobs, Engine) {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, tdb.db()).await.unwrap(), opts);
    let clock: Arc<dyn mydia_core::clock::Clock> = Arc::new(FixedClock::new(now));
    let events = EventBus::new(128);
    let jobs = Jobs::new(tdb.db().clone(), clock.clone());
    let mut builder = ServicesBuilder::default();
    let dir: Arc<dyn LibraryPathDirectory> = Arc::new(TestPaths(paths));
    builder.insert::<dyn LibraryPathDirectory>(dir).unwrap();
    builder.insert::<Jobs>(Arc::new(jobs.clone())).unwrap();
    builder
        .insert::<dyn Authenticator>(Arc::new(TestAuth))
        .unwrap();
    let state = AppState {
        db: tdb.db().clone(),
        config,
        clock,
        events,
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

async fn insert_event(
    db: &Db,
    kind: &str,
    item_id: Uuid,
    metadata: &Value,
    inserted_at: DateTime<Utc>,
) {
    let id = Uuid::new_v4();
    let ts = inserted_at.to_rfc3339();
    let meta = serde_json::to_string(metadata).unwrap().replace('\'', "''");
    execute_all(
        db,
        &[&format!(
            "INSERT INTO events (id, category, type, severity, resource_type, resource_id, metadata, inserted_at) \
             VALUES ('{id}', 'media', '{kind}', 'info', 'media_item', '{item_id}', '{meta}', '{ts}')"
        )],
    )
    .await;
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

async fn insert_loose_file(
    db: &Db,
    item_id: Uuid,
    lp_id: Option<Uuid>,
    rel_path: Option<&str>,
    extra_kind: Option<&str>,
) -> Uuid {
    let file_id = Uuid::new_v4();
    let lp_sql = lp_id.map_or_else(|| "NULL".to_owned(), |id| format!("'{id}'"));
    let rel_sql = rel_path.map_or_else(
        || "NULL".to_owned(),
        |r| format!("'{}'", r.replace('\'', "''")),
    );
    let extra_sql = extra_kind.map_or_else(|| "NULL".to_owned(), |k| format!("'{k}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, extra_kind, inserted_at, updated_at) \
             VALUES ('{file_id}', '{item_id}', {lp_sql}, {rel_sql}, {extra_sql}, '{}', '{}')",
            common::TS,
            common::TS,
        )],
    )
    .await;
    file_id
}

#[tokio::test]
async fn monitoring_repair_restores_disabled_items_skips_reenabled_and_batches() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db();
        let fx = Fixture::new(db);

        let item_a = fx.insert_movie(Item::new("Item A").monitored(true)).await;
        let item_b = fx.insert_movie(Item::new("Item B").monitored(true)).await;
        let item_c = fx.insert_movie(Item::new("Item C").monitored(true)).await;
        let item_d = fx.insert_movie(Item::new("Item D").monitored(true)).await;

        // A: single disable decision via media_item.updated
        insert_event(
            db,
            "media_item.updated",
            item_a,
            &json!({ "reason": "Monitoring disabled" }),
            now - TimeDelta::minutes(30),
        )
        .await;

        // B: older disable, newer re-enable -> must be skipped
        insert_event(
            db,
            "media_item.updated",
            item_b,
            &json!({ "reason": "Monitoring disabled" }),
            now - TimeDelta::minutes(40),
        )
        .await;
        insert_event(
            db,
            "media_item.monitoring_changed",
            item_b,
            &json!({ "monitored": true }),
            now - TimeDelta::minutes(10),
        )
        .await;

        // C: no monitoring decision at all -> must stay monitored

        // D: disabled via monitoring_changed
        insert_event(
            db,
            "media_item.monitoring_changed",
            item_d,
            &json!({ "monitored": false }),
            now - TimeDelta::minutes(20),
        )
        .await;

        let (state, jobs, engine) = make_state(&tdb, now, Vec::new()).await;
        let lib = Library::from_state(&state);

        assert_eq!(
            monitoring_repair::latest_decision(&lib, item_a)
                .await
                .unwrap(),
            Some(Decision::Disable)
        );
        assert_eq!(
            monitoring_repair::latest_decision(&lib, item_b)
                .await
                .unwrap(),
            Some(Decision::Enable)
        );
        assert_eq!(
            monitoring_repair::latest_decision(&lib, item_c)
                .await
                .unwrap(),
            None
        );

        let pending = monitoring_repair::pending_ids(&lib, 10).await.unwrap();
        assert_eq!(pending.len(), 2);
        assert!(pending.contains(&item_a));
        assert!(pending.contains(&item_d));

        // Simulate race: operator re-enables D before repair_one reaches it
        insert_event(
            db,
            "media_item.updated",
            item_d,
            &json!({ "reason": "Monitoring enabled" }),
            now - TimeDelta::minutes(1),
        )
        .await;
        assert_eq!(
            monitoring_repair::repair_one(&lib, item_d).await.unwrap(),
            RepairOneOutcome::Skipped
        );
        let d_row = media_items::Entity::find_by_id(DbUuid(item_d))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d_row.monitored, Some(true));

        // Add another disabled item E so we can verify batch_size=1 + reschedule
        let item_e = fx.insert_movie(Item::new("Item E").monitored(true)).await;
        insert_event(
            db,
            "media_item.monitoring_changed",
            item_e,
            &json!({ "monitored": false }),
            now - TimeDelta::minutes(15),
        )
        .await;

        let mut act_rx = state.events.subscribe::<ActivityCreated>();
        jobs.insert(MONITORING_REPAIR.new_job(json!({ "batch_size": 1 })))
            .await
            .unwrap();
        engine.drain("maintenance").await.unwrap();

        // Exactly one of (item_a, item_e) was repaired, and a follow-up job was scheduled
        let a_mon = media_items::Entity::find_by_id(DbUuid(item_a))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap()
            .monitored;
        let e_mon = media_items::Entity::find_by_id(DbUuid(item_e))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap()
            .monitored;
        assert!(
            (a_mon == Some(false)) ^ (e_mon == Some(false)),
            "exactly one item should be repaired in batch_size=1: a={a_mon:?} e={e_mon:?}"
        );

        let mut acts = Vec::new();
        while let Ok(ev) = act_rx.try_recv() {
            acts.push(ev);
        }
        assert!(
            acts.iter()
                .any(|ev| ev.event.kind == "media_item.monitoring_changed"
                    && ev.event.actor_id.as_deref() == Some("monitoring_repair"))
        );

        let scheduled = jobs
            .history(&HistoryFilter {
                worker: Some(MONITORING_REPAIR.name.to_owned()),
                state: Some(JobState::Scheduled),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 1);

        // C remained untouched
        let c_row = media_items::Entity::find_by_id(DbUuid(item_c))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c_row.monitored, Some(true));

        // Boot enqueue helper never panics and is idempotent under unique constraint
        enqueue_monitoring_repair(&state).await;
    }
}

#[tokio::test]
async fn monitoring_repair_recheck_skips_a_reenable_written_after_selection() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db();
        let fx = Fixture::new(db);
        let item = fx.insert_movie(Item::new("Item").monitored(true)).await;
        insert_event(
            db,
            "media_item.updated",
            item,
            &json!({ "reason": "Monitoring disabled" }),
            now - TimeDelta::minutes(10),
        )
        .await;
        let (state, _jobs, _engine) = make_state(&tdb, now, Vec::new()).await;
        let lib = Library::from_state(&state);
        assert!(
            monitoring_repair::pending_ids(&lib, 10)
                .await
                .unwrap()
                .contains(&item)
        );

        // The operator re-enable lands after `pending_ids` chose the item but
        // before `repair_one` takes its write transaction.
        insert_event(
            db,
            "media_item.updated",
            item,
            &json!({ "reason": "Monitoring enabled" }),
            now - TimeDelta::minutes(1),
        )
        .await;
        let mut rx = state.events.subscribe::<ActivityCreated>();
        assert_eq!(
            monitoring_repair::repair_one(&lib, item).await.unwrap(),
            RepairOneOutcome::Skipped,
            "{backend:?}"
        );
        let row = media_items::Entity::find_by_id(DbUuid(item))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.monitored, Some(true), "{backend:?}");
        assert!(
            rx.try_recv().is_err(),
            "a skipped repair must not record a monitoring_changed event: {backend:?}"
        );
        let decisions = System::new(db.clone(), Arc::new(FixedClock::new(now)))
            .resource_decisions("media_item", &[item], &["media_item.monitoring_changed"])
            .await
            .unwrap();
        assert!(decisions.is_empty(), "{backend:?}");
    }
}

#[tokio::test]
async fn monitoring_repair_rolls_back_the_update_when_the_event_write_fails() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db();
        let fx = Fixture::new(db);
        let item = fx.insert_movie(Item::new("Item").monitored(true)).await;
        insert_event(
            db,
            "media_item.updated",
            item,
            &json!({ "reason": "Monitoring disabled" }),
            now - TimeDelta::minutes(10),
        )
        .await;
        let before = media_items::Entity::find_by_id(DbUuid(item))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(before.monitored, Some(true), "{backend:?}");

        // Fail every insert into `events`; reads (the decision recheck) still
        // succeed, so the update runs and only the event write fails.
        match backend {
            Backend::Sqlite => {
                execute_all(
                    db,
                    &["CREATE TRIGGER events_fail_insert BEFORE INSERT ON events \
                       BEGIN SELECT RAISE(ABORT, 'forced events insert failure'); END"],
                )
                .await;
            }
            Backend::Postgres => {
                execute_all(
                    db,
                    &[
                        "CREATE FUNCTION events_fail_insert() RETURNS trigger AS $$ \
                         BEGIN RAISE EXCEPTION 'forced events insert failure'; END \
                         $$ LANGUAGE plpgsql",
                        "CREATE TRIGGER events_fail_insert BEFORE INSERT ON events \
                         FOR EACH ROW EXECUTE FUNCTION events_fail_insert()",
                    ],
                )
                .await;
            }
        }

        let (state, _jobs, _engine) = make_state(&tdb, now, Vec::new()).await;
        let lib = Library::from_state(&state);
        let error = monitoring_repair::repair_one(&lib, item)
            .await
            .expect_err("the failed event write must fail the repair");
        assert!(
            error.contains("forced events insert failure"),
            "{backend:?}: {error}"
        );

        let after = media_items::Entity::find_by_id(DbUuid(item))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.monitored, Some(true), "{backend:?}");
        assert_eq!(after.updated_at, before.updated_at, "{backend:?}");
        let decisions = System::new(db.clone(), Arc::new(FixedClock::new(now)))
            .resource_decisions(
                "media_item",
                &[item],
                &["media_item.updated", "media_item.monitoring_changed"],
            )
            .await
            .unwrap();
        assert_eq!(decisions.len(), 1, "{backend:?}");
        assert_eq!(decisions[0].kind, "media_item.updated", "{backend:?}");
    }
}

#[tokio::test]
async fn show_file_repair_relinks_demotes_skips_and_paginates() {
    let now = DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db();
        let fx = Fixture::new(db);
        let lp_id = Uuid::new_v4();
        insert_lp_row(db, lp_id, "/media/tv").await;

        let show1 = fx.insert_show(Item::new("MyShow")).await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET metadata_source = 'tmdb', tmdb_id = 4242, year = 2021 WHERE id = '{show1}'"
            )],
        )
        .await;
        let ep1 = fx.insert_episode_with(show1, &Episode::new(1, 1)).await;
        let ep2 = fx.insert_episode_with(show1, &Episode::new(1, 2)).await;
        let ep3 = fx.insert_episode_with(show1, &Episode::new(1, 3)).await;

        // 1. Matches S01E01
        let f_ep1 = insert_loose_file(
            db,
            show1,
            Some(lp_id),
            Some("MyShow/MyShow.S01E01.mkv"),
            None,
        )
        .await;
        // 2. Multi-episode S01E02E03
        let f_multi = insert_loose_file(
            db,
            show1,
            Some(lp_id),
            Some("MyShow/MyShow.S01E02E03.mkv"),
            None,
        )
        .await;
        // 3. Unmatched episode S09E99 -> demoted to import_candidates
        let f_unmatched = insert_loose_file(
            db,
            show1,
            Some(lp_id),
            Some("MyShow/MyShow.S09E99.mkv"),
            None,
        )
        .await;
        // 4. Title mismatch -> not relinked to ep1, demoted instead
        let f_mismatch = insert_loose_file(
            db,
            show1,
            Some(lp_id),
            Some("OtherShow/Completely.Different.Show.S01E01.mkv"),
            None,
        )
        .await;
        // 5. Extra -> untouched
        let f_extra = insert_loose_file(
            db,
            show1,
            Some(lp_id),
            Some("MyShow/trailer.mkv"),
            Some("trailer"),
        )
        .await;
        // 6. Missing relative_path -> skipped, left in place
        let f_missing_rel = insert_loose_file(db, show1, Some(lp_id), None, None).await;

        // Second show to force pagination at batch_size = 1
        let show2 = fx.insert_show(Item::new("SecondShow")).await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET tvdb_id = 7788 WHERE id = '{show2}'"
            )],
        )
        .await;
        let show2_ep = fx.insert_episode_with(show2, &Episode::new(1, 1)).await;
        let f_show2 = insert_loose_file(
            db,
            show2,
            Some(lp_id),
            Some("SecondShow/SecondShow.S01E01.mkv"),
            None,
        )
        .await;

        let (state, jobs, engine) =
            make_state(&tdb, now, vec![TestPaths::lp(lp_id, "/media/tv")]).await;
        let lib = Library::from_state(&state);

        let res = show_file_repair::run_with_batch_size(&lib, 1)
            .await
            .unwrap();
        assert_eq!(res.relinked, 3);
        assert_eq!(res.demoted, 2);
        assert_eq!(res.skipped, 1);
        assert_eq!(res.failed, 0);

        // Verify relinks + media_file_episodes
        let f_ep1_row = media_files::Entity::find_by_id(DbUuid(f_ep1))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(f_ep1_row.media_item_id, None);
        assert_eq!(f_ep1_row.episode_id, Some(DbUuid(ep1)));

        let f_multi_row = media_files::Entity::find_by_id(DbUuid(f_multi))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(f_multi_row.episode_id, Some(DbUuid(ep2)));
        let multi_links = media_file_episodes::Entity::find()
            .filter(media_file_episodes::Column::MediaFileId.eq(DbUuid(f_multi)))
            .all(db.conn())
            .await
            .unwrap();
        let linked_eps: Vec<Uuid> = multi_links.into_iter().map(|l| l.episode_id.0).collect();
        assert!(linked_eps.contains(&ep2));
        assert!(linked_eps.contains(&ep3));

        let f_show2_row = media_files::Entity::find_by_id(DbUuid(f_show2))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(f_show2_row.episode_id, Some(DbUuid(show2_ep)));

        // Verify demoted rows removed from media_files and staged in import_candidates
        assert!(
            media_files::Entity::find_by_id(DbUuid(f_unmatched))
                .one(db.conn())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            media_files::Entity::find_by_id(DbUuid(f_mismatch))
                .one(db.conn())
                .await
                .unwrap()
                .is_none()
        );

        let cands = import_candidates::Entity::find()
            .all(db.conn())
            .await
            .unwrap();
        assert_eq!(cands.len(), 2);
        let cand_unmatched = cands
            .iter()
            .find(|c| c.relative_path == "MyShow/MyShow.S09E99.mkv")
            .unwrap();
        assert_eq!(cand_unmatched.provider_type.as_deref(), Some("tmdb"));
        assert_eq!(cand_unmatched.provider_id.as_deref(), Some("4242"));
        assert_eq!(cand_unmatched.title.as_deref(), Some("MyShow"));
        assert_eq!(cand_unmatched.year, Some(2021));
        let pinfo: Value =
            serde_json::from_str(cand_unmatched.parsed_info.as_deref().unwrap()).unwrap();
        assert_eq!(pinfo["season"], json!(9));
        assert_eq!(pinfo["episodes"], json!([99]));

        // Extra and skipped-missing-rel remained in media_files untouched
        assert!(
            media_files::Entity::find_by_id(DbUuid(f_extra))
                .one(db.conn())
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            media_files::Entity::find_by_id(DbUuid(f_missing_rel))
                .one(db.conn())
                .await
                .unwrap()
                .is_some()
        );

        // Worker run & boot enqueue are clean and idempotent
        enqueue_show_file_repair(&state).await;
        engine.drain("maintenance").await.unwrap();
        let hist = jobs
            .history(&HistoryFilter {
                worker: Some(SHOW_FILE_REPAIR.name.to_owned()),
                state: Some(JobState::Completed),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(hist.len(), 1);
    }
}

#[tokio::test]
async fn media_reclassify_classifies_respects_override_and_triggers_via_api() {
    // Pure CategoryClassifier coverage for TMDB & TVDB metadata signals
    assert_eq!(
        reclassify::classify(
            "movie",
            Some(r#"{"genres":["Animation"],"origin_country":["JP"]}"#)
        ),
        "anime_movie"
    );
    assert_eq!(
        reclassify::classify(
            "movie",
            Some(r#"{"genres":[{"name":"Animation"}],"origin_country":["US"]}"#)
        ),
        "cartoon_movie"
    );
    assert_eq!(
        reclassify::classify("movie", Some(r#"{"genres":["Drama"]}"#)),
        "movie"
    );
    assert_eq!(
        reclassify::classify(
            "tv_show",
            Some(r#"{"genres":["Animation"],"origin_country":["JPN"]}"#)
        ),
        "anime_series"
    );
    assert_eq!(
        reclassify::classify("tv_show", Some(r#"{"genres":["Anime"]}"#)),
        "anime_series"
    );
    assert_eq!(
        reclassify::classify(
            "tv_show",
            Some(r#"{"genres":["Animation"],"original_language":"ja"}"#)
        ),
        "anime_series"
    );
    assert_eq!(
        reclassify::classify(
            "tv_show",
            Some(r#"{"genres":["Animation"],"original_language":"en"}"#)
        ),
        "cartoon_series"
    );
    assert_eq!(
        reclassify::classify("tv_show", Some(r#"{"genres":["Comedy"]}"#)),
        "tv_show"
    );

    let now = DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .to_utc();
    for backend in backends() {
        let tdb = TestDb::migrated(backend).await;
        let db = tdb.db();
        let fx = Fixture::new(db);
        let lp_id = Uuid::new_v4();
        insert_lp_row(db, lp_id, "/media/movies").await;

        let anime_id = fx
            .insert_movie(
                Item::new("Spirited Away")
                    .category("movie")
                    .metadata(json!({ "genres": ["Animation"], "origin_country": ["JP"] })),
            )
            .await;
        let override_id = fx
            .insert_movie(
                Item::new("Custom Override")
                    .category("movie")
                    .metadata(json!({ "genres": ["Animation"], "origin_country": ["US"] })),
            )
            .await;
        execute_all(
            db,
            &[&format!(
                "UPDATE media_items SET category_override = TRUE WHERE id = '{override_id}'"
            )],
        )
        .await;
        let unchanged_id = fx
            .insert_movie(
                Item::new("The Matrix")
                    .category("movie")
                    .metadata(json!({ "genres": ["Action"] })),
            )
            .await;

        for item_id in [anime_id, override_id, unchanged_id] {
            let rel = format!("{item_id}.mkv");
            insert_loose_file(db, item_id, Some(lp_id), Some(&rel), None).await;
        }

        let (state, jobs, engine) =
            make_state(&tdb, now, vec![TestPaths::lp(lp_id, "/media/movies")]).await;
        let mut started_rx = state.events.subscribe::<MediaReclassifyStarted>();
        let mut completed_rx = state.events.subscribe::<MediaReclassifyCompleted>();
        let mut updated_rx = state.events.subscribe::<ItemUpdated>();
        let app = LibraryFeature.routes().with_state(state);

        // Non-admin rejected with 403
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/paths/{lp_id}/reclassify"))
                    .header(header::AUTHORIZATION, "Bearer user")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // Admin enqueues MediaReclassify
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/paths/{lp_id}/reclassify"))
                    .header(header::AUTHORIZATION, "Bearer admin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        let body: Value =
            serde_json::from_slice(&to_bytes(resp.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert!(body.get("job_id").and_then(Value::as_i64).is_some());

        engine.drain("media").await.unwrap();

        let anime_row = media_items::Entity::find_by_id(DbUuid(anime_id))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(anime_row.category.as_deref(), Some("anime_movie"));

        let override_row = media_items::Entity::find_by_id(DbUuid(override_id))
            .one(db.conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(override_row.category.as_deref(), Some("movie"));

        assert_eq!(
            started_rx.try_recv().unwrap().library_path_id,
            lp_id.to_string()
        );
        let done = completed_rx.try_recv().unwrap();
        assert_eq!(done.total, 3);
        assert_eq!(done.updated, 1);
        assert_eq!(done.skipped, 1);
        assert_eq!(done.unchanged, 1);
        assert_eq!(updated_rx.try_recv().unwrap().id, anime_id);

        let hist = jobs
            .history(&HistoryFilter {
                worker: Some(MEDIA_RECLASSIFY.name.to_owned()),
                state: Some(JobState::Completed),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(hist.len(), 1);
    }
}
