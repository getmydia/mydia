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
    clippy::format_push_string,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::{Duration, SubsecRound as _, TimeZone as _, Utc};
use common::FakeServer;
use mydia_config::SettingsRegistry;
use mydia_core::clock::Clock as _;
use mydia_db::harness::{backends, execute_all};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_events::activity::ActivityRecord;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature};
use mydia_indexers::backoff::SearchBackoffs;
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput, TrackerRuleInput};
use mydia_indexers::definitions::{self, Definitions};
use mydia_indexers::entities::{cardigann_definitions, indexer_search_events};
use mydia_indexers::hooks::{
    AutoGrabError, DownloadGrab, FilePreviewError, GrabError, GrabTarget, ReleaseBlacklist,
    TrackerGrabCounts, UpgradeFinalize,
};
use mydia_indexers::jobs::{
    self, CARDIGANN_HEALTH_CHECK, DEFINITION_SYNC, INDEXER_STATS_CLEANUP, MOVIE_SEARCH,
    SearchLimits, TV_SHOW_SEARCH, UPGRADE_FINALIZE, UPGRADE_SWEEP,
};
use mydia_indexers::model::{ManualFilePreview, ManualGrabInput, ManualGrabOutcome, SearchResult};
use mydia_indexers::service::IndexersService;
use mydia_indexers::{IndexersFeature, stats};
use mydia_jobs::{CronEntry, Job, JobState, UniqueStates, WorkerDef};
use mydia_library::hooks::{EpisodeSeasonKey, UpgradeDownloadInfo, UpgradeDownloads};
use mydia_quality::{
    CustomFormatInput, ProfileFormatScore, QualityDirectory, QualityProfileInput,
    QualityProfileView, QualityService, QualityStandards,
};
use mydia_system::hooks::{IndexerCallLabels, IndexerMetricsSource as _};
use sea_orm::{ActiveModelTrait as _, ConnectionTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

fn build_state(env: &common::Env, configure: impl FnOnce(&mut ServicesBuilder)) -> AppState {
    build_state_with(env, |services, _| configure(services)).0
}

fn build_state_with(
    env: &common::Env,
    configure: impl FnOnce(&mut ServicesBuilder, &EventBus),
) -> (AppState, EventBus) {
    let mut services = ServicesBuilder::default();
    let events = EventBus::with_clock(64, env.clock.clone());
    configure(&mut services, &events);
    // Kept when the test provided its own.
    let _ = services.insert(Arc::new(SearchLimits {
        delay: std::time::Duration::ZERO,
        ..SearchLimits::default()
    }));
    let state = AppState {
        db: env.db.db().clone(),
        events: events.clone(),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    (state, events)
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
        &[
            mydia_jobs::UniqueField::Worker,
            mydia_jobs::UniqueField::Args
        ]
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
        // Some files start with a byte order mark, which .NET drops.
        let marked = format!(
            "\u{feff}{}",
            definition_yaml.replace("id: synced", "id: marked")
        );
        let server = FakeServer::start(FakeServer::handler(move |req| {
            if req.path == "/repos/Prowlarr/Indexers/contents/definitions/v11" {
                let host = req.headers.get("host").cloned().unwrap_or_default();
                FakeServer::json(
                    200,
                    &json!([
                        {"type": "file", "name": "marked.yml", "download_url": format!("http://{host}/raw/marked.yml")},
                        {"type": "file", "name": "synced.yml", "download_url": format!("http://{host}/raw/synced.yml")},
                        {"type": "dir", "name": "skip", "download_url": "http://example/ignored"}
                    ]),
                )
            } else if req.path == "/raw/synced.yml" {
                FakeServer::text(200, definition_yaml)
            } else if req.path == "/raw/marked.yml" {
                FakeServer::text(200, &marked)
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
        assert_eq!(stats.fetched, 2);
        assert_eq!(stats.created, 2);
        assert_eq!(stats.updated, 0);
        assert_eq!(stats.failed, 0);

        let definitions = Definitions::new(env.db.db().clone());
        let marked = definitions
            .get_by_indexer_id("marked")
            .await
            .unwrap()
            .unwrap();
        assert!(
            marked.definition.starts_with("---"),
            "the mark is not stored"
        );
        // A row that an older version stored with the mark still loads.
        let old = format!("\u{feff}{}", marked.definition);
        mydia_indexers::cardigann::parse_definition(&old).unwrap();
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
        assert_eq!(stats.updated, 2);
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
        // Cardigann is on by default, and on it fetches definitions from GitHub.
        let env = common::test_env(backend, &[("ENABLE_CARDIGANN", "false")], "").await;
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
    insert_media_item_year(db, id, kind, title, 1999, monitored).await;
}

async fn insert_media_item_year(
    db: &mydia_db::Db,
    id: Uuid,
    kind: &str,
    title: &str,
    year: i32,
    monitored: bool,
) {
    let ts = "2026-01-01T00:00:00Z";
    execute_all(
        db,
        &[&format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', '{title}', {year}, {monitored}, '{ts}', '{ts}')"
        )],
    )
    .await;
}

async fn set_movie_availability(db: &mydia_db::Db, id: Uuid, metadata: &str, level: Option<&str>) {
    let level = level.map_or_else(|| "NULL".to_owned(), |l| format!("'{l}'"));
    execute_all(
        db,
        &[&format!(
            "UPDATE media_items SET metadata = '{metadata}', minimum_availability = {level} WHERE id = '{id}'"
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
    insert_episode_with_air_date(
        db,
        id,
        media_item_id,
        season,
        episode,
        monitored,
        Some("2025-01-01"),
    )
    .await;
}

async fn insert_episode_with_air_date(
    db: &mydia_db::Db,
    id: Uuid,
    media_item_id: Uuid,
    season: i32,
    episode: i32,
    monitored: bool,
    air_date: Option<&str>,
) {
    let ts = "2026-01-01T00:00:00Z";
    let air_date = air_date.map_or_else(|| "NULL".to_owned(), |date| format!("'{date}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, monitored, air_date, inserted_at, updated_at) \
             VALUES ('{id}', '{media_item_id}', {season}, {episode}, {monitored}, {air_date}, '{ts}', '{ts}')"
        )],
    )
    .await;
}

struct RecordingGrab {
    calls: Mutex<Vec<(String, GrabTarget)>>,
}

#[async_trait::async_trait]
impl DownloadGrab for RecordingGrab {
    async fn initiate(
        &self,
        result: &SearchResult,
        target: &GrabTarget,
    ) -> Result<(), AutoGrabError> {
        self.calls
            .lock()
            .unwrap()
            .push((result.title.clone(), target.clone()));
        Ok(())
    }

    async fn initiate_manual(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError> {
        Err(GrabError::Internal(
            "automatic search tests never grab manually".to_owned(),
        ))
    }

    async fn file_choice_available(&self) -> bool {
        false
    }

    async fn preview_files(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        Err(FilePreviewError::Unsupported)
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

const SEASON_XML: &str = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>Test Show S01 1080p WEB-DL x264</title>
  <guid>guid-season-1</guid>
  <enclosure url="http://example.test/dl/season.torrent" length="1000"/>
  <torznab:attr name="category" value="5040"/>
  <torznab:attr name="seeders" value="20"/>
  <torznab:attr name="peers" value="2"/>
</item></channel></rss>"#;

#[tokio::test]
async fn movie_and_tv_search_jobs_search_and_use_the_grab_hook() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            if req
                .query_value("q")
                .is_some_and(|query| query.starts_with("Test Show"))
            {
                common::xml_response(200, SEASON_XML)
            } else {
                common::xml_response(200, SEARCH_XML)
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        store
            .create_indexer(IndexerConfigInput {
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

        // Without a registered DownloadGrab hook the job reports the wiring
        // error clearly.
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
        let sightings = mydia_indexers::sightings::list_trackers(
            env.db.db(),
            &store,
            env.clock.now(),
            &HashMap::new(),
        )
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
async fn upgrade_jobs_honour_the_sweep_switch_and_call_the_finalize_hook() {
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

        // Enabled with an empty library: nothing eligible, a clean Ok rather
        // than the old nightly error.
        let env_enabled = common::test_env(backend, &[("UPGRADE_SWEEP_ENABLED", "true")], "").await;
        let state = build_state(&env_enabled, |_| {});
        let sweep = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == UPGRADE_SWEEP.name)
            .unwrap();
        assert_eq!(
            sweep.perform(&job(UPGRADE_SWEEP.name, json!({}))).await,
            mydia_jobs::Outcome::Ok
        );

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
            .create_indexer(IndexerConfigInput {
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

        // The one search that ran is counted, on the shared recorder.
        let shared = state.services.get::<IndexersService>().unwrap();
        let calls = shared.indexer_calls();
        let labels = IndexerCallLabels {
            engine: "none".to_owned(),
            indexer_name: "Fake".to_owned(),
            kind: "search".to_owned(),
        };
        assert_eq!(
            calls.totals,
            BTreeMap::from([((labels.clone(), "ok".to_owned()), 1)])
        );
        assert_eq!(calls.durations.len(), 1);
        assert_eq!(calls.durations[&labels].count, 1);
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
        .test_unsaved_indexer(IndexerConfigInput {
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
        .test_unsaved_indexer(IndexerConfigInput::default())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("name"), "{error}");
}

// ---- Search selection pipeline integration tests ----

fn standards(preferred: &[&str]) -> QualityStandards {
    QualityStandards {
        preferred_resolutions: Some(preferred.iter().map(|s| (*s).to_owned()).collect()),
        ..QualityStandards::default()
    }
}

async fn create_profile(
    service: &QualityService,
    name: &str,
    standards: QualityStandards,
    grab_delay_hours: i32,
    upgrade_until_score: i32,
) -> QualityProfileView {
    service
        .create_profile(QualityProfileInput {
            name: name.to_owned(),
            description: None,
            upgrades_allowed: Some(true),
            upgrade_until_score: Some(upgrade_until_score),
            min_upgrade_margin: Some(5),
            grab_delay_hours: Some(grab_delay_hours),
            quality_standards: standards,
        })
        .await
        .unwrap()
}

async fn assign_profile(db: &mydia_db::Db, item_id: Uuid, profile_id: Uuid) {
    execute_all(
        db,
        &[&format!(
            "UPDATE media_items SET quality_profile_id = '{profile_id}' WHERE id = '{item_id}'"
        )],
    )
    .await;
}

async fn create_jackett(env: &common::Env, base_url: &str) {
    ConfigStore::new(env.db.db().clone(), env.config.clone())
        .create_indexer(IndexerConfigInput {
            name: Some("Test".to_owned()),
            kind: Some("jackett".to_owned()),
            base_url: Some(base_url.to_owned()),
            api_key: Some("key".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
}

/// A Torznab feed for `(title, guid, seeders, pub_date)` items.
fn torznab_xml(items: &[(&str, &str, i64, Option<&str>)]) -> String {
    let mut body = String::from(
        r#"<?xml version="1.0"?><rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>"#,
    );
    for (title, guid, seeders, published) in items {
        body.push_str("<item>");
        body.push_str(&format!("<title>{title}</title>"));
        body.push_str(&format!("<guid>{guid}</guid>"));
        body.push_str(&format!(
            r#"<enclosure url="http://example.test/{guid}.torrent" length="1000"/>"#
        ));
        if let Some(published) = published {
            body.push_str(&format!("<pubDate>{published}</pubDate>"));
        }
        body.push_str(r#"<torznab:attr name="category" value="2040"/>"#);
        body.push_str(&format!(
            r#"<torznab:attr name="seeders" value="{seeders}"/>"#
        ));
        body.push_str(r#"<torznab:attr name="peers" value="2"/>"#);
        body.push_str("</item>");
    }
    body.push_str("</channel></rss>");
    body
}

struct RecordingBlacklist {
    banned_guids: Vec<String>,
    seen: Mutex<Vec<usize>>,
}

#[async_trait::async_trait]
impl ReleaseBlacklist for RecordingBlacklist {
    async fn reject(&self, results: Vec<SearchResult>) -> Result<Vec<SearchResult>, String> {
        self.seen.lock().unwrap().push(results.len());
        Ok(results
            .into_iter()
            .filter(|result| {
                !result
                    .guid
                    .as_deref()
                    .is_some_and(|guid| self.banned_guids.iter().any(|banned| banned == guid))
            })
            .collect())
    }
}

/// Answers the releases named in `failures` with their error and grabs the
/// rest.
#[derive(Default)]
struct FailingGrab {
    failures: Vec<(&'static str, AutoGrabError)>,
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl DownloadGrab for FailingGrab {
    async fn initiate(
        &self,
        result: &SearchResult,
        _target: &GrabTarget,
    ) -> Result<(), AutoGrabError> {
        self.calls.lock().unwrap().push(result.title.clone());
        self.failures
            .iter()
            .find(|(title, _)| result.title == *title)
            .map_or(Ok(()), |(_, error)| Err(error.clone()))
    }

    async fn initiate_manual(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualGrabOutcome, GrabError> {
        Err(GrabError::Internal("never grabbed manually".to_owned()))
    }

    async fn file_choice_available(&self) -> bool {
        false
    }

    async fn preview_files(
        &self,
        _request: &ManualGrabInput,
    ) -> Result<ManualFilePreview, FilePreviewError> {
        Err(FilePreviewError::Unsupported)
    }
}

fn drain_activity(
    rx: &mut tokio::sync::broadcast::Receiver<ActivityRecord>,
) -> Vec<ActivityRecord> {
    let mut out = Vec::new();
    while let Ok(record) = rx.try_recv() {
        out.push(record);
    }
    out
}

#[tokio::test]
async fn automatic_search_ranks_profile_limits_identity_and_shares_the_tv_path() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let query = req.query_value("q").unwrap_or("");
            if query.starts_with("Test Show") {
                common::xml_response(
                    200,
                    torznab_xml(&[
                        ("Test Show S01E01 720p WEB-DL x264", "tv-720", 900, None),
                        ("Test Show S02 1080p WEB-DL x264", "tv-s02", 800, None),
                        ("Other Show S01 1080p WEB-DL x264", "tv-decoy", 1000, None),
                        ("Test Show S01 1080p WEB-DL x264", "tv-pack", 20, None),
                    ]),
                )
            } else {
                common::xml_response(
                    200,
                    torznab_xml(&[
                        ("The Matrix 1999 720p WEB-DL x264", "movie-720", 900, None),
                        (
                            "Matrix Reloaded 1999 1080p WEB-DL x264",
                            "movie-decoy",
                            800,
                            None,
                        ),
                        ("The Matrix 1999 1080p WEB-DL x264", "movie-good", 20, None),
                    ]),
                )
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;

        let quality = QualityService::new(
            env.db.db().clone(),
            env.config.clone(),
            EventBus::new(16),
            env.clock.clone(),
        );
        let mut profile_standards = standards(&["1080p"]);
        profile_standards.min_resolution = Some("1080p".to_owned());
        let profile = create_profile(&quality, "Test 1080p", profile_standards, 0, 85).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;
        assign_profile(env.db.db(), movie_id, profile.id).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        assign_profile(env.db.db(), show_id, profile.id).await;
        insert_episode(env.db.db(), Uuid::new_v4(), show_id, 1, 1, true).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            services
                .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
                .unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();

        let movie_worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            movie_worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let tv_worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            tv_worker
                .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );

        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0].0, "The Matrix 1999 1080p WEB-DL x264");
        assert_eq!(calls[0].1.media_item_id, Some(movie_id));
        assert_eq!(calls[1].0, "Test Show S01 1080p WEB-DL x264");
        assert_eq!(calls[1].1.media_item_id, Some(show_id));
        assert_eq!(calls[1].1.season_number, Some(1));
        drop(calls);

        let records = drain_activity(&mut activity);
        let completed: Vec<_> = records
            .iter()
            .filter(|record| record.kind == "search.completed")
            .collect();
        assert_eq!(completed.len(), 2, "{records:?}");
        let movie_event = completed
            .iter()
            .find(|record| record.resource_id == Some(movie_id))
            .unwrap();
        assert_eq!(movie_event.resource_type.as_deref(), Some("media_item"));
        assert_eq!(movie_event.actor_id.as_deref(), Some("movie_search"));
        assert_eq!(movie_event.metadata["query"], "The Matrix 1999");
        assert_eq!(
            movie_event.metadata["selected_release"],
            "The Matrix 1999 1080p WEB-DL x264"
        );
        assert_eq!(movie_event.metadata["audio_preference_source"], "server");
        assert!(movie_event.metadata["breakdown"]["quality"].is_number());
        assert!(movie_event.metadata["breakdown"]["limit_violation"].is_null());

        let tv_event = completed
            .iter()
            .find(|record| record.resource_id == Some(show_id))
            .unwrap();
        assert_eq!(tv_event.actor_id.as_deref(), Some("tv_show_search"));
        assert_eq!(tv_event.metadata["season_number"], 1);
        assert_eq!(tv_event.metadata["search_type"], "season_pack");
        assert_eq!(
            tv_event.metadata["selected_release"],
            "Test Show S01 1080p WEB-DL x264"
        );
        assert_eq!(tv_event.metadata["all_results"]["total_results"], 2);
    }
}

#[tokio::test]
async fn automatic_search_filters_blacklist_and_emits_download_failed_on_grab_error() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[
                    (
                        "The Matrix 1999 1080p BluRay x264",
                        "blacklisted",
                        900,
                        None,
                    ),
                    ("The Matrix 1999 1080p WEB-DL x264", "good-second", 10, None),
                ]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;

        let blacklist = Arc::new(RecordingBlacklist {
            banned_guids: vec!["blacklisted".to_owned()],
            seen: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            let hook: Arc<dyn ReleaseBlacklist> = blacklist.clone();
            services.insert(hook).unwrap();
            let hook: Arc<dyn DownloadGrab> = Arc::new(FailingGrab {
                failures: vec![(
                    "The Matrix 1999 1080p WEB-DL x264",
                    AutoGrabError::Unavailable("no_clients_configured".to_owned()),
                )],
                ..FailingGrab::default()
            });
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        let outcome = worker
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({"mode": "specific", "media_item_id": movie_id}),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        assert_eq!(blacklist.seen.lock().unwrap().as_slice(), &[2]);
        // A grab failure is a completed job outcome, records no backoff, and
        // emits download.failed with the selected (post-blacklist) release.
        let backoffs = SearchBackoffs::new(env.db.db().clone());
        assert!(
            backoffs
                .get("movie", movie_id, None)
                .await
                .unwrap()
                .is_none()
        );

        let records = drain_activity(&mut activity);
        assert!(
            records
                .iter()
                .any(|record| record.kind == "search.completed"
                    && record.metadata["selected_release"] == "The Matrix 1999 1080p WEB-DL x264"),
            "{records:?}"
        );
        let failed = records
            .iter()
            .find(|record| record.kind == "download.failed")
            .unwrap();
        assert_eq!(failed.category, "downloads");
        assert_eq!(failed.severity.as_str(), "error");
        assert_eq!(
            failed.metadata["error_reason"],
            "No download clients configured"
        );
        assert_eq!(
            failed.metadata["error_message"],
            "No download clients configured"
        );
        assert_eq!(
            failed.metadata["selected_release"],
            "The Matrix 1999 1080p WEB-DL x264"
        );
    }
}

const HARBOR_BLURAY: &str = "Glass Harbor 2021 1080p BluRay x264";
const HARBOR_720: &str = "Glass Harbor 2021 720p BluRay x264";

/// One hourly sweep over a movie with four releases, of which `HARBOR_BLURAY`
/// then `HARBOR_720` rank best, against a client answering with `failures`.
async fn sweep_with_failures(
    backend: mydia_db::Backend,
    failures: Vec<(&'static str, AutoGrabError)>,
) -> (
    Vec<String>,
    Vec<ActivityRecord>,
    Option<(i32, Option<String>)>,
) {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(
            200,
            torznab_xml(&[
                (HARBOR_BLURAY, "first", 900, None),
                (HARBOR_720, "second", 800, None),
                ("Glass Harbor 2021 1080p WEB-DL x264", "third", 700, None),
                ("Glass Harbor 2021 720p WEB-DL x264", "fourth", 600, None),
            ]),
        )
    }))
    .await;
    let env = common::test_env(backend, &[], "").await;
    create_jackett(&env, &server.base).await;
    let movie_id = Uuid::new_v4();
    insert_media_item_year(env.db.db(), movie_id, "movie", "Glass Harbor", 2021, true).await;
    let grab = Arc::new(FailingGrab {
        failures,
        ..FailingGrab::default()
    });
    let (state, events) = build_state_with(&env, |services, _| {
        let hook: Arc<dyn DownloadGrab> = grab.clone();
        services.insert(hook).unwrap();
    });
    let mut activity = events.subscribe::<ActivityRecord>();
    let worker = jobs::workers(&state)
        .into_iter()
        .find(|w| w.def().name == MOVIE_SEARCH.name)
        .unwrap();
    let outcome = worker
        .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
        .await;
    assert_eq!(outcome, mydia_jobs::Outcome::Ok);
    let backoff = SearchBackoffs::new(env.db.db().clone())
        .get("movie", movie_id, None)
        .await
        .unwrap()
        .map(|row| (row.failure_count, row.last_failure_reason));
    let calls = grab.calls.lock().unwrap().clone();
    (calls, drain_activity(&mut activity), backoff)
}

fn failed_releases(records: &[ActivityRecord]) -> Vec<&str> {
    records
        .iter()
        .filter(|record| record.kind == "download.failed")
        .filter_map(|record| record.metadata["selected_release"].as_str())
        .collect()
}

#[tokio::test]
async fn a_release_that_cannot_be_grabbed_gives_way_to_the_next() {
    for backend in backends() {
        let dead = AutoGrabError::Release("client_error: No metadata: timed out".to_owned());
        let (calls, records, backoff) =
            sweep_with_failures(backend, vec![(HARBOR_BLURAY, dead)]).await;
        assert_eq!(calls, [HARBOR_BLURAY, HARBOR_720], "{backend:?}");
        assert_eq!(failed_releases(&records), [HARBOR_BLURAY]);
        assert_eq!(backoff, None);
    }
}

#[tokio::test]
async fn a_search_whose_releases_all_fail_stops_after_three_and_backs_off() {
    for backend in backends() {
        let dead = || AutoGrabError::Release("only_extras".to_owned());
        let (calls, records, backoff) = sweep_with_failures(
            backend,
            vec![
                (HARBOR_BLURAY, dead()),
                (HARBOR_720, dead()),
                ("Glass Harbor 2021 1080p WEB-DL x264", dead()),
                ("Glass Harbor 2021 720p WEB-DL x264", dead()),
            ],
        )
        .await;
        assert_eq!(calls.len(), 3, "{backend:?}: {calls:?}");
        assert_eq!(failed_releases(&records).len(), 3);
        assert_eq!(backoff, Some((1, Some("grab_failed".to_owned()))));
        assert!(
            !records
                .iter()
                .any(|record| record.kind == "search.filtered_out"),
            "{records:?}"
        );
    }
}

#[tokio::test]
async fn a_download_under_way_is_not_reported_as_a_failure() {
    for backend in backends() {
        let tracked = AutoGrabError::NotNeeded("already_tracked".to_owned());
        let (calls, records, backoff) =
            sweep_with_failures(backend, vec![(HARBOR_BLURAY, tracked)]).await;
        assert_eq!(calls, [HARBOR_BLURAY], "{backend:?}");
        assert!(failed_releases(&records).is_empty(), "{records:?}");
        assert_eq!(backoff, None);
    }
}

#[tokio::test]
async fn a_release_in_use_for_another_title_gives_way_without_a_failure() {
    for backend in backends() {
        let in_use = || AutoGrabError::InUse("downloading_for_another_title".to_owned());
        let (calls, records, backoff) =
            sweep_with_failures(backend, vec![(HARBOR_BLURAY, in_use())]).await;
        assert_eq!(calls, [HARBOR_BLURAY, HARBOR_720], "{backend:?}");
        assert!(failed_releases(&records).is_empty(), "{records:?}");
        assert_eq!(backoff, None);

        let (calls, records, backoff) = sweep_with_failures(
            backend,
            vec![
                (HARBOR_BLURAY, in_use()),
                (HARBOR_720, in_use()),
                ("Glass Harbor 2021 1080p WEB-DL x264", in_use()),
                ("Glass Harbor 2021 720p WEB-DL x264", in_use()),
            ],
        )
        .await;
        assert_eq!(calls.len(), 3, "{backend:?}: {calls:?}");
        assert!(failed_releases(&records).is_empty(), "{records:?}");
        assert_eq!(backoff, None);
    }
}

#[tokio::test]
async fn a_client_that_is_down_costs_the_movie_nothing() {
    for backend in backends() {
        let down = AutoGrabError::Unavailable("client_error: Connection failed: VPN".to_owned());
        let (calls, records, backoff) =
            sweep_with_failures(backend, vec![(HARBOR_BLURAY, down)]).await;
        assert_eq!(calls, [HARBOR_BLURAY], "{backend:?}");
        assert_eq!(failed_releases(&records), [HARBOR_BLURAY]);
        assert_eq!(backoff, None);
    }
}

#[tokio::test]
async fn automatic_search_holds_fresh_release_for_grab_delay_and_schedules_recheck() {
    for backend in backends() {
        // The harness clock is 2026-01-01 12:00 UTC; this publication is 1h old.
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[(
                    "Glass.Harbor.2031.1080p.WEB-DL.x264",
                    "fresh",
                    40,
                    Some("2026-01-01T11:00:00Z"),
                )]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let quality = QualityService::new(
            env.db.db().clone(),
            env.config.clone(),
            EventBus::new(16),
            env.clock.clone(),
        );
        let profile =
            create_profile(&quality, "Delayed 1080p", standards(&["1080p"]), 24, 100).await;
        let movie_id = Uuid::new_v4();
        insert_media_item_year(env.db.db(), movie_id, "movie", "Glass Harbor", 2031, true).await;
        assign_profile(env.db.db(), movie_id, profile.id).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            services
                .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
                .unwrap();
            services
                .insert(Arc::new(mydia_jobs::Jobs::new(
                    env.db.db().clone(),
                    env.clock.clone(),
                )))
                .unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        let outcome = worker
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({"mode": "specific", "media_item_id": movie_id}),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        assert!(grab.calls.lock().unwrap().is_empty());

        // The re-check is scheduled just after the delay ends.
        let backend_orm = env.db.db().conn().get_database_backend();
        let rows = env
            .db
            .db()
            .conn()
            .query_all_raw(sea_orm::Statement::from_string(
                backend_orm,
                "SELECT worker, CAST(args AS TEXT) AS args, CAST(state AS TEXT) AS state, scheduled_at FROM oban_jobs".to_owned(),
            ))
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let worker_name: String = rows[0].try_get("", "worker").unwrap();
        let args: String = rows[0].try_get("", "args").unwrap();
        let state_text: String = rows[0].try_get("", "state").unwrap();
        assert_eq!(worker_name, MOVIE_SEARCH.name);
        let args_json: Value = serde_json::from_str(&args).unwrap();
        assert_eq!(
            args_json,
            json!({"mode": "specific", "media_item_id": movie_id, "recheck": true})
        );
        assert_eq!(state_text, "scheduled");

        let records = drain_activity(&mut activity);
        let deferred = records
            .iter()
            .find(|record| record.kind == "search.deferred")
            .unwrap();
        assert_eq!(
            deferred.metadata["selected_release"],
            "Glass.Harbor.2031.1080p.WEB-DL.x264"
        );
        assert!(deferred.metadata["grab_after"].as_str().is_some());
        assert!(
            records
                .iter()
                .all(|record| record.kind != "search.completed")
        );

        // A user-started search bypasses the delay and grabs immediately.
        let outcome = worker
            .perform(&job(
                MOVIE_SEARCH.name,
                json!({
                    "mode": "specific",
                    "media_item_id": movie_id,
                    "bypass_delay": true,
                }),
            ))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Glass.Harbor.2031.1080p.WEB-DL.x264");
    }
}

#[tokio::test]
async fn automatic_search_applies_custom_format_rejection_and_audio_policy() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[
                    ("Film 2026 CAM 1080p x264", "cam", 900, None),
                    ("Film 2026 1080p WEB-DL FRENCH x264", "french", 30, None),
                    ("Film 2026 1080p WEB-DL ENGLISH x264", "english", 500, None),
                ]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[("DOWNLOAD_AUDIO_LANGUAGE", "fr")], "").await;
        create_jackett(&env, &server.base).await;
        let quality = QualityService::new(
            env.db.db().clone(),
            env.config.clone(),
            EventBus::new(16),
            env.clock.clone(),
        );
        let profile = create_profile(&quality, "Audio 1080p", standards(&["1080p"]), 0, 85).await;
        quality
            .create_custom_format(CustomFormatInput {
                name: "CAM Reject".to_owned(),
                slug: Some("cam-reject".to_owned()),
                description: None,
                patterns: vec![r"\bCAM\b".to_owned()],
            })
            .await
            .unwrap();
        quality
            .set_profile_scores(
                profile.id,
                vec![ProfileFormatScore {
                    format_slug: "cam-reject".to_owned(),
                    score: 0,
                    reject: true,
                }],
            )
            .await
            .unwrap();
        let movie_id = Uuid::new_v4();
        insert_media_item_year(env.db.db(), movie_id, "movie", "Film", 2026, true).await;
        assign_profile(env.db.db(), movie_id, profile.id).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            services
                .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
                .unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "Film 2026 1080p WEB-DL FRENCH x264");
        drop(calls);
        let records = drain_activity(&mut activity);
        let completed = records
            .iter()
            .find(|record| record.kind == "search.completed")
            .unwrap();
        assert_eq!(completed.metadata["audio_preference"][0], "fr");
        assert_eq!(completed.metadata["audio_preference_source"], "server");
    }
}

#[tokio::test]
async fn automatic_search_emits_filtered_out_event_and_all_filtered_backoff() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("The Matrix 1999 720p WEB-DL x264", "too-low", 900, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let quality = QualityService::new(
            env.db.db().clone(),
            env.config.clone(),
            EventBus::new(16),
            env.clock.clone(),
        );
        let mut profile_standards = standards(&["1080p"]);
        profile_standards.min_resolution = Some("1080p".to_owned());
        let profile = create_profile(&quality, "Min 1080p", profile_standards, 0, 85).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;
        assign_profile(env.db.db(), movie_id, profile.id).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            services
                .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
                .unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(grab.calls.lock().unwrap().is_empty());

        let records = drain_activity(&mut activity);
        let filtered = records
            .iter()
            .find(|record| record.kind == "search.filtered_out")
            .unwrap();
        assert_eq!(filtered.severity.as_str(), "warning");
        assert_eq!(filtered.metadata["results_count"], 1);
        assert_eq!(
            filtered.metadata["filter_stats"]["rejection_counts"]["resolution_below_minimum"],
            1
        );
        let backoff = SearchBackoffs::new(env.db.db().clone())
            .get("movie", movie_id, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(backoff.last_failure_reason.as_deref(), Some("all_filtered"));
        assert_eq!(backoff.failure_count, 1);
        assert!(
            records
                .iter()
                .any(|record| record.kind == "search.backoff_applied"
                    && record.metadata["reason"] == "all_filtered"),
            "{records:?}"
        );
    }
}

#[tokio::test]
async fn automatic_search_applies_min_seeders_setting_and_emits_no_results() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("The Matrix 1999 1080p WEB-DL x264", "low-seeders", 20, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[("AUTO_SEARCH_MIN_SEEDERS", "500")], "").await;
        create_jackett(&env, &server.base).await;
        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(grab.calls.lock().unwrap().is_empty());
        let records = drain_activity(&mut activity);
        let no_results = records
            .iter()
            .find(|record| record.kind == "search.no_results")
            .unwrap();
        assert_eq!(no_results.metadata["query"], "The Matrix 1999");
        assert_eq!(no_results.metadata["indexers_searched"], 1);
        let backoff = SearchBackoffs::new(env.db.db().clone())
            .get("movie", movie_id, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(backoff.last_failure_reason.as_deref(), Some("no_results"));
        assert_eq!(backoff.failure_count, 1);
    }
}

#[tokio::test]
async fn movie_search_respects_minimum_availability_and_records_skipped_unavailable() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Glass Harbor 2031 1080p WEB-DL x264", "glass", 50, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let quality = QualityService::new(
            env.db.db().clone(),
            env.config.clone(),
            EventBus::new(16),
            env.clock.clone(),
        );
        let profile = create_profile(&quality, "Any 1080p", standards(&["1080p"]), 0, 100).await;
        let movie_id = Uuid::new_v4();
        insert_media_item_year(env.db.db(), movie_id, "movie", "Glass Harbor", 2031, true).await;
        assign_profile(env.db.db(), movie_id, profile.id).await;
        set_movie_availability(
            env.db.db(),
            movie_id,
            r#"{"release_date":"2031-03-01"}"#,
            None,
        )
        .await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            services
                .insert::<dyn QualityDirectory>(Arc::new(quality.clone()))
                .unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();

        // The automatic sweep skips an unavailable movie without searching.
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(grab.calls.lock().unwrap().is_empty());
        assert!(
            drain_activity(&mut activity)
                .iter()
                .all(|record| record.kind != "search.skipped_unavailable")
        );

        // A specific search waits and records why, with the default
        // "released" level's theatrical-plus-90-days date.
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert!(grab.calls.lock().unwrap().is_empty());
        let records = drain_activity(&mut activity);
        let skipped: Vec<_> = records
            .iter()
            .filter(|record| record.kind == "search.skipped_unavailable")
            .collect();
        assert_eq!(skipped.len(), 1, "{records:?}");
        let event = skipped[0];
        assert_eq!(event.category, "search");
        assert_eq!(event.actor_type.as_deref(), Some("job"));
        assert_eq!(event.actor_id.as_deref(), Some("movie_search"));
        assert_eq!(event.resource_type.as_deref(), Some("media_item"));
        assert_eq!(event.resource_id, Some(movie_id));
        assert_eq!(event.metadata["title"], json!("Glass Harbor"));
        assert_eq!(event.metadata["media_type"], json!("movie"));
        assert_eq!(event.metadata["level"], json!("released"));
        assert_eq!(event.metadata["eligible_on"], json!("2031-05-30"));

        // The movie's own level overrides the global setting.
        set_movie_availability(
            env.db.db(),
            movie_id,
            r#"{"release_date":"2031-03-01"}"#,
            Some("in_cinemas"),
        )
        .await;
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id, "recheck": true}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let records = drain_activity(&mut activity);
        let event = records
            .iter()
            .find(|record| record.kind == "search.skipped_unavailable")
            .unwrap();
        assert_eq!(event.metadata["level"], json!("in_cinemas"));
        assert_eq!(event.metadata["eligible_on"], json!("2031-03-01"));

        // A user search (ignore_availability) bypasses the gate.
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({
                        "mode": "specific",
                        "media_item_id": movie_id,
                        "ignore_availability": true,
                    }),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].0, "Glass Harbor 2031 1080p WEB-DL x264");
        drop(calls);
        let records = drain_activity(&mut activity);
        assert!(
            records
                .iter()
                .any(|record| record.kind == "search.completed")
        );
        assert!(
            records
                .iter()
                .all(|record| record.kind != "search.skipped_unavailable")
        );

        // "announced" never waits, so the automatic sweep includes it.
        set_movie_availability(
            env.db.db(),
            movie_id,
            r#"{"release_date":"2031-03-01"}"#,
            Some("announced"),
        )
        .await;
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert_eq!(grab.calls.lock().unwrap().len(), 2);
    }
}

const CARDIGANN_FILTER_HTML: &str = r#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/1">Matrix 1999 1080p BluRay x264-GRP</a></td>
  <td class="dl"><a href="/download/1.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">42</td>
</tr>
<tr class="row">
  <td class="cat">unmapped</td>
  <td class="title"><a href="/details/2">Matrix 1999 720p WEB-DL x264-GRP</a></td>
  <td class="dl"><a href="/download/2.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">50</td>
</tr>
<tr class="row">
  <td class="cat">20</td>
  <td class="title"><a href="/details/3">Matrix 1999 2160p WEB-DL x265-GRP</a></td>
  <td class="dl"><a href="/download/3.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">7</td>
</tr>
</table></body></html>"#;

#[tokio::test]
async fn service_search_all_populates_cardigann_search_options_and_interactive() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, CARDIGANN_FILTER_HTML)
        }))
        .await;
        let env = common::test_env(backend, &[("ENABLE_CARDIGANN", "true")], "").await;
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let definition = format!(
            r#"---
id: filterservice
name: FilterService
description: Cardigann service filter test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
    - {{id: "20", cat: "TV/HD", desc: "TV HD"}}
  modes:
    search: [q]
search:
  paths:
    - path: search/{{{{ .Keywords }}}}
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#,
            base = server.base
        );
        cardigann_definitions::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            indexer_id: Set("filterservice".to_owned()),
            name: Set("FilterService".to_owned()),
            description: Set(None),
            language: Set(Some("en-US".to_owned())),
            r#type: Set("public".to_owned()),
            encoding: Set(Some("UTF-8".to_owned())),
            links: Set(json!({"default": format!("{}/", server.base)}).to_string()),
            capabilities: Set(json!({}).to_string()),
            definition: Set(definition),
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
        let state = build_state(&env, |_| {});
        let service = IndexersService::from_state(&state);

        let response = service
            .search_all(
                "matrix",
                &mydia_indexers::SearchAllOptions {
                    min_seeders: 10,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 1, "{backend:?}");
        assert_eq!(response.results.len(), 1, "{response:?}");
        assert_eq!(
            response.results[0].title,
            "Matrix 1999 1080p BluRay x264-GRP"
        );
        assert_eq!(response.results[0].seeders, Some(42));

        // Manual searches (`interactive: true`) keep releases the validity
        // rule would drop.
        let response = service
            .search_all(
                "matrix",
                &mydia_indexers::SearchAllOptions {
                    interactive: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.results.len(), 3, "{response:?}");
    }
}

const SEARCH_RANK_HTML: &str = r#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/1">Matrix 1999 720p WEB-DL x264-CGRP1</a></td>
  <td class="dl"><a href="/download/1.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">1</td>
</tr>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/2">Matrix 1999 720p WEB-DL x264-CGRP2</a></td>
  <td class="dl"><a href="/download/2.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">10</td>
</tr>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/3">Matrix 1999 720p WEB-DL x264-CGRP3</a></td>
  <td class="dl"><a href="/download/3.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">40</td>
</tr>
</table></body></html>"#;

#[tokio::test]
async fn search_all_limits_only_after_merging_full_indexer_sets() {
    for backend in backends() {
        let jackett = FakeServer::start(FakeServer::handler(|req| {
            let limit = req
                .query_value("limit")
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(usize::MAX);
            let items: Vec<String> = [
                ("Matrix 1999 1080p BluRay x264-GRP1", "jackett-1", 5),
                ("Matrix 1999 1080p BluRay x264-GRP2", "jackett-2", 20),
                ("Matrix 1999 1080p BluRay x264-GRP3", "jackett-3", 50),
            ]
            .into_iter()
            .take(limit)
            .map(|(title, guid, seeders)| {
                format!(
                    r#"<item>
  <title>{title}</title>
  <guid>{guid}</guid>
  <enclosure url="http://example.test/dl/{guid}.torrent" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="{seeders}"/>
  <torznab:attr name="peers" value="2"/>
</item>"#
                )
            })
            .collect();
            common::xml_response(
                200,
                format!(
                    r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>{}</channel></rss>"#,
                    items.join("")
                ),
            )
        }))
        .await;
        let cardigann_server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, SEARCH_RANK_HTML)
        }))
        .await;
        let env = common::test_env(backend, &[("ENABLE_CARDIGANN", "true")], "").await;
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let definition = format!(
            r#"---
id: ranklimits
name: RankLimits
description: Cardigann ranking limit test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
  modes:
    search: [q]
search:
  paths:
    - path: search/{{{{ .Keywords }}}}
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#,
            base = cardigann_server.base
        );
        cardigann_definitions::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            indexer_id: Set("ranklimits".to_owned()),
            name: Set("RankLimits".to_owned()),
            description: Set(None),
            language: Set(Some("en-US".to_owned())),
            r#type: Set("public".to_owned()),
            encoding: Set(Some("UTF-8".to_owned())),
            links: Set(json!({"default": format!("{}/", cardigann_server.base)}).to_string()),
            capabilities: Set(json!({}).to_string()),
            definition: Set(definition),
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
        let state = build_state(&env, |_| {});
        let service = IndexersService::from_state(&state);
        service
            .create_indexer(IndexerConfigInput {
                name: Some("JackettRank".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(jackett.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();

        let response = service
            .search_all(
                "Matrix",
                &mydia_indexers::SearchAllOptions {
                    max_results: 2,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 2, "{backend:?}");
        assert!(response.indexer_errors.is_empty(), "{response:?}");
        assert_eq!(
            jackett.last_request().query_value("limit"),
            Some("100"),
            "search_all must not pass max_results to adapters as a per-indexer limit"
        );
        let titles: Vec<&str> = response.results.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Matrix 1999 1080p BluRay x264-GRP3",
                "Matrix 1999 720p WEB-DL x264-CGRP3",
            ],
            "{response:?}"
        );
    }
}

#[tokio::test]
async fn retest_paused_prowlarr_indexers_tests_each_and_rereads_paused() {
    for backend in backends() {
        let till = (Utc::now() + Duration::seconds(600))
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let paused: Arc<Mutex<Vec<i64>>> = Arc::new(Mutex::new(vec![1, 2]));
        let reads = Arc::new(AtomicUsize::new(0));
        let handler_paused = Arc::clone(&paused);
        let handler_reads = Arc::clone(&reads);
        let handler_till = till.clone();
        let server = FakeServer::start(FakeServer::handler(move |req| {
            match (req.method.as_str(), req.path.as_str()) {
                ("GET", "/api/v1/indexerstatus") => {
                    handler_reads.fetch_add(1, Ordering::SeqCst);
                    let statuses: Vec<Value> = handler_paused
                        .lock()
                        .unwrap()
                        .iter()
                        .map(|id| json!({"indexerId": id, "disabledTill": handler_till}))
                        .collect();
                    FakeServer::json(200, &Value::Array(statuses))
                }
                ("GET", "/api/v1/indexer") => FakeServer::json(
                    200,
                    &json!([
                        {"id": 1, "name": "Amber Tracker", "enable": true},
                        {"id": 2, "name": "Birch Tracker", "enable": true}
                    ]),
                ),
                ("GET", "/api/v1/indexer/1") => FakeServer::json(200, &json!({"id": 1})),
                ("GET", "/api/v1/indexer/2") => FakeServer::json(200, &json!({"id": 2})),
                ("POST", "/api/v1/indexer/test") => {
                    let body: Value = serde_json::from_str(&req.body).unwrap();
                    match body["id"].as_i64().unwrap() {
                        1 => {
                            handler_paused.lock().unwrap().retain(|id| *id != 1);
                            FakeServer::text(200, "")
                        }
                        2 => FakeServer::json(
                            400,
                            &json!([{"errorMessage": "Unable to connect to indexer"}]),
                        ),
                        _ => FakeServer::text(500, "unexpected id"),
                    }
                }
                _ => FakeServer::text(404, "not found"),
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        let prowlarr = store
            .create_indexer(IndexerConfigInput {
                name: Some("PausedProwlarr".to_owned()),
                kind: Some("prowlarr".to_owned()),
                base_url: Some(server.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        let service = IndexersService::new(
            env.db.db().clone(),
            env.config.clone(),
            env.clock.clone(),
            EventBus::new(16),
        );

        let result = service
            .retest_paused_prowlarr_indexers(&prowlarr.id)
            .await
            .unwrap();
        assert_eq!(result.outcomes.len(), 2);
        assert_eq!(result.outcomes[0].indexer.id, 1);
        assert_eq!(result.outcomes[0].status, "ok");
        assert_eq!(result.outcomes[0].error, None);
        assert_eq!(result.outcomes[1].indexer.id, 2);
        assert_eq!(result.outcomes[1].status, "error");
        assert_eq!(
            result.outcomes[1].error.as_deref(),
            Some("Unable to connect to indexer")
        );
        assert_eq!(
            result.paused.iter().map(|p| p.id).collect::<Vec<_>>(),
            vec![2]
        );
        // Initial paused read plus the re-read after the tests.
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        let requests = server.requests.lock().unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|r| r.method == "POST" && r.path == "/api/v1/indexer/test")
                .count(),
            2
        );
        for id in [1, 2] {
            assert_eq!(
                requests
                    .iter()
                    .filter(|r| r.method == "GET" && r.path == format!("/api/v1/indexer/{id}"))
                    .count(),
                1
            );
        }
        assert!(
            requests
                .iter()
                .filter(|r| r.path == "/api/v1/indexer/test")
                .all(|r| r.query_value("forceTest") == Some("true"))
        );
        drop(requests);

        // Non-Prowlarr configs answer empty without contacting anything.
        let other = FakeServer::start(FakeServer::handler(|_| FakeServer::text(500, "no"))).await;
        let newznab = store
            .create_indexer(IndexerConfigInput {
                name: Some("NotProwlarr".to_owned()),
                kind: Some("newznab".to_owned()),
                base_url: Some(other.base.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        let empty = service
            .retest_paused_prowlarr_indexers(&newznab.id)
            .await
            .unwrap();
        assert!(empty.outcomes.is_empty());
        assert!(empty.paused.is_empty());
        assert!(other.requests.lock().unwrap().is_empty());

        let missing = service
            .retest_paused_prowlarr_indexers(&Uuid::new_v4().to_string())
            .await
            .unwrap_err();
        assert_eq!(missing.kind_name(), "not_found");
        assert_eq!(missing.to_string(), "Indexer not found");
    }
}

#[tokio::test]
async fn retest_paused_prowlarr_indexers_errors_when_reread_fails() {
    let till =
        (Utc::now() + Duration::seconds(600)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let reads = Arc::new(AtomicUsize::new(0));
    let handler_reads = Arc::clone(&reads);
    let server = FakeServer::start(FakeServer::handler(move |req| {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/indexerstatus") => {
                let count = handler_reads.fetch_add(1, Ordering::SeqCst);
                if count == 0 {
                    FakeServer::json(200, &json!([{"indexerId": 1, "disabledTill": till}]))
                } else {
                    FakeServer::text(500, "boom")
                }
            }
            ("GET", "/api/v1/indexer") => FakeServer::json(
                200,
                &json!([{"id": 1, "name": "Amber Tracker", "enable": true}]),
            ),
            ("GET", "/api/v1/indexer/1") => FakeServer::json(200, &json!({"id": 1})),
            ("POST", "/api/v1/indexer/test") => FakeServer::text(200, ""),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
    let prowlarr = store
        .create_indexer(IndexerConfigInput {
            name: Some("ReReadProwlarr".to_owned()),
            kind: Some("prowlarr".to_owned()),
            base_url: Some(server.base.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    let service = IndexersService::new(
        env.db.db().clone(),
        env.config.clone(),
        env.clock.clone(),
        EventBus::new(16),
    );
    let error = service
        .retest_paused_prowlarr_indexers(&prowlarr.id)
        .await
        .unwrap_err();
    assert_eq!(error.kind_name(), "connection_failed");
    assert_eq!(
        error.to_string(),
        "tests ran, but re-reading Prowlarr's status failed: HTTP 500"
    );
    assert_eq!(
        server
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.method == "POST")
            .count(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn search_all_runs_targets_with_bounded_concurrency() {
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let handler_active = Arc::clone(&active);
    let handler_max = Arc::clone(&max_active);
    let server = FakeServer::start(FakeServer::handler(move |_| {
        let current = handler_active.fetch_add(1, Ordering::SeqCst) + 1;
        handler_max.fetch_max(current, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(150));
        handler_active.fetch_sub(1, Ordering::SeqCst);
        common::xml_response(200, SEARCH_XML)
    }))
    .await;
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
    for n in 0..4 {
        store
            .create_indexer(IndexerConfigInput {
                name: Some(format!("Concurrent{n}")),
                kind: Some("jackett".to_owned()),
                base_url: Some(server.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    let service = IndexersService::new(
        env.db.db().clone(),
        env.config.clone(),
        env.clock.clone(),
        EventBus::new(16),
    );
    let response = service
        .search_all(
            "Matrix",
            &mydia_indexers::SearchAllOptions {
                max_concurrency: 2,
                deadline_ms: 5_000,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(response.indexers_searched, 4);
    assert!(response.indexer_errors.is_empty(), "{response:?}");
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert_eq!(
        max_active.load(Ordering::SeqCst),
        2,
        "max_concurrency must bound in-flight searches"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn search_all_prowlarr_deadline_times_out() {
    // A server that accepts and then never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                drop(stream);
            });
        }
    });
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
    store
        .create_indexer(IndexerConfigInput {
            name: Some("SlowProwlarr".to_owned()),
            kind: Some("prowlarr".to_owned()),
            base_url: Some(format!("http://{addr}")),
            api_key: Some("key".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    let service = IndexersService::new(
        env.db.db().clone(),
        env.config.clone(),
        env.clock.clone(),
        EventBus::new(16),
    );
    let start = Instant::now();
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        service.search_all(
            "Matrix",
            &mydia_indexers::SearchAllOptions {
                deadline_ms: 100,
                ..Default::default()
            },
        ),
    )
    .await
    .expect("search_all must enforce the Prowlarr deadline")
    .unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(response.indexers_searched, 1);
    assert!(response.results.is_empty());
    assert_eq!(response.indexer_errors.len(), 1, "{response:?}");
    let error = &response.indexer_errors[0];
    assert_eq!(error.indexer, "SlowProwlarr");
    assert_eq!(error.error, "Timed out");
    assert_eq!(error.error_type, "deadline");

    let events = indexer_search_events::Entity::find()
        .all(env.db.db().conn())
        .await
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].outcome, "deadline");
    assert_eq!(events[0].http_requests, None);
}

struct FixedGrabCounts {
    counts: HashMap<String, i64>,
    calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl TrackerGrabCounts for FixedGrabCounts {
    async fn grab_counts(&self) -> Result<HashMap<String, i64>, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.counts.clone())
    }
}

#[tokio::test]
async fn search_all_skips_capped_trackers_for_background_searches() {
    for backend in backends() {
        let capped_server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>Capped Release 1080p</title>
  <guid>capped-1</guid>
  <enclosure url="http://example.test/dl/capped.torrent" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="20"/>
</item></channel></rss>"#,
            )
        }))
        .await;
        let open_server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>Open Release 1080p</title>
  <guid>open-1</guid>
  <enclosure url="http://example.test/dl/open.torrent" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="20"/>
</item></channel></rss>"#,
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        store
            .create_indexer(IndexerConfigInput {
                name: Some("CappedTracker".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(capped_server.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        store
            .create_indexer(IndexerConfigInput {
                name: Some("OpenTracker".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some(open_server.base.clone()),
                api_key: Some("key".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap();
        store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("CappedTracker".to_owned()),
                grab_limit: Some(2),
                ..TrackerRuleInput::default()
            })
            .await
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let hook = Arc::new(FixedGrabCounts {
            counts: HashMap::from([
                (mydia_indexers::configs::tracker_key("CappedTracker"), 2),
                (mydia_indexers::configs::tracker_key("OpenTracker"), 0),
            ]),
            calls: Arc::clone(&calls),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn TrackerGrabCounts> = hook.clone();
            services.insert(hook).unwrap();
        });
        let service = IndexersService::from_state(&state);

        // Background searches drop the capped tracker's releases.
        let response = service
            .search_all(
                "Release",
                &mydia_indexers::SearchAllOptions {
                    skip_capped_trackers: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 2, "{backend:?}");
        let titles: Vec<_> = response.results.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, vec!["Open Release 1080p"], "{response:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Manual searches keep capped trackers' releases and skip the lookup.
        let response = service
            .search_all("Release", &mydia_indexers::SearchAllOptions::default())
            .await
            .unwrap();
        let mut titles: Vec<_> = response.results.iter().map(|r| r.title.clone()).collect();
        titles.sort();
        assert_eq!(titles, vec!["Capped Release 1080p", "Open Release 1080p"]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}

async fn set_media_item_audio_settings(
    db: &mydia_db::Db,
    id: Uuid,
    metadata: Option<&str>,
    download_audio_language: Option<&str>,
) {
    let metadata = metadata.map_or_else(|| "NULL".to_owned(), |value| format!("'{value}'"));
    let language =
        download_audio_language.map_or_else(|| "NULL".to_owned(), |value| format!("'{value}'"));
    execute_all(
        db,
        &[&format!(
            "UPDATE media_items SET metadata = {metadata}, download_audio_language = {language} WHERE id = '{id}'"
        )],
    )
    .await;
}

async fn insert_episode_file(db: &mydia_db::Db, show_id: Uuid, episode_id: Uuid) {
    let file_id = Uuid::new_v4();
    let link_id = Uuid::new_v4();
    execute_all(
        db,
        &[
            &format!(
                "INSERT INTO media_files (id, media_item_id, episode_id, relative_path, size, inserted_at, updated_at) \
                 VALUES ('{file_id}', '{show_id}', '{episode_id}', 'f/{file_id}.mkv', 100, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
            &format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{link_id}', '{file_id}', '{episode_id}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
        ],
    )
    .await;
}

/// `Download.occupying/1` and the active season packs, as the downloads slice
/// answers them to the TV sweep.
#[derive(Default)]
struct FakeDownloads {
    occupying_episodes: HashSet<Uuid>,
    active_packs: HashSet<(Uuid, i32)>,
}

#[async_trait::async_trait]
impl UpgradeDownloads for FakeDownloads {
    async fn occupying_media_item_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(HashSet::new())
    }

    async fn occupying_episode_ids(&self) -> Result<HashSet<Uuid>, String> {
        Ok(self.occupying_episodes.clone())
    }

    async fn episodes_in_active_season_packs(
        &self,
        episodes: &[EpisodeSeasonKey],
    ) -> Result<HashSet<Uuid>, String> {
        Ok(episodes
            .iter()
            .filter(|episode| {
                self.active_packs
                    .contains(&(episode.media_item_id, episode.season_number))
            })
            .map(|episode| episode.episode_id)
            .collect())
    }

    async fn upgrade_download(
        &self,
        _download_id: Uuid,
    ) -> Result<Option<UpgradeDownloadInfo>, String> {
        Ok(None)
    }

    async fn blacklist_upgrade_release(
        &self,
        _download_id: Uuid,
        _media_file_id: Option<Uuid>,
    ) -> Result<bool, String> {
        Ok(true)
    }

    async fn blacklist_redundant_upgrade(
        &self,
        _download_id: Uuid,
        _target_media_file_id: Uuid,
    ) -> Result<bool, String> {
        Ok(true)
    }
}

struct FailingBlacklist {
    failing_title: String,
}

#[async_trait::async_trait]
impl ReleaseBlacklist for FailingBlacklist {
    async fn reject(&self, results: Vec<SearchResult>) -> Result<Vec<SearchResult>, String> {
        if results
            .iter()
            .any(|result| result.title.contains(&self.failing_title))
        {
            Err("blacklist failure".to_owned())
        } else {
            Ok(results)
        }
    }
}

#[tokio::test]
async fn automatic_search_uses_item_original_language_and_show_audio_override() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[
                    ("Film 2026 1080p WEB-DL ENGLISH x264", "english", 900, None),
                    ("Film 2026 1080p WEB-DL JAPANESE x264", "japanese", 20, None),
                ]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let movie_id = Uuid::new_v4();
        insert_media_item_year(env.db.db(), movie_id, "movie", "Film", 2026, true).await;
        set_media_item_audio_settings(
            env.db.db(),
            movie_id,
            Some(r#"{"original_language":"ja"}"#),
            None,
        )
        .await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].0, "Film 2026 1080p WEB-DL JAPANESE x264");
        }
        let records = drain_activity(&mut activity);
        let completed = records
            .iter()
            .find(|record| record.kind == "search.completed")
            .unwrap();
        assert_eq!(completed.metadata["audio_preference"], json!(["ja"]));
        assert_eq!(completed.metadata["audio_preference_source"], "server");

        // A show-level override wins over the server default and prefers en,
        // falling back to the original ja.
        set_media_item_audio_settings(
            env.db.db(),
            movie_id,
            Some(r#"{"original_language":"ja"}"#),
            Some("en"),
        )
        .await;
        grab.calls.lock().unwrap().clear();
        assert_eq!(
            worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].0, "Film 2026 1080p WEB-DL ENGLISH x264");
        }
        let records = drain_activity(&mut activity);
        let completed = records
            .iter()
            .find(|record| record.kind == "search.completed")
            .unwrap();
        assert_eq!(completed.metadata["audio_preference"], json!(["en", "ja"]));
        assert_eq!(completed.metadata["audio_preference_source"], "show");
    }
}

#[tokio::test]
async fn season_pack_search_filters_non_packs_and_targets_only_missing_aired_episodes() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let query = req.query_value("q").unwrap_or("");
            if query.starts_with("Test Show") {
                common::xml_response(
                    200,
                    torznab_xml(&[
                        ("Test Show S01E01 1080p WEB-DL x264", "single", 900, None),
                        ("Test Show S01 720p WEB-DL x264", "pack", 20, None),
                    ]),
                )
            } else {
                common::xml_response(200, torznab_xml(&[]))
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        let ep1 = Uuid::new_v4();
        let ep2 = Uuid::new_v4();
        let ep3 = Uuid::new_v4();
        let ep4 = Uuid::new_v4();
        insert_episode_with_air_date(env.db.db(), ep1, show_id, 1, 1, true, Some("2025-01-01"))
            .await;
        insert_episode_with_air_date(env.db.db(), ep2, show_id, 1, 2, true, Some("2025-01-02"))
            .await;
        insert_episode_with_air_date(env.db.db(), ep3, show_id, 1, 3, true, Some("2025-01-03"))
            .await;
        insert_episode_with_air_date(env.db.db(), ep4, show_id, 1, 4, true, Some("2035-01-01"))
            .await;
        insert_episode_file(env.db.db(), show_id, ep3).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let (state, events) = build_state_with(&env, |services, _| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut activity = events.subscribe::<ActivityRecord>();
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "season", "media_item_id": show_id, "season_number": 1}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        {
            let calls = grab.calls.lock().unwrap();
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].0, "Test Show S01 720p WEB-DL x264");
            assert_eq!(calls[0].1.season_number, Some(1));
            let mut targeted = calls[0].1.episode_ids.clone();
            targeted.sort();
            let mut expected = vec![ep1, ep2];
            expected.sort();
            assert_eq!(
                targeted, expected,
                "only missing aired episodes are targeted"
            );
        }
        let records = drain_activity(&mut activity);
        let completed = records
            .iter()
            .find(|record| record.kind == "search.completed")
            .unwrap();
        assert_eq!(completed.metadata["all_results"]["total_results"], 1);
        assert_eq!(completed.metadata["episodes_included"], 2);
    }
}

#[tokio::test]
async fn season_pack_search_falls_back_to_individual_episodes_when_no_packs() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Test Show S01E01 1080p WEB-DL x264", "single", 900, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        let ep1 = Uuid::new_v4();
        insert_episode_with_air_date(env.db.db(), ep1, show_id, 1, 1, true, Some("2025-01-01"))
            .await;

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
        assert_eq!(
            worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "season", "media_item_id": show_id, "season_number": 1}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].1.episode_id, Some(ep1));
        assert!(calls[0].1.episode_ids.is_empty());
    }
}

/// A premiere listed alone looks like a whole missing season. The user who
/// asked for the first episode alone gets that episode, not a pack.
#[tokio::test]
async fn first_episode_show_search_never_takes_a_season_pack() {
    for backend in backends() {
        for with_episode in [true, false] {
            let server = FakeServer::start(FakeServer::handler(move |_| {
                let mut items = vec![("Test Show S01 1080p WEB-DL x264", "pack", 900, None)];
                if with_episode {
                    items.push(("Test Show S01E01 1080p WEB-DL x264", "single", 900, None));
                }
                common::xml_response(200, torznab_xml(&items))
            }))
            .await;
            let env = common::test_env(backend, &[], "").await;
            create_jackett(&env, &server.base).await;
            let show_id = Uuid::new_v4();
            insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
            let ep1 = Uuid::new_v4();
            insert_episode_with_air_date(env.db.db(), ep1, show_id, 1, 1, true, Some("2025-01-01"))
                .await;
            execute_all(
                env.db.db(),
                &["UPDATE media_items SET monitor_new_seasons = 'first_episode'"],
            )
            .await;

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
            assert_eq!(
                worker
                    .perform(&job(
                        TV_SHOW_SEARCH.name,
                        json!({"mode": "show", "media_item_id": show_id}),
                    ))
                    .await,
                mydia_jobs::Outcome::Ok
            );
            let calls = grab.calls.lock().unwrap();
            if !with_episode {
                assert!(calls.is_empty(), "{calls:?}");
                continue;
            }
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert_eq!(calls[0].0, "Test Show S01E01 1080p WEB-DL x264");
            assert_eq!(calls[0].1.episode_id, Some(ep1));
        }
    }
}

/// `count` aired episodes a season, the first one the oldest.
async fn insert_backlog(db: &mydia_db::Db, title: &str, seasons: i32, count: i32) -> Uuid {
    let show_id = Uuid::new_v4();
    insert_media_item(db, show_id, "tv_show", title, true).await;
    for season in 1..=seasons {
        for number in 1..=count {
            insert_episode_with_air_date(
                db,
                Uuid::new_v4(),
                show_id,
                season,
                number,
                true,
                Some(&format!("2024-{season:02}-{number:02}")),
            )
            .await;
        }
    }
    show_id
}

fn searched(server: &FakeServer) -> Vec<String> {
    let requests = server.requests.lock().unwrap();
    requests
        .iter()
        .filter_map(|request| request.query_value("q").map(str::to_owned))
        .collect()
}

/// Both sweeps are due at the top of the hour with the same args.
#[tokio::test]
async fn the_movie_and_tv_sweeps_queue_side_by_side() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let handle = mydia_jobs::Jobs::new(env.db.db().clone(), env.clock.clone());
        for _ in 0..2 {
            for worker in [TV_SHOW_SEARCH, MOVIE_SEARCH] {
                handle
                    .insert(worker.new_job(json!({"mode": "all_monitored"})))
                    .await
                    .unwrap();
            }
        }
        for worker in [TV_SHOW_SEARCH, MOVIE_SEARCH] {
            let queued = handle
                .history(&mydia_jobs::HistoryFilter {
                    worker: Some(worker.name.to_owned()),
                    state: None,
                    limit: 10,
                    offset: 0,
                })
                .await
                .unwrap();
            assert_eq!(queued.len(), 1, "{backend:?} {}", worker.name);
        }
    }
}

#[tokio::test]
async fn movie_sweep_skips_a_movie_waiting_on_its_grab_delay_recheck() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, torznab_xml(&[]))
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let waiting = Uuid::new_v4();
        insert_media_item(env.db.db(), waiting, "movie", "Waiting Movie", true).await;
        insert_media_item(env.db.db(), Uuid::new_v4(), "movie", "Ready Movie", true).await;
        let handle = Arc::new(mydia_jobs::Jobs::new(
            env.db.db().clone(),
            env.clock.clone(),
        ));
        handle
            .insert(
                MOVIE_SEARCH
                    .new_job(json!({"mode": "specific", "media_item_id": waiting, "recheck": true}))
                    .schedule_in(3600),
            )
            .await
            .unwrap();
        let state = build_state(&env, |services| {
            services.insert(handle.clone()).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let queries = searched(&server);
        assert_eq!(queries.len(), 1, "{queries:?}");
        assert!(queries[0].starts_with("Ready Movie"), "{queries:?}");
    }
}

#[tokio::test]
async fn tv_searches_stop_at_the_season_and_show_limits_newest_first() {
    for backend in backends() {
        for mode in ["all_monitored", "show", "season"] {
            let server = FakeServer::start(FakeServer::handler(|_| {
                common::xml_response(200, torznab_xml(&[]))
            }))
            .await;
            let env = common::test_env(backend, &[], "").await;
            create_jackett(&env, &server.base).await;
            let show_id = insert_backlog(env.db.db(), "Long Show", 3, 7).await;
            let state = build_state(&env, |_| {});
            let worker = jobs::workers(&state)
                .into_iter()
                .find(|w| w.def().name == TV_SHOW_SEARCH.name)
                .unwrap();
            assert_eq!(
                worker
                    .perform(&job(
                        TV_SHOW_SEARCH.name,
                        json!({"mode": mode, "media_item_id": show_id, "season_number": 1}),
                    ))
                    .await,
                mydia_jobs::Outcome::Ok
            );
            // A pack and five episodes a season; the third season is left for
            // a later run once ten searches were made.
            let seasons = if mode == "season" { 1 } else { 2 };
            let expected: Vec<String> = (1..=seasons)
                .flat_map(|season| {
                    std::iter::once(format!("Long Show S{season:02}")).chain(
                        (3..=7)
                            .rev()
                            .map(move |number| format!("Long Show S{season:02}E{number:02}")),
                    )
                })
                .collect();
            assert_eq!(searched(&server), expected, "{mode}");
        }
    }
}

#[tokio::test]
async fn tv_sweep_stops_at_the_run_limit_and_paces_its_searches() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, torznab_xml(&[]))
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        for title in ["First Show", "Second Show", "Third Show"] {
            insert_backlog(env.db.db(), title, 1, 2).await;
        }
        let delay = std::time::Duration::from_millis(20);
        let state = build_state(&env, |services| {
            services
                .insert(Arc::new(SearchLimits {
                    per_run: 4,
                    delay,
                    ..SearchLimits::default()
                }))
                .unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        let started = Instant::now();
        assert_eq!(
            worker
                .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        // Two shows of a pack and two episodes: the third would start past
        // the limit. A pause follows each episode and each season.
        assert_eq!(searched(&server).len(), 6);
        assert!(started.elapsed() >= delay * 6);
    }
}

#[tokio::test]
async fn tv_sweep_skips_active_downloads_missing_and_future_air_dates() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Skip Show S01E04 1080p WEB-DL x264", "ep4", 50, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Skip Show", true).await;
        let downloading = Uuid::new_v4();
        let no_air = Uuid::new_v4();
        let future = Uuid::new_v4();
        let eligible = Uuid::new_v4();
        insert_episode_with_air_date(
            env.db.db(),
            downloading,
            show_id,
            1,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        insert_episode_with_air_date(env.db.db(), no_air, show_id, 1, 2, true, None).await;
        insert_episode_with_air_date(env.db.db(), future, show_id, 1, 3, true, Some("2035-01-01"))
            .await;
        insert_episode_with_air_date(
            env.db.db(),
            eligible,
            show_id,
            1,
            4,
            true,
            Some("2025-01-04"),
        )
        .await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let active = FakeDownloads {
            occupying_episodes: HashSet::from([downloading]),
            ..FakeDownloads::default()
        };
        let state = build_state(&env, |services| {
            let hook: Arc<dyn UpgradeDownloads> = Arc::new(active);
            services.insert(hook).unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].1.episode_id, Some(eligible));
        let requests = server.requests.lock().unwrap();
        assert!(
            requests
                .iter()
                .all(|request| request.query_value("q") == Some("Skip Show S01E04")),
            "{requests:?}"
        );
    }
}

#[tokio::test]
async fn tv_sweep_searches_packs_even_when_the_season_is_in_backoff() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(200, SEASON_XML)
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        let ep1 = Uuid::new_v4();
        insert_episode_with_air_date(env.db.db(), ep1, show_id, 1, 1, true, Some("2025-01-01"))
            .await;
        SearchBackoffs::new(env.db.db().clone())
            .record_failure("season", show_id, "all_filtered", Some(1), env.clock.now())
            .await
            .unwrap();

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
        assert_eq!(
            worker
                .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].1.season_number, Some(1));
        assert_eq!(calls[0].1.episode_ids, vec![ep1]);
    }
}

#[tokio::test]
async fn tv_sweep_skips_episodes_in_active_season_packs_and_awaiting_rechecks() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Pack Show S02E01 1080p WEB-DL x264", "ep", 50, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Pack Show", true).await;
        let covered = Uuid::new_v4();
        let delayed = Uuid::new_v4();
        let delayed_season = Uuid::new_v4();
        let eligible = Uuid::new_v4();
        insert_episode_with_air_date(
            env.db.db(),
            covered,
            show_id,
            1,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        insert_episode_with_air_date(
            env.db.db(),
            delayed,
            show_id,
            2,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        insert_episode_with_air_date(
            env.db.db(),
            delayed_season,
            show_id,
            3,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        insert_episode_with_air_date(
            env.db.db(),
            eligible,
            show_id,
            4,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;

        let jobs_handle = Arc::new(mydia_jobs::Jobs::new(
            env.db.db().clone(),
            env.clock.clone(),
        ));
        // A re-check for one episode and one for a whole season, both held
        // by the grab delay.
        jobs_handle
            .insert(
                TV_SHOW_SEARCH
                    .new_job(json!({"mode": "specific", "episode_id": delayed, "recheck": true}))
                    .schedule_in(3600),
            )
            .await
            .unwrap();
        jobs_handle
            .insert(
                TV_SHOW_SEARCH
                    .new_job(json!({
                        "mode": "season",
                        "media_item_id": show_id,
                        "season_number": 3,
                        "recheck": true
                    }))
                    .schedule_in(3600),
            )
            .await
            .unwrap();
        // A scheduled job that is not a re-check does not hold anything.
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let downloads = FakeDownloads {
            active_packs: HashSet::from([(show_id, 1)]),
            ..FakeDownloads::default()
        };
        let state = build_state(&env, |services| {
            services.insert(jobs_handle.clone()).unwrap();
            let hook: Arc<dyn UpgradeDownloads> = Arc::new(downloads);
            services.insert(hook).unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(TV_SHOW_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{backend:?} {calls:?}");
        assert_eq!(calls[0].1.episode_id, Some(eligible));
    }
}

#[tokio::test]
async fn user_started_show_searches_do_not_skip_in_flight_or_backed_off_episodes() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|_| {
            common::xml_response(
                200,
                torznab_xml(&[("Busy Show S01E01 1080p WEB-DL x264", "ep", 50, None)]),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Busy Show", true).await;
        let downloading = Uuid::new_v4();
        let backed_off = Uuid::new_v4();
        // Both seasons below the 70% pack threshold, so each episode is
        // searched on its own.
        insert_episode_with_air_date(
            env.db.db(),
            downloading,
            show_id,
            1,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        insert_episode_with_air_date(
            env.db.db(),
            backed_off,
            show_id,
            2,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;
        for number in 2..=3 {
            insert_episode_with_air_date(
                env.db.db(),
                Uuid::new_v4(),
                show_id,
                1,
                number,
                true,
                Some("2025-01-01"),
            )
            .await;
        }
        let backoffs = SearchBackoffs::new(env.db.db().clone());
        backoffs
            .record_failure("episode", backed_off, "no_results", None, env.clock.now())
            .await
            .unwrap();
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let downloads = FakeDownloads {
            occupying_episodes: HashSet::from([downloading]),
            ..FakeDownloads::default()
        };
        let state = build_state(&env, |services| {
            let hook: Arc<dyn UpgradeDownloads> = Arc::new(downloads);
            services.insert(hook).unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "show", "media_item_id": show_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let targets: HashSet<Option<Uuid>> = grab
            .calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, target)| target.episode_id)
            .collect();
        assert!(
            targets.contains(&Some(downloading)),
            "{backend:?} {targets:?}"
        );
        assert!(
            targets.contains(&Some(backed_off)),
            "{backend:?} {targets:?}"
        );
    }
}

#[tokio::test]
async fn user_started_movie_searches_skip_backoff_but_tv_searches_record_and_reset_it() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let query = req.query_value("q").unwrap_or("");
            if query.contains("Quiet") {
                common::xml_response(200, torznab_xml(&[]))
            } else {
                common::xml_response(
                    200,
                    torznab_xml(&[
                        ("The Matrix 1999 1080p WEB-DL x264", "movie", 50, None),
                        ("Test Show S01 1080p WEB-DL x264", "pack", 50, None),
                        ("Test Show S01E01 1080p WEB-DL x264", "episode", 50, None),
                    ]),
                )
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let backoffs = SearchBackoffs::new(env.db.db().clone());

        let movie_id = Uuid::new_v4();
        insert_media_item(env.db.db(), movie_id, "movie", "The Matrix", true).await;
        backoffs
            .record_failure("movie", movie_id, "no_results", None, env.clock.now())
            .await
            .unwrap();
        let quiet_id = Uuid::new_v4();
        insert_media_item_year(env.db.db(), quiet_id, "movie", "Quiet Film", 2020, true).await;

        let show_id = Uuid::new_v4();
        insert_media_item(env.db.db(), show_id, "tv_show", "Test Show", true).await;
        let ep1 = Uuid::new_v4();
        insert_episode_with_air_date(env.db.db(), ep1, show_id, 1, 1, true, Some("2025-01-01"))
            .await;
        backoffs
            .record_failure("episode", ep1, "no_results", None, env.clock.now())
            .await
            .unwrap();
        backoffs
            .record_failure("season", show_id, "no_results", Some(1), env.clock.now())
            .await
            .unwrap();
        let quiet_show = Uuid::new_v4();
        insert_media_item(env.db.db(), quiet_show, "tv_show", "Quiet Show", true).await;
        let quiet_ep = Uuid::new_v4();
        insert_episode_with_air_date(
            env.db.db(),
            quiet_ep,
            quiet_show,
            1,
            1,
            true,
            Some("2025-01-01"),
        )
        .await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let movie_worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            movie_worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": movie_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert_eq!(
            movie_worker
                .perform(&job(
                    MOVIE_SEARCH.name,
                    json!({"mode": "specific", "media_item_id": quiet_id}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let movie_backoff = backoffs.get("movie", movie_id, None).await;
        assert_eq!(movie_backoff.unwrap().unwrap().failure_count, 1);
        assert!(
            backoffs
                .get("movie", quiet_id, None)
                .await
                .unwrap()
                .is_none()
        );

        let tv_worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == TV_SHOW_SEARCH.name)
            .unwrap();
        assert_eq!(
            tv_worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "specific", "episode_id": ep1}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        assert_eq!(
            tv_worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "season", "media_item_id": show_id, "season_number": 1}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        // Elixir's user TV searches are not skipped by backoff, and a grab
        // resets the episode and season backoff they ran against
        // (`reset_episode_backoff/2`, `reset_season_backoff/3`); only movie
        // user searches leave backoff alone.
        assert!(backoffs.get("episode", ep1, None).await.unwrap().is_none());
        assert!(
            backoffs
                .get("season", show_id, Some(1))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(grab.calls.lock().unwrap().len(), 3);

        // A user-started TV search that finds nothing records the episode
        // backoff (`record_episode_backoff/3`), unlike a movie one.
        assert_eq!(
            tv_worker
                .perform(&job(
                    TV_SHOW_SEARCH.name,
                    json!({"mode": "specific", "episode_id": quiet_ep}),
                ))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let recorded = backoffs.get("episode", quiet_ep, None).await.unwrap();
        assert_eq!(recorded.unwrap().failure_count, 1);
        assert_eq!(grab.calls.lock().unwrap().len(), 3);
    }
}

#[tokio::test]
async fn all_monitored_sweep_continues_after_a_failed_item_and_returns_ok() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let query = req.query_value("q").unwrap_or("");
            if query.starts_with("Bad Movie") {
                common::xml_response(
                    200,
                    torznab_xml(&[("Bad Movie 1999 1080p WEB-DL x264", "bad", 50, None)]),
                )
            } else {
                common::xml_response(
                    200,
                    torznab_xml(&[("Good Movie 1999 1080p WEB-DL x264", "good", 50, None)]),
                )
            }
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let bad_id = Uuid::new_v4();
        let good_id = Uuid::new_v4();
        insert_media_item(env.db.db(), bad_id, "movie", "Bad Movie", true).await;
        insert_media_item(env.db.db(), good_id, "movie", "Good Movie", true).await;

        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let blacklist: Arc<dyn ReleaseBlacklist> = Arc::new(FailingBlacklist {
                failing_title: "Bad Movie".to_owned(),
            });
            services.insert(blacklist).unwrap();
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let worker = jobs::workers(&state)
            .into_iter()
            .find(|w| w.def().name == MOVIE_SEARCH.name)
            .unwrap();
        assert_eq!(
            worker
                .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
                .await,
            mydia_jobs::Outcome::Ok
        );
        let calls = grab.calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].1.media_item_id, Some(good_id));
    }
}

#[tokio::test]
async fn a_search_started_from_an_items_page_tells_it_how_it_ended() {
    for backend in backends() {
        let server = FakeServer::start(FakeServer::handler(|req| {
            let hit = req
                .query_value("q")
                .is_some_and(|query| query.starts_with("Quiet Orchard"));
            let found = SEARCH_XML.replace("The Matrix", "Quiet Orchard");
            let none = r#"<?xml version="1.0"?><rss version="2.0"><channel></channel></rss>"#;
            common::xml_response(200, if hit { found } else { none.to_owned() })
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        create_jackett(&env, &server.base).await;
        let grab = Arc::new(RecordingGrab {
            calls: Mutex::new(Vec::new()),
        });
        let state = build_state(&env, |services| {
            let hook: Arc<dyn DownloadGrab> = grab.clone();
            services.insert(hook).unwrap();
        });
        let mut events = state.events.subscribe_all();
        let mut finished = || {
            let mut found = Vec::new();
            while let Ok(event) = events.try_recv() {
                if event.topic == "indexers.item_search_finished" {
                    found.push(event.payload.clone());
                }
            }
            found
        };
        let worker = |name: &str| {
            jobs::workers(&state)
                .into_iter()
                .find(|w| w.def().name == name)
                .unwrap()
        };

        let movie = Uuid::new_v4();
        insert_media_item(env.db.db(), movie, "movie", "Quiet Orchard", true).await;
        let args = json!({
            "mode": "specific", "media_item_id": movie.to_string(),
            "bypass_delay": true, "ignore_availability": true,
        });
        let outcome = worker(MOVIE_SEARCH.name)
            .perform(&job(MOVIE_SEARCH.name, args))
            .await;
        assert_eq!(outcome, mydia_jobs::Outcome::Ok);
        let seen = finished();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["media_item_id"], movie.to_string());
        assert_eq!(seen[0]["indexers_searched"], 1);
        assert_eq!(seen[0]["downloads_started"], 1);
        assert!(seen[0]["results_found"].as_u64().unwrap() > 0);

        let show = Uuid::new_v4();
        let episode = Uuid::new_v4();
        insert_media_item(env.db.db(), show, "tv_show", "Harbor Lights", true).await;
        insert_episode(env.db.db(), episode, show, 2, 1, true).await;
        for (args, season, of_episode) in [
            (json!({"mode": "show"}), Value::Null, Value::Null),
            (
                json!({"mode": "season", "season_number": 2}),
                json!(2),
                Value::Null,
            ),
            (
                json!({"mode": "specific", "episode_id": episode.to_string()}),
                Value::Null,
                json!(episode.to_string()),
            ),
        ] {
            let mut args = args;
            args["media_item_id"] = json!(show.to_string());
            worker(TV_SHOW_SEARCH.name)
                .perform(&job(TV_SHOW_SEARCH.name, args))
                .await;
            let seen = finished();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["media_item_id"], show.to_string());
            assert_eq!(seen[0]["season_number"], season);
            assert_eq!(seen[0]["episode_id"], of_episode);
            assert_eq!(seen[0]["downloads_started"], 0);
        }

        // The hourly sweeps are nobody's button.
        worker(MOVIE_SEARCH.name)
            .perform(&job(MOVIE_SEARCH.name, json!({"mode": "all_monitored"})))
            .await;
        assert_eq!(finished(), Vec::<Value>::new());
    }
}
