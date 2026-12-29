//! Two-backend tests for metadata Oban workers, cron schedules, boot jobs,
//! and provider/placeholder helpers on SQLite and Postgres.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    reason = "test code"
)]

use crate::common;

use std::sync::Arc;

use chrono::{Duration, NaiveDate};
use common::{FakeRelay, config, now};
use mydia_config::SettingsRegistry;
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::{Clock, FixedClock};
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_jobs::{Engine, HistoryFilter, Job, JobState, Jobs, JobsConfig, Outcome, Worker};
use mydia_library::Library;
use mydia_library::scan::CandidateMatcher;
use mydia_metadata::jobs::{
    AIRING_EPISODE_REFRESH, AiringEpisodeRefreshWorker, AiringScope, CONTENT_RATING_AGE_BACKFILL,
    CONTENT_RATING_FETCH, ContentRatingAgeBackfillWorker, ContentRatingFetchWorker, EPISODE_FETCH,
    EpisodeFetchWorker, METADATA_BACKFILL, METADATA_REFRESH, MetadataBackfillWorker,
    MetadataRefreshWorker, due_airing_seasons, enqueue_episode_fetch, episode_fetch_pending,
    fetch_episodes_inline, placeholder,
};
use mydia_metadata::{
    FetchOptions, MediaKind, MetadataFeature, Ref, SeasonOptions, default_append_to_response,
};
use serde_json::json;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

struct Env {
    test_db: TestDb,
    relay: FakeRelay,
    state: AppState,
    jobs: Arc<Jobs>,
    clock: Arc<FixedClock>,
}

impl Env {
    async fn new(backend: mydia_db::Backend) -> Self {
        let test_db = TestDb::migrated(backend).await;
        let relay = FakeRelay::start().await;
        let config = config(&test_db, Some(&relay), &[]).await;
        let clock = Arc::new(FixedClock::new(now()));
        let events = EventBus::new(64);
        let jobs = Arc::new(Jobs::new(test_db.db().clone(), clock.clone()));
        let mut services = ServicesBuilder::default();
        services.insert(jobs.clone()).unwrap();
        MetadataFeature
            .provide(
                &ProvideCtx {
                    db: test_db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: test_db.db().clone(),
            events,
            config,
            clock: clock.clone(),
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        Self {
            test_db,
            relay,
            state,
            jobs,
            clock,
        }
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.test_db.db(), &refs).await;
    }

    fn library(&self) -> Library {
        Library::from_state(&self.state)
    }

    fn metadata(&self) -> mydia_metadata::Metadata {
        mydia_metadata::Metadata::from_state(&self.state)
    }
}

fn dummy_job(worker: &str, args: serde_json::Value, meta: serde_json::Value) -> Job {
    let t = now();
    Job {
        id: 1,
        state: JobState::Executing,
        queue: "media".to_owned(),
        worker: worker.to_owned(),
        args,
        meta,
        tags: Vec::new(),
        attempt: 1,
        max_attempts: 3,
        priority: 0,
        attempted_by: Vec::new(),
        errors: Vec::new(),
        inserted_at: t,
        scheduled_at: t,
        attempted_at: Some(t),
        completed_at: None,
        cancelled_at: None,
        discarded_at: None,
    }
}

fn system_principal() -> Principal {
    Principal::new(
        Uuid::nil(),
        Role::Admin,
        Restrictions::default(),
        None,
        AuthMethod::LibraryEnvKey,
    )
}

#[tokio::test]
async fn feature_registers_all_metadata_workers_cron_and_boot_jobs() {
    for backend in backends() {
        let env = Env::new(backend).await;

        assert!(env.state.services.get::<dyn CandidateMatcher>().is_some());

        let workers = MetadataFeature.workers(&env.state);
        let names: Vec<&str> = workers.iter().map(|w| w.def().name).collect();
        assert_eq!(
            names,
            vec![
                "Mydia.Jobs.MetadataRefresh",
                "Mydia.Jobs.MetadataBackfill",
                "Mydia.Jobs.AiringEpisodeRefresh",
                "Mydia.Jobs.ContentRatingFetch",
                "Mydia.Jobs.ContentRatingAgeBackfill",
                "Mydia.Jobs.EpisodeFetch",
            ]
        );
        for w in &workers {
            assert_eq!(w.def().queue, "media");
            assert_eq!(w.def().max_attempts, 3);
        }

        let crons = MetadataFeature.cron();
        let summary: Vec<(&str, &str, serde_json::Value)> = crons
            .iter()
            .map(|c| (c.expr.as_str(), c.worker.name, c.args.clone()))
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "0 5 * * 0",
                    "Mydia.Jobs.MetadataRefresh",
                    json!({"refresh_all": true})
                ),
                ("15 5 * * *", "Mydia.Jobs.MetadataBackfill", json!({})),
                (
                    "30 0 * * *",
                    "Mydia.Jobs.AiringEpisodeRefresh",
                    json!({"scope": "all"})
                ),
                (
                    "30 6,12,18 * * *",
                    "Mydia.Jobs.AiringEpisodeRefresh",
                    json!({"scope": "hot"})
                ),
            ]
        );

        // after_start enqueues boot jobs; second call deduplicates via unique.
        MetadataFeature.after_start(&env.state).await;
        MetadataFeature.after_start(&env.state).await;
        assert_eq!(
            env.jobs
                .count_history(Some(CONTENT_RATING_AGE_BACKFILL.name), None)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            env.jobs
                .count_history(Some(CONTENT_RATING_FETCH.name), None)
                .await
                .unwrap(),
            1
        );
    }
}

#[tokio::test]
async fn metadata_backfill_enqueues_staggered_repairs_for_missing_or_outdated_items() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let alpha_null = Uuid::new_v4();
        let beta_xref = Uuid::new_v4();
        let gamma_old_movie = Uuid::new_v4();
        let delta_ok_show = Uuid::new_v4();
        let eps_ok_movie = Uuid::new_v4();

        let meta_no_ext = json!({
            "provider_id": "81189",
            "provider": "tvdb",
            "media_type": "tv_show",
            "schema_version": 2
        })
        .to_string();
        let meta_v2_movie = json!({
            "provider_id": "603",
            "provider": "tmdb",
            "media_type": "movie",
            "schema_version": 2
        })
        .to_string();
        let meta_ok_show = json!({
            "provider_id": "81189",
            "provider": "tvdb",
            "media_type": "tv_show",
            "external_ids": {"tmdb": 1396, "tvdb": 81189},
            "schema_version": 4
        })
        .to_string();
        let meta_ok_movie = json!({
            "provider_id": "603",
            "provider": "tmdb",
            "media_type": "movie",
            "schema_version": 3
        })
        .to_string();

        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, metadata, inserted_at, updated_at) \
                 VALUES ('{alpha_null}', 'movie', 'Alpha Missing', NULL, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, tmdb_id, metadata_source, metadata, inserted_at, updated_at) \
                 VALUES ('{beta_xref}', 'tv_show', 'Beta Missing Xref', 81189, NULL, 'tvdb', '{meta_no_ext}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, metadata, inserted_at, updated_at) \
                 VALUES ('{gamma_old_movie}', 'movie', 'Gamma Outdated', 603, 'tmdb', '{meta_v2_movie}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, tmdb_id, metadata_source, metadata, inserted_at, updated_at) \
                 VALUES ('{delta_ok_show}', 'tv_show', 'Delta UpToDate', 81190, 1397, 'tvdb', '{meta_ok_show}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, metadata, inserted_at, updated_at) \
                 VALUES ('{eps_ok_movie}', 'movie', 'Epsilon UpToDate', 604, 'tmdb', '{meta_ok_movie}', '{TS}', '{TS}')"
            ),
        ])
        .await;

        let engine = Engine::builder(env.jobs.as_ref().clone())
            .config(JobsConfig::default())
            .events(env.state.events.clone())
            .workers(vec![Arc::new(MetadataBackfillWorker::new(
                env.library(),
                Some(env.jobs.clone()),
            )) as Arc<dyn Worker>])
            .manual()
            .build()
            .unwrap();
        engine.start().await.unwrap();

        let first = env
            .jobs
            .insert(METADATA_BACKFILL.new_job(json!({})))
            .await
            .unwrap();
        assert!(!first.conflict);
        // Backfill worker unique window prevents a duplicate within 86400s.
        let dup = env
            .jobs
            .insert(METADATA_BACKFILL.new_job(json!({})))
            .await
            .unwrap();
        assert!(dup.conflict);

        let ran = engine.run_once("media").await.unwrap();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].1, JobState::Completed);

        let mut queued = env
            .jobs
            .history(&HistoryFilter {
                worker: Some(METADATA_REFRESH.name.to_owned()),
                state: None,
                limit: 20,
                offset: 0,
            })
            .await
            .unwrap();
        queued.sort_by_key(|j| j.scheduled_at);
        assert_eq!(queued.len(), 3);

        let base = env.clock.now();
        assert_eq!(
            queued[0].args,
            json!({"media_item_id": alpha_null.to_string()})
        );
        assert_eq!(queued[0].scheduled_at, base);
        assert_eq!(queued[0].state, JobState::Scheduled);

        assert_eq!(
            queued[1].args,
            json!({"media_item_id": beta_xref.to_string()})
        );
        assert_eq!(queued[1].scheduled_at, base + Duration::seconds(15));
        assert_eq!(queued[1].state, JobState::Scheduled);

        assert_eq!(
            queued[2].args,
            json!({"media_item_id": gamma_old_movie.to_string(), "fetch_episodes": false})
        );
        assert_eq!(queued[2].scheduled_at, base + Duration::seconds(30));
        assert_eq!(queued[2].state, JobState::Scheduled);

        // Stager promotes the due (+0s) refresh to Available while future ones stay Scheduled.
        assert_eq!(engine.stage().await.unwrap(), vec!["media".to_owned()]);
        let staged = env.jobs.get(queued[0].id).await.unwrap().unwrap();
        assert_eq!(staged.state, JobState::Available);

        // Running backfill directly a second time deduplicates against pending refreshes.
        let worker = MetadataBackfillWorker::new(env.library(), Some(env.jobs.clone()));
        assert_eq!(
            worker
                .perform(&dummy_job(METADATA_BACKFILL.name, json!({}), json!({})))
                .await,
            Outcome::Ok
        );
        assert_eq!(
            env.jobs
                .count_history(Some(METADATA_REFRESH.name), None)
                .await
                .unwrap(),
            3
        );
    }
}

#[tokio::test]
async fn metadata_refresh_fetches_from_relay_snoozes_on_cron_and_reports_pass_failures() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie_id = Uuid::new_v4();
        let show_id = Uuid::new_v4();
        let broken_id = Uuid::new_v4();

        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{movie_id}', 'movie', 'The Matrix', 603, 'tmdb', TRUE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', TRUE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, monitored, inserted_at, updated_at) \
                 VALUES ('{broken_id}', 'movie', 'No Match Anywhere', TRUE, '{TS}', '{TS}')"
            ),
        ])
        .await;
        // Make search return 404 for the broken item so recovery fails cleanly.
        env.relay.fail("/tmdb/movies/search", 404);

        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());

        // First scheduled refresh_all snoozes via StartupJitter.
        let snooze = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"refresh_all": true}),
                json!({}),
            ))
            .await;
        assert!(matches!(snooze, Outcome::Snooze(s) if (1..=1800).contains(&s)));

        // Missing single item returns Error("not_found").
        assert_eq!(
            worker
                .perform(&dummy_job(
                    METADATA_REFRESH.name,
                    json!({"media_item_id": Uuid::new_v4().to_string()}),
                    json!({})
                ))
                .await,
            Outcome::Error("not_found".to_owned())
        );

        // Warm the one-hour details cache and the 24-hour season cache for the
        // same refs the refresh will fetch; the refresh must still go to the
        // relay (uncached fetch_by_ref + season invalidation).
        let metadata = env.metadata();
        let movie_opts = FetchOptions {
            media_type: Some(MediaKind::Movie),
            append_to_response: Some(default_append_to_response(MediaKind::Movie)),
            ..FetchOptions::default()
        };
        metadata.fetch(Ref::tmdb(603), &movie_opts).await.unwrap();
        let show_opts = FetchOptions {
            media_type: Some(MediaKind::TvShow),
            append_to_response: Some(default_append_to_response(MediaKind::TvShow)),
            ..FetchOptions::default()
        };
        metadata.fetch(Ref::tvdb(81189), &show_opts).await.unwrap();
        let season_opts = SeasonOptions {
            tvdb_season_id: Some(30272),
            ..SeasonOptions::default()
        };
        metadata
            .fetch_season(Ref::tvdb(81189), 1, &season_opts)
            .await
            .unwrap();
        assert_eq!(env.relay.hits("/tmdb/movies/603").len(), 1);
        assert_eq!(env.relay.hits("/tvdb/series/81189/extended").len(), 1);
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 1);

        // Subscribe to events to capture PassFailures ActivityRecord.
        let mut rx = env.state.events.subscribe_all();
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"refresh_all": true}),
                json!({"snoozed": 1}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok);

        // Movie 603 and TVDB 81189 + Season 1 (30272) were fetched from the
        // relay again, bypassing the warm cache entries above.
        assert_eq!(env.relay.hits("/tmdb/movies/603").len(), 2);
        assert_eq!(env.relay.hits("/tvdb/series/81189/extended").len(), 2);
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 2);

        let evt = loop {
            let evt = rx.try_recv().expect("expected an activity event");
            if evt.topic == "activity.record" && evt.payload["kind"] == "job.failed" {
                break evt;
            }
        };
        assert_eq!(evt.topic, "activity.record");
        assert_eq!(evt.payload["kind"], "job.failed");
        assert_eq!(evt.payload["actor_id"], "metadata_refresh");
        assert_eq!(evt.payload["metadata"]["total"], 3);
        assert_eq!(evt.payload["metadata"]["succeeded"], 2);
        assert_eq!(evt.payload["metadata"]["failed"], 1);
        assert_eq!(
            evt.payload["metadata"]["sample_failures"][0]["media_item_id"],
            broken_id.to_string()
        );
    }
}

#[tokio::test]
async fn metadata_refresh_fills_the_tvdb_id_from_tmdb_external_ids() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 1396, TRUE, '{TS}', '{TS}')"
        )])
        .await;

        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": show_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, Some(81189), "{backend:?}");
        // Filling the free cross-reference does not switch the provider's
        // provenance, so discovery does not run.
        assert_eq!(row.metadata_source, None, "{backend:?}");
        assert_eq!(row.tmdb_id, Some(1396), "{backend:?}");

        assert!(env.relay.hits("/tvdb/search").is_empty(), "{backend:?}");
        assert!(
            env.relay.hits("/tvdb/series/81189/extended").is_empty(),
            "{backend:?}"
        );
    }
}

async fn refresh_show(env: &Env, show_id: Uuid) -> mydia_library::entities::media_items::Model {
    let worker =
        MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
    let outcome = worker
        .perform(&dummy_job(
            METADATA_REFRESH.name,
            json!({"media_item_id": show_id.to_string()}),
            json!({}),
        ))
        .await;
    assert_eq!(outcome, Outcome::Ok);
    env.library()
        .item_for(&system_principal(), show_id)
        .await
        .unwrap()
}

/// `Refresh.write_metadata/5`: the fetched provider id goes into the attrs and
/// `ExternalIds.put_free_ids/3` fills the other provider from the metadata's
/// cross-reference whenever the attrs lack it, so a free cross-reference
/// replaces a stored id of the other provider. An id another item owns is
/// reported and the stored id stays.
#[tokio::test]
async fn metadata_refresh_replaces_a_stored_other_provider_id_with_a_free_cross_reference() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        let rival_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 1396, 999, 'tmdb', TRUE, '{TS}', '{TS}')"
        )])
        .await;
        let refreshed = refresh_show(&env, show_id).await;
        assert_eq!(
            refreshed.tvdb_id,
            Some(81189),
            "{backend:?}: free xref wins"
        );
        assert_eq!(refreshed.tmdb_id, Some(1396), "{backend:?}");

        // Another show owns the cross-reference: the stored id stays.
        env.sql(&[
            format!("UPDATE media_items SET tvdb_id = 999 WHERE id = '{show_id}'"),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, monitored, inserted_at, updated_at) \
                 VALUES ('{rival_id}', 'tv_show', 'Rival', 81189, TRUE, '{TS}', '{TS}')"
            ),
        ])
        .await;
        let refreshed = refresh_show(&env, show_id).await;
        assert_eq!(
            refreshed.tvdb_id,
            Some(999),
            "{backend:?}: owned xref is left out"
        );
    }
}

/// `Refresh.identity_attrs/1` writes `metadata.imdb_id` as is, a nil
/// included: a refresh whose metadata has no `IMDb` id clears the stored one.
#[tokio::test]
async fn metadata_refresh_writes_the_fetched_imdb_id_even_when_nil() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, imdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 1396, 'tt0000001', TRUE, '{TS}', '{TS}')"
        )])
        .await;
        let mut tmdb_show: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/relay/tmdb/tv/shows/1396.json")).unwrap();
        tmdb_show["external_ids"] = json!({"tvdb_id": 81189});
        env.relay.answer("/tmdb/tv/shows/1396", tmdb_show);

        let refreshed = refresh_show(&env, show_id).await;
        assert_eq!(refreshed.imdb_id, None, "{backend:?}");
        assert_eq!(refreshed.tvdb_id, Some(81189), "{backend:?}");
    }
}

#[tokio::test]
async fn episode_fetch_discovers_the_tvdb_id_for_a_tmdb_only_show() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, 1396, TRUE, '{TS}', '{TS}')"
        )])
        .await;

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                EPISODE_FETCH.name,
                json!({"media_item_id": show_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, Some(81189), "{backend:?}");
        assert_eq!(row.metadata_source.as_deref(), Some("tvdb"), "{backend:?}");

        assert_eq!(env.relay.hits("/tvdb/search").len(), 1, "{backend:?}");
        assert_eq!(
            env.relay.hits("/tvdb/series/81189/extended").len(),
            1,
            "{backend:?}"
        );
        assert!(
            !env.relay.hits("/tvdb/seasons/30272/extended").is_empty(),
            "{backend:?}"
        );
        // Seasons and episodes came from TVDB, not the TMDB id's seasons.
        assert!(
            env.relay.hits("/tmdb/tv/shows/1396/1").is_empty(),
            "{backend:?}"
        );
        assert!(
            env.relay.hits("/tmdb/tv/shows/1396/0").is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn tvdb_id_discovery_leaves_sourced_shows_and_unmatched_searches_alone() {
    for backend in backends() {
        // A show with an explicit metadata_source is not switched: it keeps
        // TMDB provenance, though the free cross-reference id is still filled
        // from the TMDB metadata.
        let env = Env::new(backend).await;
        let sourced = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, metadata_source, monitored, inserted_at, updated_at) \
             VALUES ('{sourced}', 'tv_show', 'Breaking Bad', 2008, 1396, 'tmdb', TRUE, '{TS}', '{TS}')"
        )])
        .await;
        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": sourced.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let row = env
            .library()
            .item_for(&system_principal(), sourced)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, Some(81189), "{backend:?}");
        assert_eq!(row.metadata_source.as_deref(), Some("tmdb"), "{backend:?}");
        assert!(env.relay.hits("/tvdb/search").is_empty(), "{backend:?}");
        assert!(env.relay.hits("/tvdb/series/81189/extended").is_empty());

        // A show that already has a tvdb_id keeps it and refreshes from TVDB
        // without running discovery.
        let env = Env::new(backend).await;
        let known_tvdb = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, tvdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{known_tvdb}', 'tv_show', 'Breaking Bad', 2008, 1396, 81189, TRUE, '{TS}', '{TS}')"
        )])
        .await;
        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": known_tvdb.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let row = env
            .library()
            .item_for(&system_principal(), known_tvdb)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, Some(81189), "{backend:?}");
        assert_eq!(row.metadata_source, None, "{backend:?}");
        assert!(env.relay.hits("/tvdb/search").is_empty(), "{backend:?}");
        assert_eq!(
            env.relay.hits("/tvdb/series/81189/extended").len(),
            1,
            "{backend:?}"
        );

        // An empty TVDB title search (retried without a year) leaves the show
        // unchanged on TMDB.
        let env = Env::new(backend).await;
        let unmatched = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, tmdb_id, monitored, inserted_at, updated_at) \
             VALUES ('{unmatched}', 'tv_show', 'Breaking Bad', 2008, 1396, TRUE, '{TS}', '{TS}')"
        )])
        .await;
        // The TMDB record carries no TVDB cross-reference, so discovery runs.
        let mut tmdb_show: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/relay/tmdb/tv/shows/1396.json")).unwrap();
        tmdb_show["external_ids"]["tvdb_id"] = serde_json::Value::Null;
        env.relay.answer("/tmdb/tv/shows/1396", tmdb_show);
        env.relay
            .answer("/tvdb/search", json!({"status": "success", "data": []}));
        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": unmatched.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let row = env
            .library()
            .item_for(&system_principal(), unmatched)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, None, "{backend:?}");
        assert_eq!(row.metadata_source, None, "{backend:?}");
        // The refreshed year qualifies the first search; an empty result
        // retries without the year.
        assert_eq!(env.relay.hits("/tvdb/search").len(), 2, "{backend:?}");
        assert!(
            env.relay.hits("/tvdb/series/81189/extended").is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn metadata_refresh_recovers_a_missing_provider_id_by_scored_title_match() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{movie_id}', 'movie', 'The Matrix', 1999, TRUE, '{TS}', '{TS}')"
        )])
        .await;
        // The first hit is the sequel; Elixir scores the results and picks the
        // exact title/year match instead of taking the first result.
        env.relay.answer(
            "/tmdb/movies/search",
            json!({
                "page": 1,
                "total_pages": 1,
                "total_results": 2,
                "results": [
                    {
                        "id": 604,
                        "title": "The Matrix Reloaded",
                        "release_date": "2003-05-15"
                    },
                    {
                        "id": 603,
                        "title": "The Matrix",
                        "release_date": "1999-03-30"
                    }
                ]
            }),
        );

        let mut rx = env.state.events.subscribe_all();
        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": movie_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), movie_id)
            .await
            .unwrap();
        assert_eq!(row.tmdb_id, Some(603), "{backend:?}");
        assert_eq!(row.title, "The Matrix", "{backend:?}");
        let search_hits = env.relay.hits("/tmdb/movies/search");
        assert_eq!(search_hits.len(), 1, "{backend:?}");
        assert_eq!(search_hits[0].param("year"), Some("1999"), "{backend:?}");
        assert!(env.relay.hits("/tmdb/movies/604").is_empty(), "{backend:?}");
        assert_eq!(env.relay.hits("/tmdb/movies/603").len(), 1, "{backend:?}");

        let recovered = loop {
            let evt = rx.try_recv().expect("expected an activity event");
            if evt.topic == "activity.record"
                && evt.payload["kind"] == "media_item.updated"
                && evt.payload["metadata"]["reason"] == "Provider ID recovered"
            {
                break evt;
            }
        };
        assert_eq!(recovered.payload["metadata"]["title"], "The Matrix");
    }
}

#[tokio::test]
async fn metadata_refresh_retries_title_recovery_without_the_year() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{movie_id}', 'movie', 'The Matrix', 1999, TRUE, '{TS}', '{TS}')"
        )])
        .await;
        env.relay.answer_query(
            "/tmdb/movies/search",
            "year",
            "1999",
            json!({
                "page": 1,
                "total_pages": 1,
                "total_results": 0,
                "results": []
            }),
        );

        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": movie_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), movie_id)
            .await
            .unwrap();
        assert_eq!(row.tmdb_id, Some(603), "{backend:?}");
        let search_hits = env.relay.hits("/tmdb/movies/search");
        assert_eq!(search_hits.len(), 2, "{backend:?}");
        assert_eq!(search_hits[0].param("year"), Some("1999"), "{backend:?}");
        assert_eq!(search_hits[1].param("year"), None, "{backend:?}");
    }
}

#[tokio::test]
async fn metadata_refresh_title_recovery_reports_missing_provider_id_when_unmatched() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{movie_id}', 'movie', 'No Match Anywhere', 1999, TRUE, '{TS}', '{TS}')"
        )])
        .await;
        env.relay.answer(
            "/tmdb/movies/search",
            json!({
                "page": 1,
                "total_pages": 1,
                "total_results": 0,
                "results": []
            }),
        );

        let worker =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": movie_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Error("missing_provider_id".to_owned()));
        let row = env
            .library()
            .item_for(&system_principal(), movie_id)
            .await
            .unwrap();
        assert_eq!(row.tmdb_id, None, "{backend:?}");
        assert_eq!(row.title, "No Match Anywhere", "{backend:?}");
    }
}

#[tokio::test]
async fn episode_fetch_recovers_a_missing_provider_id_by_title_search() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 2008, TRUE, '{TS}', '{TS}')"
        )])
        .await;

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                EPISODE_FETCH.name,
                json!({"media_item_id": show_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.tvdb_id, Some(81189), "{backend:?}");
        assert_eq!(row.metadata_source.as_deref(), Some("tvdb"), "{backend:?}");
        let search_hits = env.relay.hits("/tvdb/search");
        assert_eq!(search_hits.len(), 1, "{backend:?}");
        assert_eq!(search_hits[0].param("year"), Some("2008"), "{backend:?}");
        assert!(
            !env.relay.hits("/tvdb/seasons/30272/extended").is_empty(),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn episode_fetch_includes_specials_from_season_zero() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', TRUE, '{TS}', '{TS}')"
        )])
        .await;

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                EPISODE_FETCH.name,
                json!({"media_item_id": show_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        // Season 0 is fetched like any other season.
        assert_eq!(
            env.relay.hits("/tvdb/seasons/30271/extended").len(),
            1,
            "{backend:?}"
        );
        let episodes = env
            .library()
            .show_episodes(&[show_id])
            .await
            .unwrap()
            .remove(&show_id)
            .unwrap_or_default();
        let coords: Vec<(i32, i32, Option<String>)> = episodes
            .iter()
            .map(|e| (e.season_number, e.episode_number, e.title.clone()))
            .collect();
        assert_eq!(
            coords,
            vec![
                (0, 1, Some("Special".to_owned())),
                (1, 1, Some("Pilot".to_owned())),
                (1, 2, Some("Cat's in the Bag...".to_owned())),
            ],
            "{backend:?}"
        );
        // A special is not monitored by default, as `Monitoring.should_monitor_new_episode?/2`.
        assert_eq!(episodes[0].monitored, Some(false), "{backend:?}");
        assert_eq!(episodes[1].monitored, Some(true), "{backend:?}");
    }
}

#[tokio::test]
async fn episode_fetch_keeps_a_partial_result_on_the_final_attempt() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', TRUE, '{TS}', '{TS}')"
        )])
        .await;
        // Season 1 fails; the specials still fetch.
        env.relay.fail("/tvdb/seasons/30272/extended", 503);

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let mut rx = env.state.events.subscribe_all();
        let args = json!({"media_item_id": show_id.to_string()});

        // Any attempt before the last asks for the retry.
        let outcome = worker
            .perform(&dummy_job(EPISODE_FETCH.name, args.clone(), json!({})))
            .await;
        assert_eq!(
            outcome,
            Outcome::Error("partial_refresh".to_owned()),
            "{backend:?}"
        );
        // Both seasons were attempted, the episode that arrived was kept and
        // `seasons_refreshed_at` stays unstamped so the retry refetches season 1.
        assert_eq!(
            env.relay.hits("/tvdb/seasons/30271/extended").len(),
            1,
            "{backend:?}"
        );
        assert_eq!(
            env.relay.hits("/tvdb/seasons/30272/extended").len(),
            4,
            "{backend:?}"
        );
        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.seasons_refreshed_at, None, "{backend:?}");
        let episodes = env
            .library()
            .show_episodes(&[show_id])
            .await
            .unwrap()
            .remove(&show_id)
            .unwrap_or_default();
        let coords: Vec<(i32, i32)> = episodes
            .iter()
            .map(|e| (e.season_number, e.episode_number))
            .collect();
        assert_eq!(coords, vec![(0, 1)], "{backend:?}");
        let mut refreshed_events = 0;
        while let Ok(evt) = rx.try_recv() {
            if evt.topic == "activity.record"
                && evt.payload["kind"] == "media_item.episodes_refreshed"
            {
                refreshed_events += 1;
            }
        }
        assert_eq!(refreshed_events, 0, "{backend:?}");

        // The last attempt keeps the partial result, reports the refresh and
        // still leaves the timestamp unstamped.
        let mut final_job = dummy_job(EPISODE_FETCH.name, args, json!({}));
        final_job.attempt = final_job.max_attempts;
        let outcome = worker.perform(&final_job).await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");

        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.seasons_refreshed_at, None, "{backend:?}");
        let episodes = env
            .library()
            .show_episodes(&[show_id])
            .await
            .unwrap()
            .remove(&show_id)
            .unwrap_or_default();
        let coords: Vec<(i32, i32)> = episodes
            .iter()
            .map(|e| (e.season_number, e.episode_number))
            .collect();
        assert_eq!(coords, vec![(0, 1)], "{backend:?}");
        let mut refreshed_events = 0;
        while let Ok(evt) = rx.try_recv() {
            if evt.topic == "activity.record"
                && evt.payload["kind"] == "media_item.episodes_refreshed"
            {
                refreshed_events += 1;
                assert_eq!(evt.payload["metadata"]["episode_count"], 1, "{backend:?}");
            }
        }
        assert_eq!(refreshed_events, 1, "{backend:?}");
    }
}

/// `EpisodeSync.create_episodes_for_season/3` fetches a TVDB season through
/// `fetch_season_by_ref_cached/4`, which refuses a season without a
/// `tvdb_season_id`: the season counts as failed, so `seasons_refreshed_at`
/// stays unstamped and the job asks for a retry.
#[tokio::test]
async fn episode_fetch_counts_a_tvdb_season_without_a_season_id_as_failed() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let show_id = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', TRUE, '{TS}', '{TS}')"
        )])
        .await;
        // The official season 1 is listed without its TVDB season id.
        let mut series: serde_json::Value = serde_json::from_str(include_str!(
            "fixtures/relay/tvdb/series/81189/extended.json"
        ))
        .unwrap();
        for season in series["data"]["seasons"].as_array_mut().unwrap() {
            if season["number"] == 1 && season["type"]["type"] == "official" {
                season.as_object_mut().unwrap().remove("id");
            }
        }
        env.relay.answer("/tvdb/series/81189/extended", series);

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let outcome = worker
            .perform(&dummy_job(
                EPISODE_FETCH.name,
                json!({"media_item_id": show_id.to_string()}),
                json!({}),
            ))
            .await;
        assert_eq!(
            outcome,
            Outcome::Error("partial_refresh".to_owned()),
            "{backend:?}"
        );
        // Season 1 never reaches the relay; the specials still fetch.
        assert!(
            env.relay.hits("/tvdb/seasons/30272/extended").is_empty(),
            "{backend:?}"
        );
        assert_eq!(
            env.relay.hits("/tvdb/seasons/30271/extended").len(),
            1,
            "{backend:?}"
        );
        let row = env
            .library()
            .item_for(&system_principal(), show_id)
            .await
            .unwrap();
        assert_eq!(row.seasons_refreshed_at, None, "{backend:?}");
        let coords: Vec<(i32, i32)> = env
            .library()
            .show_episodes(&[show_id])
            .await
            .unwrap()
            .remove(&show_id)
            .unwrap_or_default()
            .iter()
            .map(|e| (e.season_number, e.episode_number))
            .collect();
        assert_eq!(coords, vec![(0, 1)], "{backend:?}");
    }
}

#[tokio::test]
async fn airing_episode_refresh_selects_due_seasons_and_enforces_scope_and_jitter() {
    assert!(placeholder::is_title(Some("TBA ")));
    assert!(placeholder::is_title(Some("Episode 8")));
    assert!(!placeholder::is_title(Some("Pilot")));
    assert!(placeholder::is_overview(Some("TBC")));
    assert!(placeholder::is_still(Some("  ")));

    for backend in backends() {
        let env = Env::new(backend).await;
        let today: NaiveDate = now().date_naive(); // 2026-12-16
        let hot_show = Uuid::new_v4();
        let warm_show = Uuid::new_v4();
        let unmonitored_show = Uuid::new_v4();

        let ep_hot = Uuid::new_v4();
        let ep_warm_overview = Uuid::new_v4();
        let ep_warm_numbered = Uuid::new_v4();
        let ep_unmonitored = Uuid::new_v4();

        let d_today = today.format("%Y-%m-%d").to_string();
        let d_minus_5 = (today - Duration::days(5)).format("%Y-%m-%d").to_string();
        let d_plus_4 = (today + Duration::days(4)).format("%Y-%m-%d").to_string();

        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{hot_show}', 'tv_show', 'Hot Show', 81189, 'tvdb', TRUE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{warm_show}', 'tv_show', 'Warm Show', 1396, 'tmdb', TRUE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{unmonitored_show}', 'tv_show', 'Unmonitored Show', 99999, 'tvdb', FALSE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, inserted_at, updated_at) \
                 VALUES ('{ep_hot}', '{hot_show}', 1, 1, 'TBA ', '{d_today}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, metadata, inserted_at, updated_at) \
                 VALUES ('{ep_warm_overview}', '{warm_show}', 1, 1, 'Aired Ep', '{d_minus_5}', '{{\"overview\":\"TBD\",\"still_path\":\"/x.jpg\"}}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, inserted_at, updated_at) \
                 VALUES ('{ep_warm_numbered}', '{warm_show}', 2, 1, 'Episode 1', '{d_plus_4}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, air_date, inserted_at, updated_at) \
                 VALUES ('{ep_unmonitored}', '{unmonitored_show}', 1, 1, 'TBA', '{d_today}', '{TS}', '{TS}')"
            ),
        ])
        .await;

        let hot_due = due_airing_seasons(&env.library(), today, AiringScope::Hot)
            .await
            .unwrap();
        assert_eq!(hot_due.len(), 1);
        assert_eq!(hot_due[0].0.id.0, hot_show);
        assert_eq!(hot_due[0].1, vec![1]);

        let all_due = due_airing_seasons(&env.library(), today, AiringScope::All)
            .await
            .unwrap();
        assert_eq!(all_due.len(), 2);
        assert_eq!(all_due[0].0.id.0, hot_show);
        assert_eq!(all_due[0].1, vec![1]);
        assert_eq!(all_due[1].0.id.0, warm_show);
        assert_eq!(all_due[1].1, vec![1, 2]);

        let worker = AiringEpisodeRefreshWorker::new(
            env.metadata(),
            env.library(),
            env.state.events.clone(),
            env.clock.clone(),
        );
        // Unknown scope cancels.
        assert!(matches!(
            worker
                .perform(&dummy_job(
                    AIRING_EPISODE_REFRESH.name,
                    json!({"scope": "bogus"}),
                    json!({})
                ))
                .await,
            Outcome::Cancel(_)
        ));
        // First run snoozes 1..=900s.
        assert!(matches!(
            worker
                .perform(&dummy_job(
                    AIRING_EPISODE_REFRESH.name,
                    json!({"scope": "hot"}),
                    json!({})
                ))
                .await,
            Outcome::Snooze(s) if (1..=900).contains(&s)
        ));
        // A stale season cache entry must not hide provider changes: the
        // airing refresh invalidates season 1 before fetching it.
        let metadata = env.metadata();
        let season_opts = SeasonOptions {
            tvdb_season_id: Some(30272),
            ..SeasonOptions::default()
        };
        metadata
            .fetch_season(Ref::tvdb(81189), 1, &season_opts)
            .await
            .unwrap();
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 1);

        // Snoozed hot run fetches season 1 (30272) for TVDB 81189.
        assert_eq!(
            worker
                .perform(&dummy_job(
                    AIRING_EPISODE_REFRESH.name,
                    json!({"scope": "hot"}),
                    json!({"snoozed": 1})
                ))
                .await,
            Outcome::Ok
        );
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 2);

        // Non-refresh season reads stay cached after the refresh.
        metadata
            .fetch_season(Ref::tvdb(81189), 1, &season_opts)
            .await
            .unwrap();
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 2);
    }
}

#[tokio::test]
async fn content_rating_fetch_and_age_backfill_walk_unrated_items_and_retry_relay_errors() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let unrated = Uuid::new_v4();
        let rated_no_age = Uuid::new_v4();

        let empty_meta = json!({"provider_id": "603", "provider": "tmdb"}).to_string();
        let pg13_meta = json!({"provider_id": "604", "content_rating": "PG-13"}).to_string();

        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata, inserted_at, updated_at) \
                 VALUES ('{unrated}', 'movie', 'The Matrix', 603, '{empty_meta}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata, inserted_at, updated_at) \
                 VALUES ('{rated_no_age}', 'movie', 'Rated Movie', 604, '{pg13_meta}', '{TS}', '{TS}')"
            ),
        ])
        .await;

        let fetch_worker = ContentRatingFetchWorker::new(env.metadata(), env.library());
        let mut j = dummy_job(CONTENT_RATING_FETCH.name, json!({"delay_ms": 0}), json!({}));
        j.attempt = 2;
        assert_eq!(fetch_worker.backoff(&j), 600);

        // Relay failure causes Outcome::Error so Oban retries.
        env.relay.fail("/tmdb/movies/603", 503);
        assert!(matches!(
            fetch_worker.perform(&j).await,
            Outcome::Error(msg) if msg.contains("relay_errors: 1")
        ));

        // Relay recovery allows Outcome::Ok.
        env.relay.heal("/tmdb/movies/603");
        assert_eq!(fetch_worker.perform(&j).await, Outcome::Ok);
        assert_eq!(env.relay.hits("/tmdb/movies/603").len(), 5);

        let age_worker = ContentRatingAgeBackfillWorker::new(env.library());
        assert_eq!(
            age_worker
                .perform(&dummy_job(
                    CONTENT_RATING_AGE_BACKFILL.name,
                    json!({"batch_size": 10}),
                    json!({})
                ))
                .await,
            Outcome::Ok
        );
    }
}

/// A title its provider deleted: the relay's 404 is a definite answer, so the
/// jobs neither retry nor fail, and the item keeps what is stored.
#[tokio::test]
async fn a_title_the_provider_deleted_is_not_a_transient_failure() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let gone = Uuid::new_v4();
        let gone_show = Uuid::new_v4();
        let other = Uuid::new_v4();
        let stored = json!({"provider_id": "990001", "overview": "A lighthouse."}).to_string();
        let blank = json!({"provider_id": "603"}).to_string();
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, metadata, monitored, inserted_at, updated_at) \
                 VALUES ('{gone}', 'movie', 'Copper Lantern', 990001, 'tmdb', '{stored}', TRUE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, monitored, inserted_at, updated_at) \
                 VALUES ('{gone_show}', 'tv_show', 'Harbor Lights', 990002, 'tvdb', FALSE, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, metadata_source, metadata, monitored, inserted_at, updated_at) \
                 VALUES ('{other}', 'movie', 'Paper Lanterns', 603, 'tmdb', '{blank}', TRUE, '{TS}', '{TS}')"
            ),
        ])
        .await;

        // The rating pass skips the deleted title and fills the other one.
        let ratings = ContentRatingFetchWorker::new(env.metadata(), env.library());
        let pass = dummy_job(CONTENT_RATING_FETCH.name, json!({"delay_ms": 0}), json!({}));
        assert_eq!(ratings.perform(&pass).await, Outcome::Ok);
        let item = env
            .library()
            .item_for(&system_principal(), other)
            .await
            .unwrap();
        assert!(item.content_rating_age.is_some());

        let refresh =
            MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
        let one = |id: Uuid| {
            dummy_job(
                METADATA_REFRESH.name,
                json!({"media_item_id": id.to_string()}),
                json!({}),
            )
        };
        assert_eq!(
            refresh.perform(&one(gone)).await,
            Outcome::Cancel("Media not found: 990001".to_owned())
        );
        let episodes =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
        assert_eq!(
            episodes.perform(&one(gone_show)).await,
            Outcome::Cancel("TVDB series not found: 990002".to_owned())
        );
        let item = env
            .library()
            .item_for(&system_principal(), gone)
            .await
            .unwrap();
        assert_eq!(item.title, "Copper Lantern");
        assert_eq!(item.tmdb_id, Some(990_001));
        assert!(item.metadata.unwrap().contains("A lighthouse."));

        // An outage, a rate limit or a dead relay still fails, to be retried.
        for status in [429, 500, 503] {
            env.relay.fail("/tmdb/movies/990001", status);
            assert!(
                matches!(refresh.perform(&one(gone)).await, Outcome::Error(_)),
                "{status}"
            );
            assert!(
                matches!(ratings.perform(&pass).await, Outcome::Error(_)),
                "{status}"
            );
        }
    }
}

#[tokio::test]
async fn episode_fetch_discards_missing_or_movie_fetches_seasons_and_checks_pending() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let movie_id = Uuid::new_v4();
        let show_id = Uuid::new_v4();

        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, tmdb_id, inserted_at, updated_at) \
                 VALUES ('{movie_id}', 'movie', 'Not A Show', 603, '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, inserted_at, updated_at) \
                 VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', '{TS}', '{TS}')"
            ),
        ])
        .await;

        let inserted = enqueue_episode_fetch(&env.jobs, show_id, Some("missing"), true)
            .await
            .unwrap();
        assert!(!inserted.conflict);
        // Duplicate pending job for same show conflicts.
        let dup = enqueue_episode_fetch(&env.jobs, show_id, Some("all"), false)
            .await
            .unwrap();
        assert!(dup.conflict);
        assert!(episode_fetch_pending(&env.jobs, show_id).await.unwrap());
        assert!(!episode_fetch_pending(&env.jobs, movie_id).await.unwrap());

        let worker =
            EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());

        // Movie discards cleanly.
        assert_eq!(
            worker
                .perform(&dummy_job(
                    EPISODE_FETCH.name,
                    json!({"media_item_id": movie_id.to_string()}),
                    json!({})
                ))
                .await,
            Outcome::Discard("not_found".to_owned())
        );

        // Warm both caches the worker will read; EpisodeFetch fetches the
        // show uncached and invalidates the season before refreshing it.
        let metadata = env.metadata();
        let show_opts = FetchOptions {
            media_type: Some(MediaKind::TvShow),
            append_to_response: Some(default_append_to_response(MediaKind::TvShow)),
            ..FetchOptions::default()
        };
        metadata.fetch(Ref::tvdb(81189), &show_opts).await.unwrap();
        let season_opts = SeasonOptions {
            tvdb_season_id: Some(30272),
            ..SeasonOptions::default()
        };
        metadata
            .fetch_season(Ref::tvdb(81189), 1, &season_opts)
            .await
            .unwrap();
        assert_eq!(env.relay.hits("/tvdb/series/81189/extended").len(), 1);
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 1);

        // Drive the queued job through Engine to completion.
        let mut rx = env.state.events.subscribe_all();
        let engine = Engine::builder(env.jobs.as_ref().clone())
            .config(JobsConfig::default())
            .events(env.state.events.clone())
            .workers(vec![Arc::new(EpisodeFetchWorker::new(
                env.metadata(),
                env.library(),
                env.state.events.clone(),
            )) as Arc<dyn Worker>])
            .manual()
            .build()
            .unwrap();
        engine.start().await.unwrap();
        let ran = engine.run_once("media").await.unwrap();
        assert_eq!(ran.len(), 1);
        assert_eq!(ran[0].1, JobState::Completed);
        assert!(!episode_fetch_pending(&env.jobs, show_id).await.unwrap());

        assert_eq!(env.relay.hits("/tvdb/series/81189/extended").len(), 2);
        assert_eq!(env.relay.hits("/tvdb/seasons/30272/extended").len(), 2);

        let mut saw_refreshed = false;
        while let Ok(evt) = rx.try_recv() {
            if evt.topic == "activity.record"
                && evt.payload["kind"] == "media_item.episodes_refreshed"
            {
                saw_refreshed = true;
                assert_eq!(evt.payload["actor_id"], "episode_fetch");
                assert_eq!(evt.payload["resource_id"], show_id.to_string());
            }
        }
        assert!(saw_refreshed);
    }
}

/// A show `refreshed_hours_ago` with `status` (`None`: no metadata, so airing),
/// holding one episode, for the season-refresh throttle tests.
async fn throttled_show(env: &Env, status: Option<&str>, refreshed_hours_ago: i64) -> Uuid {
    let show_id = Uuid::new_v4();
    let refreshed = (now() - Duration::hours(refreshed_hours_ago)).format("%Y-%m-%dT%H:%M:%SZ");
    let metadata = status.map_or_else(
        || "NULL".to_owned(),
        |s| format!("'{{\"status\":\"{s}\"}}'"),
    );
    env.sql(&[
        format!(
            "INSERT INTO media_items (id, type, title, tvdb_id, metadata_source, metadata, seasons_refreshed_at, monitored, inserted_at, updated_at) \
             VALUES ('{show_id}', 'tv_show', 'Breaking Bad', 81189, 'tvdb', {metadata}, '{refreshed}', TRUE, '{TS}', '{TS}')"
        ),
        format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, inserted_at, updated_at) \
             VALUES ('{}', '{show_id}', 1, 1, 'Existing', '{TS}', '{TS}')",
            Uuid::new_v4()
        ),
    ])
    .await;
    show_id
}

/// The throttle cases: (show status, hours since `seasons_refreshed_at`,
/// skipped). `EpisodeSync.should_skip_season_refresh?/1` uses 24 h for an
/// airing show and 168 h for an ended (or cancelled) one.
const THROTTLE_CASES: [(Option<&str>, i64, bool); 6] = [
    (None, 23, true),
    (None, 25, false),
    (Some("Returning Series"), 23, true),
    (Some("Ended"), 167, true),
    (Some("Ended"), 169, false),
    (Some("Canceled"), 100, true),
];

/// `EpisodeFetch` → `Media.fetch_episodes_for_new_show/2` →
/// `EpisodeSync.refresh_episodes_for_tv_show/2` without `force: true`: a show
/// inside its refresh threshold is not re-read, and the job reports the
/// episodes it already has.
#[tokio::test]
async fn episode_fetch_skips_a_show_inside_its_season_refresh_threshold() {
    for backend in backends() {
        for (status, hours, skipped) in THROTTLE_CASES {
            let env = Env::new(backend).await;
            let show_id = throttled_show(&env, status, hours).await;
            let mut rx = env.state.events.subscribe_all();
            let worker =
                EpisodeFetchWorker::new(env.metadata(), env.library(), env.state.events.clone());
            let outcome = worker
                .perform(&dummy_job(
                    EPISODE_FETCH.name,
                    json!({"media_item_id": show_id.to_string()}),
                    json!({}),
                ))
                .await;
            let case = format!("{backend:?} {status:?} {hours}h");
            assert_eq!(outcome, Outcome::Ok, "{case}");

            let show_hits = env.relay.hits("/tvdb/series/81189/extended").len();
            let season_hits = env.relay.hits("/tvdb/seasons/30272/extended").len();
            let episodes = env
                .library()
                .show_episodes(&[show_id])
                .await
                .unwrap()
                .remove(&show_id)
                .unwrap_or_default();
            let mut count = None;
            while let Ok(evt) = rx.try_recv() {
                if evt.topic == "activity.record"
                    && evt.payload["kind"] == "media_item.episodes_refreshed"
                {
                    count = evt.payload["metadata"]["episode_count"].as_u64();
                }
            }
            if skipped {
                assert_eq!((show_hits, season_hits), (0, 0), "{case}");
                assert_eq!(episodes.len(), 1, "{case}");
                assert_eq!(count, Some(1), "{case}: existing episode count");
            } else {
                assert_eq!((show_hits, season_hits), (1, 1), "{case}");
                assert_eq!(episodes.len(), 3, "{case}");
                assert_eq!(count, Some(3), "{case}: fetched episode count");
            }
        }
    }
}

/// A refresh someone asked for (`"force": true`) re-reads the seasons of a show
/// inside its threshold, which the scheduled refresh leaves alone.
#[tokio::test]
async fn a_forced_metadata_refresh_ignores_the_season_refresh_threshold() {
    for backend in backends() {
        for (force, season_hits) in [(false, 0), (true, 1)] {
            let env = Env::new(backend).await;
            let show_id = throttled_show(&env, None, 1).await;
            let worker =
                MetadataRefreshWorker::new(env.metadata(), env.library(), env.state.events.clone());
            let outcome = worker
                .perform(&dummy_job(
                    METADATA_REFRESH.name,
                    json!({"media_item_id": show_id.to_string(), "force": force}),
                    json!({}),
                ))
                .await;
            assert_eq!(outcome, Outcome::Ok, "{backend:?} {force}");
            assert_eq!(
                env.relay.hits("/tvdb/seasons/30272/extended").len(),
                season_hits,
                "{backend:?} {force}"
            );
        }
    }
}

/// `Media.fetch_episodes_for_new_show/2` run inline: the same throttle, and
/// the count it returns is the existing episodes' when skipped.
#[tokio::test]
async fn fetch_episodes_inline_skips_a_show_inside_its_season_refresh_threshold() {
    for backend in backends() {
        for (status, hours, skipped) in THROTTLE_CASES {
            let env = Env::new(backend).await;
            let show_id = throttled_show(&env, status, hours).await;
            let count = fetch_episodes_inline(&env.metadata(), &env.library(), show_id, "all")
                .await
                .unwrap();
            let case = format!("{backend:?} {status:?} {hours}h");
            let show_hits = env.relay.hits("/tvdb/series/81189/extended").len();
            let season_hits = env.relay.hits("/tvdb/seasons/30272/extended").len();
            if skipped {
                assert_eq!(count, 1, "{case}");
                assert_eq!((show_hits, season_hits), (0, 0), "{case}");
            } else {
                assert_eq!(count, 3, "{case}");
                assert_eq!((show_hits, season_hits), (1, 1), "{case}");
            }
        }
    }
}
