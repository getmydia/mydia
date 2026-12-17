//! Jobs/cron registration and behaviour: DefinitionSync, Cardigann health,
//! stats cleanup, MovieSearch/TVShowSearch search-side + grab seam, upgrade
//! hooks, and settings definitions.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::items_after_statements,
    clippy::manual_assert_eq,
    clippy::await_holding_lock,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{Duration, SubsecRound as _, TimeZone as _, Utc};
use common::FakeServer;
use mydia_config::SettingsRegistry;
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature};
use mydia_indexers::configs::ConfigStore;
use mydia_indexers::definitions::{self, Definitions};
use mydia_indexers::entities::{cardigann_definitions, indexer_search_events};
use mydia_indexers::hooks::{DownloadGrab, GrabTarget, UpgradeFinalize};
use mydia_indexers::jobs::{
    self, CARDIGANN_HEALTH_CHECK, DEFINITION_SYNC, INDEXER_STATS_CLEANUP, MOVIE_SEARCH,
    TV_SHOW_SEARCH, UPGRADE_FINALIZE, UPGRADE_SWEEP,
};
use mydia_indexers::model::SearchResult;
use mydia_indexers::service::IndexersService;
use mydia_indexers::{IndexersFeature, stats};
use mydia_jobs::{CronEntry, Job, JobState, UniqueStates, WorkerDef};
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

fn build_state(env: &common::Env, configure: impl FnOnce(&mut ServicesBuilder)) -> AppState {
    let mut services = ServicesBuilder::default();
    configure(&mut services);
    AppState {
        db: env.db.db().clone(),
        events: EventBus::new(16),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    }
}

fn job(worker: &str, args: Value) -> Job {
    let now = Utc::now();
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "default".to_owned(),
        worker: worker.to_owned(),
        args,
        meta: json!({}),
        tags: Vec::new(),
        errors: Vec::new(),
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        inserted_at: now,
        scheduled_at: now,
        attempted_at: None,
        attempted_by: Vec::new(),
        cancelled_at: None,
        completed_at: None,
        discarded_at: None,
    }
}

fn cron_entry<'a>(entries: &'a [CronEntry], worker: &str) -> &'a CronEntry {
    entries
        .iter()
        .find(|entry| entry.worker.name == worker)
        .unwrap_or_else(|| panic!("missing cron entry {worker}"))
}

#[test]
fn cron_entries_and_worker_definitions_match_elixir() {
    let feature = IndexersFeature;
    let cron = feature.cron();
    assert_eq!(cron.len(), 6);
    let tv = cron_entry(&cron, "Mydia.Jobs.TVShowSearch");
    assert_eq!(tv.expr, "*/30 * * * *");
    assert_eq!(tv.args, json!({"mode": "all_monitored"}));
    let movie = cron_entry(&cron, "Mydia.Jobs.MovieSearch");
    assert_eq!(movie.expr, "0 * * * *");
    assert_eq!(movie.args, json!({"mode": "all_monitored"}));
    assert_eq!(
        cron_entry(&cron, "Mydia.Jobs.UpgradeSweep").expr,
        "0 1 * * *"
    );
    assert_eq!(
        cron_entry(&cron, "Mydia.Jobs.DefinitionSync").expr,
        "0 3 * * *"
    );
    assert_eq!(
        cron_entry(&cron, "Mydia.Jobs.CardigannHealthCheck").expr,
        "45 * * * *"
    );
    assert_eq!(
        cron_entry(&cron, "Mydia.Jobs.IndexerStatsCleanup").expr,
        "45 4 * * *"
    );

    let check = |def: &WorkerDef, queue: &str, attempts: i32| {
        assert_eq!(def.queue, queue, "{}", def.name);
        assert_eq!(def.max_attempts, attempts, "{}", def.name);
    };
    check(&DEFINITION_SYNC, "maintenance", 3);
    assert_eq!(
        DEFINITION_SYNC.unique.unwrap().period,
        mydia_jobs::Period::Infinity
    );
    assert_eq!(
        DEFINITION_SYNC.unique.unwrap().states,
        UniqueStates::Incomplete
    );
    check(&CARDIGANN_HEALTH_CHECK, "maintenance", 3);
    check(&INDEXER_STATS_CLEANUP, "maintenance", 3);
    check(&MOVIE_SEARCH, "search", 3);
    assert_eq!(
        MOVIE_SEARCH.unique.unwrap().period,
        mydia_jobs::Period::Seconds(60)
    );
    assert_eq!(
        MOVIE_SEARCH.unique.unwrap().fields,
        &[mydia_jobs::UniqueField::Args]
    );
    check(&TV_SHOW_SEARCH, "search", 3);
    check(&UPGRADE_SWEEP, "search", 3);
    assert_eq!(
        UPGRADE_SWEEP.unique.unwrap().period,
        mydia_jobs::Period::Seconds(3600)
    );
    assert_eq!(
        UPGRADE_SWEEP.unique.unwrap().states,
        UniqueStates::Incomplete
    );
    check(&UPGRADE_FINALIZE, "media", 5);
    assert_eq!(UPGRADE_FINALIZE.unique.unwrap().keys, &["media_file_id"]);
}

#[test]
fn settings_definitions_cover_elixir_keys() {
    let defs = IndexersFeature.settings();
    let by_key: HashMap<_, _> = defs.iter().map(|d| (d.key, d)).collect();
    let engine = by_key["cardigann.engine"];
    assert_eq!(engine.env, &["CARDIGANN_ENGINE"]);
    assert_eq!(engine.default, Some("builtin"));
    assert_eq!(engine.category, "cardigann");
    let url = by_key["flaresolverr.url"];
    assert_eq!(url.env, &["FLARESOLVERR_URL"]);
    assert_eq!(url.category, "general");
    let timeout = by_key["flaresolverr.timeout"];
    assert_eq!(timeout.env, &["FLARESOLVERR_TIMEOUT"]);
    assert_eq!(timeout.default, Some("60000"));
    let max_timeout = by_key["flaresolverr.max_timeout"];
    assert_eq!(max_timeout.default, Some("120000"));
    let concurrent = by_key["flaresolverr.max_concurrent_requests"];
    assert_eq!(concurrent.env, &["FLARESOLVERR_MAX_CONCURRENT_REQUESTS"]);
    assert_eq!(concurrent.default, Some("1"));
    let enabled = by_key["flaresolverr.enabled"];
    assert_eq!(enabled.env, &["FLARESOLVERR_ENABLED"]);
    assert_eq!(enabled.default, Some("false"));
    let sweep_enabled = by_key["upgrades.sweep_enabled"];
    assert_eq!(sweep_enabled.env, &["UPGRADE_SWEEP_ENABLED"]);
    assert_eq!(sweep_enabled.default, Some("true"));
    let sweep_size = by_key["upgrades.sweep_batch_size"];
    assert_eq!(sweep_size.env, &["UPGRADE_SWEEP_BATCH_SIZE"]);
    assert_eq!(sweep_size.default, Some("50"));
    assert_eq!(defs.len(), 8);
}

#[tokio::test]
async fn definition_sync_upserts_and_preserves_membership() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let definition_yaml = r"---
id: synced
name: Synced Indexer
description: Test definition
language: en-US
type: public
encoding: UTF-8
links:
  - https://synced.example/
caps:
  categorymappings:
    - {id: 1, cat: TV/HD}
  modes:
    search: [q]
search:
  paths:
    - path: /
  rows:
    selector: tr
  fields:
    title:
      selector: a
";
        let server = FakeServer::start(FakeServer::handler(move |req| {
            if req.path == "/repos/Prowlarr/Indexers/contents/definitions/v11" {
                let host = req.headers.get("host").cloned().unwrap_or_default();
                FakeServer::json(
                    200,
                    &json!([
                        {"type": "file", "name": "synced.yml", "download_url": format!("http://{host}/raw/synced.yml")},
                        {"type": "dir", "name": "skip", "download_url": "http://example/ignored"}
                    ]),
                )
            } else if req.path == "/raw/synced.yml" {
                FakeServer::text(200, definition_yaml)
            } else {
                FakeServer::text(404, "no")
            }
        }))
        .await;
        let net = mydia_net::Client::direct();
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let stats = definitions::sync_from(&net, env.db.db(), &server.base, None, now)
            .await
            .unwrap();
        assert_eq!(stats.fetched, 1);
        assert_eq!(stats.created, 1);
        assert_eq!(stats.updated, 0);
        assert_eq!(stats.failed, 0);

        let definitions = Definitions::new(env.db.db().clone());
        let model = definitions
            .get_by_indexer_id("synced")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(model.name, "Synced Indexer");
        assert_eq!(model.r#type, "public");
        assert_eq!(model.schema_version, "v11");
        assert!(!model.enabled);
        assert!(!model.in_library);

        // Existing membership/config must survive a later sync.
        let id = model.id;
        let mut active: cardigann_definitions::ActiveModel = model.into();
        active.enabled = Set(true);
        active.in_library = Set(true);
        active.config = Set(Some(json!({"cookie": "abc"}).to_string()));
        active.update(env.db.db().conn()).await.unwrap();

        let stats = definitions::sync_from(&net, env.db.db(), &server.base, None, now)
            .await
            .unwrap();
        assert_eq!(stats.updated, 1);
        let after = cardigann_definitions::Entity::find_by_id(id)
            .one(env.db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert!(after.enabled);
        assert!(after.in_library);
        assert_eq!(after.config.as_deref(), Some("{\"cookie\":\"abc\"}"));
    }
}

#[tokio::test]
async fn definition_sync_job_skips_when_cardigann_disabled() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let state = build_state(&env, |_| {});
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == DEFINITION_SYNC.name)
            .unwrap();
        let outcome = worker
            .perform(&job(DEFINITION_SYNC.name, json!({"limit": 1})))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
    }
}

fn cardigann_test_definition(base: &str) -> String {
    r#"---
id: fakehealth
name: FakeHealth
description: Health check test
language: en-US
type: public
encoding: UTF-8
links:
  - BASE/
caps:
  modes:
    search: [q]
search:
  paths:
    - path: search
      response:
        type: html
  inputs:
    q: "{{ .Keywords }}"
  rows:
    selector: "table tr.row"
  fields:
    title:
      selector: td.title
    download:
      selector: "td.title a"
      attribute: href
"#
    .replace("BASE", base)
}

const HEALTH_HTML: &str = r#"<html><body><table>
<tr class="row"><td class="title"><a href="/dl/1.torrent">The Matrix 1999 1080p</a></td></tr>
</table></body></html>"#;

async fn fake_search_server() -> FakeServer {
    FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HEALTH_HTML)
    }))
    .await
}

#[tokio::test]
async fn cardigann_health_check_job_updates_status() {
    for backend in backends() {
        let server = fake_search_server().await;
        let env = common::test_env(backend, &[("ENABLE_CARDIGANN", "true")], "").await;
        let state = build_state(&env, |_| {});
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let id = Uuid::new_v4();
        cardigann_definitions::ActiveModel {
            id: Set(DbUuid(id)),
            indexer_id: Set("fakehealth".to_owned()),
            name: Set("FakeHealth".to_owned()),
            description: Set(None),
            language: Set(Some("en-US".to_owned())),
            r#type: Set("public".to_owned()),
            encoding: Set(Some("UTF-8".to_owned())),
            links: Set(json!({"default": format!("{}/", server.base)}).to_string()),
            capabilities: Set(json!({}).to_string()),
            definition: Set(cardigann_test_definition(&server.base)),
            schema_version: Set("v11".to_owned()),
            enabled: Set(true),
            config: Set(None),
            last_synced_at: Set(Some(UtcSeconds::new(now))),
            inserted_at: Set(UtcSeconds::new(now)),
            updated_at: Set(UtcSeconds::new(now)),
            health_status: Set(Some("unknown".to_owned())),
            last_health_check_at: Set(None),
            last_successful_query_at: Set(None),
            consecutive_failures: Set(Some(0)),
            flaresolverr_required: Set(Some(false)),
            flaresolverr_enabled: Set(Some(false)),
            active_link: Set(None),
            link_status: Set(None),
            in_library: Set(true),
        }
        .insert(env.db.db().conn())
        .await
        .unwrap();
        let workers = jobs::workers(&state);
        let worker = workers
            .iter()
            .find(|w| w.def().name == CARDIGANN_HEALTH_CHECK.name)
            .unwrap();
        let outcome = worker
            .perform(&job(
                CARDIGANN_HEALTH_CHECK.name,
                json!({"definition_id": id.to_string()}),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        let row = cardigann_definitions::Entity::find_by_id(DbUuid(id))
            .one(env.db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.health_status.as_deref(), Some("healthy"), "{backend:?}");
        assert_eq!(row.consecutive_failures, Some(0));
        assert!(row.last_successful_query_at.is_some());

        let outcome = worker
            .perform(&job(CARDIGANN_HEALTH_CHECK.name, json!({})))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
    }
}

#[tokio::test]
async fn indexer_stats_cleanup_prunes_old_rows() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let state = build_state(&env, |_| {});
        let now = env.clock.now().trunc_subsecs(0);
        let old_time = now - Duration::days(15);
        fn input<'a>(
            id: &'a str,
            outcome: &'a str,
            duration: i64,
            results: i64,
            requests: i32,
        ) -> stats::SearchEventInput<'a> {
            stats::SearchEventInput {
                indexer_id: id,
                indexer_name: "Indexer",
                indexer_type: "prowlarr",
                engine: None,
                kind: "search",
                outcome,
                error_message: None,
                duration_ms: duration,
                network_ms: None,
                http_requests: Some(requests),
                result_count: results,
            }
        }
        stats::record_event(
            env.db.db(),
            stats::SearchEventInput {
                indexer_id: "old",
                indexer_name: "Old",
                indexer_type: "prowlarr",
                engine: None,
                kind: "search",
                outcome: "ok",
                error_message: None,
                duration_ms: 100,
                network_ms: None,
                http_requests: Some(1),
                result_count: 1,
            },
            old_time,
        )
        .await
        .unwrap();
        stats::record_event(env.db.db(), input("new", "ok", 100, 5, 1), now)
            .await
            .unwrap();
        stats::record_event(env.db.db(), input("new", "ok", 300, 15, 1), now)
            .await
            .unwrap();
        stats::record_event(env.db.db(), input("new", "timeout", 200, 0, 1), now)
            .await
            .unwrap();
        stats::record_event(env.db.db(), input("new", "rate_limited", 50, 0, 1), now)
            .await
            .unwrap();
        stats::record_event(env.db.db(), input("new", "skipped_cooldown", 0, 0, 1), now)
            .await
            .unwrap();

        let summaries = stats::summary(env.db.db(), "day", "search", now)
            .await
            .unwrap();
        assert!(!summaries.contains_key("old"));
        let new = &summaries["new"][0];
        assert_eq!(new.attempts, 4);
        assert_eq!(new.successes, 2);
        assert_eq!(new.timeouts, 1);
        assert_eq!(new.rate_limited, 1);
        assert_eq!(new.skipped, 1);
        assert_eq!(new.p50_ms, Some(100));
        assert_eq!(new.p90_ms, Some(300));
        assert_eq!(new.avg_results, Some(10.0));
        assert_eq!(new.requests, 5);

        let failures = stats::recent_failures(env.db.db(), "new", 10)
            .await
            .unwrap();
        assert_eq!(failures.len(), 3);

        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == INDEXER_STATS_CLEANUP.name)
            .unwrap();
        let outcome = worker
            .perform(&job(INDEXER_STATS_CLEANUP.name, json!({})))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        let remaining = indexer_search_events::Entity::find()
            .all(env.db.db().conn())
            .await
            .unwrap();
        assert_eq!(remaining.len(), 5);
        assert!(remaining.iter().all(|r| r.indexer_id == "new"));
    }
}

async fn insert_media_item(db: &mydia_db::Db, id: Uuid, kind: &str, title: &str, monitored: bool) {
    let ts = "2026-01-01T00:00:00Z";
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', 1999, {monitored}, '{ts}', '{ts}')"
        )],
    )
    .await;
}

async fn insert_episode(
    db: &mydia_db::Db,
    id: Uuid,
    media_item_id: Uuid,
    season: i32,
    episode: i32,
    monitored: bool,
) {
    let ts = "2026-01-01T00:00:00Z";
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', {season}, {episode}, {monitored}, '{ts}', '{ts}')"
        )],
    )
    .await;
}

struct RecordingGrab {
    calls: Mutex<Vec<(String, GrabTarget)>>,
}

#[async_trait::async_trait]
impl DownloadGrab for RecordingGrab {
    async fn initiate(&self, result: &SearchResult, target: &GrabTarget) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push((result.title.clone(), target.clone()));
        Ok(())
    }
}

struct RecordingFinalize {
    calls: Mutex<Vec<Uuid>>,
}

#[async_trait::async_trait]
impl UpgradeFinalize for RecordingFinalize {
    async fn finalize(&self, media_file_id: Uuid) -> Result<(), String> {
        self.calls.lock().unwrap().push(media_file_id);
        Ok(())
    }
}

const SEARCH_XML: &str = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>The Matrix 1999 1080p BluRay x264</title>
  <guid>guid-1</guid>
  <enclosure url="http://example.test/dl/1.torrent" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="20"/>
  <torznab:attr name="peers" value="2"/>
</item></channel></rss>"#;

#[tokio::test]
async fn movie_and_tv_search_jobs_search_and_use_the_grab_hook() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, SEARCH_XML)
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        store
            .create_indexer(mydia_indexers::configs::IndexerConfigInput {
                name: Some("Test".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(server.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;

        // Without a DownloadGrab hook the search side runs and the job
        // reports the missing grab API clearly.
        let state = build_state(&env, |_| {});
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        let outcome = worker
            .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
            .await;
        match outcome {
            mydia_jobs::Outcome::Error(message) => {
                assert!(message.contains("DownloadGrab"), "{message}");
            }
            other => panic!("expected DownloadGrab error, got {other:?}"),
        }
        assert!(
            server
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.query_value("q") == Some("The Matrix 1999"))
        );
        let events = indexer_search_events::Entity::find()
            .all(env.db.db().conn())
            .await
            .unwrap();
        assert!(!events.is_empty());
        let sightings =
            mydia_indexers::sightings::list_trackers(env.db.db(), &store, env.clock.now())
                .await
                .unwrap();
        assert!(!sightings.is_empty());

        // With a hook registered the result is passed to it.
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        let outcome = worker
            .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].0, "The Matrix 1999 1080p BluRay x264");
            assert_eq!(calls[0].1.media_item_id, Some(movie_id));
        }

        // TV show with one missing episode: 100% missing prefers a season pack.
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        insert_episode(env.db.db(), Uuid::new_v4(), show_id, 1, 1, true).await;
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        let outcome = worker
            .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0].1.season_number, Some(1));
        }
        assert!(
            server
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|r| r.query_value("q") == Some("Test Show S01"))
        );
    }
}

#[tokio::test]
async fn upgrade_jobs_report_unported_dependencies_and_use_hooks() {
    for backend in backends() {
        let env = common::test_env(backend, &[("UPGRADE_SWEEP_ENABLED", "false")], "").await;
        let state = build_state(&env, |_| {});
        let sweep = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == UPGRADE_SWEEP.name)
            .unwrap();
        assert_eq!(
            sweep.perform(&job(UPGRADE_SWEEP.name, json!({}))).await,
            mydia_jobs::Outcome::Ok
        );

        let env_enabled = common::test_env(backend, &[("UPGRADE_SWEEP_ENABLED", "true")], "").await;
        let state = build_state(&env_enabled, |_| {});
        let sweep = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == UPGRADE_SWEEP.name)
            .unwrap();
        match sweep.perform(&job(UPGRADE_SWEEP.name, json!({}))).await {
            mydia_jobs::Outcome::Error(message) => {
                assert!(message.contains("UpgradeSweep"), "{message}");
            }
            other => panic!("expected unported error, got {other:?}"),
        }

        let file_id = Uuid::new_v4();
        let finalize = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == UPGRADE_FINALIZE.name)
            .unwrap();
        match finalize
            .perform(&job(
                UPGRADE_FINALIZE.name,
                json!({"media_file_id": file_id.to_string()}),
            ))
            .await
        {
            mydia_jobs::Outcome::Error(message) => {
                assert!(message.contains("UpgradeFinalize"), "{message}");
            }
            other => panic!("expected missing hook error, got {other:?}"),
        }

        let hook = Arc::new(RecordingFinalize {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env_enabled, |services| {
            let trait_obj: Arc<dyn UpgradeFinalize> = hook.clone();
            services.insert(trait_obj).unwrap();
        });
        let finalize = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == UPGRADE_FINALIZE.name)
            .unwrap();
        let outcome = finalize
            .perform(&job(
                UPGRADE_FINALIZE.name,
                json!({"media_file_id": file_id.to_string()}),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        assert_eq!(hook.calls.lock().unwrap().as_slice(), &[file_id]);
    }
}

#[tokio::test]
async fn service_search_all_reads_indexer_and_records_stats() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, SEARCH_XML)
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let state = build_state(&env, |services| {
            let service = Arc::new(IndexersService::new(
                env.db.db().clone(),
                env.config.clone(),
                env.clock.clone(),
                EventBus::new(16),
            ));
            services.insert(service).unwrap();
        });
        let service = IndexersService::from_state(&state);
        service
            .create_indexer(mydia_indexers::configs::IndexerConfigInput {
                name: Some("Fake".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(server.base.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let response = service
            .search_all("Matrix", &mydia_indexers::SearchAllOptions::default())
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 1);
        assert_eq!(response.results.len(), 1);
        assert_eq!(
            response.results[0].title,
            "The Matrix 1999 1080p BluRay x264"
        );
        assert!(response.indexer_errors.is_empty());
        assert_eq!(
            server.last_request().path,
            "/api/v2.0/indexers/all/results/torznab/api"
        );

        // A single query guard/cooldown path: second search still works.
        let response = service
            .search_all(
                "Matrix",
                &mydia_indexers::SearchAllOptions {
                    indexer_ids: Some(vec!["does-not-exist".to_owned()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 0);
    }
}

#[tokio::test]
async fn test_unsaved_indexer_probes_without_saving() {
    let server = FakeServer::start(FakeServer::handler(|req| match req.path.as_str() {
        "/api/v1/system/status" => {
            FakeServer::json(200, &json!({"version": "1.2.3", "appName": "Prowlarr"}))
        }
        _ => FakeServer::text(404, "no"),
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let service = IndexersService::new(
        env.db.db().clone(),
        env.config.clone(),
        env.clock.clone(),
        EventBus::new(16),
    );
    let health = service
        .test_unsaved_indexer(mydia_indexers::configs::IndexerConfigInput {
            name: Some("Unsaved".to_owned()),
            kind: Some("prowlarr".to_owned()),
            base_url: Some(server.base.clone()),
            api_key: Some("key".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(health.status, "healthy", "{health:?}");
    assert_eq!(health.details["version"], "1.2.3");
    assert!(service.configs().list_indexers().await.unwrap().is_empty());

    // An invalid config fails validation before any network probe.
    let error = service
        .test_unsaved_indexer(mydia_indexers::configs::IndexerConfigInput::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("name"), "{error}");
}
