//! Indexer configs, tracker rules, sightings and search backoff on both
//! backends.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Duration, TimeZone as _, Utc};
use mydia_config::{LoadOptions, SettingsRegistry, load_with_validators};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput, TrackerRuleInput};
use mydia_indexers::hooks::TrackerGrabRecency;
use mydia_indexers::model::{SearchResult, TrackerTerms};
use mydia_indexers::{IndexersFeature, IndexersService, backoff, sightings};

fn indexer_input(name: &str, base_url: &str) -> IndexerConfigInput {
    IndexerConfigInput {
        name: Some(name.to_owned()),
        kind: Some("prowlarr".to_owned()),
        base_url: Some(base_url.to_owned()),
        api_key: Some("secret".to_owned()),
        ..IndexerConfigInput::default()
    }
}

#[tokio::test]
async fn indexer_configs_crud_and_validation() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());

        // Validation mirrors `IndexerConfig.changeset/2`.
        let err = store
            .create_indexer(IndexerConfigInput::default())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("name"), "{backend:?}: {err}");

        let err = store
            .create_indexer(IndexerConfigInput {
                name: Some("Bad".to_owned()),
                kind: Some("nope".to_owned()),
                base_url: Some("http://localhost".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("type must be one of"), "{err}");

        let err = store
            .create_indexer(IndexerConfigInput {
                name: Some("NoUrl".to_owned()),
                kind: Some("prowlarr".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("base_url is required"), "{err}");

        let err = store
            .create_indexer(IndexerConfigInput {
                name: Some("BadUrl".to_owned()),
                kind: Some("prowlarr".to_owned()),
                base_url: Some("ftp://example.com".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("http or https"), "{err}");

        // URL normalization and Newznab api_path default.
        let created = store
            .create_indexer(IndexerConfigInput {
                name: Some("NZB".to_owned()),
                kind: Some("newznab".to_owned()),
                base_url: Some(" 192.168.1.5:5076/ ".to_owned()),
                api_key: Some("key".to_owned()),
                connection_settings: Some(serde_json::json!({"api_path": "custom/api"})),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(created.base_url.as_deref(), Some("http://192.168.1.5:5076"));
        assert_eq!(created.api_path(), "/custom/api");
        assert!(created.enabled);
        assert_eq!(created.priority, 1);

        let duplicate = store
            .create_indexer(indexer_input("NZB", "http://localhost:9696"))
            .await
            .unwrap_err();
        assert_eq!(duplicate.kind_name(), "conflict");

        let second = store
            .create_indexer(indexer_input("Prowlarr", "http://localhost:9696/"))
            .await
            .unwrap();
        assert_eq!(second.base_url.as_deref(), Some("http://localhost:9696"));

        let list = store.list_indexers().await.unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "NZB");

        let updated = store
            .update_indexer(
                &second.id,
                IndexerConfigInput {
                    enabled: Some(false),
                    rate_limit: Some(Some(10)),
                    categories: Some(vec!["2000".to_owned(), "5000".to_owned()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(!updated.enabled);
        assert_eq!(updated.rate_limit, Some(10));
        assert_eq!(updated.categories, vec!["2000", "5000"]);
        assert_eq!(updated.name, "Prowlarr");

        // An omitted field keeps its value and a null one clears it.
        let patch = |body: serde_json::Value| -> IndexerConfigInput {
            serde_json::from_value(body).unwrap()
        };
        let aged = store
            .update_indexer(
                &second.id,
                patch(serde_json::json!({"min_post_age_minutes": 5})),
            )
            .await
            .unwrap();
        assert_eq!(aged.rate_limit, Some(10));
        assert_eq!(aged.min_post_age_minutes, Some(5));
        let cleared = store
            .update_indexer(
                &second.id,
                patch(serde_json::json!({"rate_limit": null, "min_post_age_minutes": null})),
            )
            .await
            .unwrap();
        assert_eq!(cleared.rate_limit, None);
        assert_eq!(cleared.min_post_age_minutes, None);

        store.delete_indexer(&second.id).await.unwrap();
        assert_eq!(store.list_indexers().await.unwrap().len(), 1);
        assert_eq!(
            store.get_indexer(&second.id).await.unwrap_err().kind_name(),
            "not_found"
        );
    }
}

#[tokio::test]
async fn runtime_env_indexers_and_tracker_rules_merge() {
    for backend in backends() {
        let env = common::test_env(
            backend,
            &[
                ("ENABLE_REMOTE_ACCESS", "false"),
                ("INDEXER_1_NAME", "EnvProwlarr"),
                ("INDEXER_1_TYPE", "prowlarr"),
                ("INDEXER_1_BASE_URL", "http://env.example:9696"),
                ("INDEXER_1_API_KEY", "envkey"),
                ("INDEXER_1_CATEGORIES", "2000,5000"),
                ("TRACKER_RULE_1_TRACKER", "EnvTracker"),
                ("TRACKER_RULE_1_SEED_RATIO", "1.5"),
                ("TRACKER_RULE_1_SEED_TIME", "1440"),
                ("TRACKER_RULE_1_PRIVATE", "true"),
                ("TRACKER_RULE_1_QUERY_LIMIT", "20"),
            ],
            "",
        )
        .await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());

        let indexers = store.list_indexers().await.unwrap();
        assert_eq!(indexers.len(), 1);
        let runtime = &indexers[0];
        assert!(runtime.runtime);
        assert_eq!(runtime.id, "runtime::indexer::EnvProwlarr");
        assert_eq!(runtime.api_key.as_deref(), Some("envkey"));
        assert_eq!(runtime.categories, vec!["2000", "5000"]);

        // A DB row with the same name shadows the env declaration.
        let db_row = store
            .create_indexer(indexer_input("EnvProwlarr", "http://db.example:9696"))
            .await
            .unwrap();
        let list = store.list_indexers().await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, db_row.id);

        let rules = store.list_tracker_rules().await.unwrap();
        assert_eq!(rules.len(), 1);
        let rule = &rules[0];
        assert!(rule.runtime);
        assert_eq!(rule.seed_ratio, Some(1.5));
        assert_eq!(rule.seed_time, Some(1440));
        assert_eq!(rule.private, Some(true));
        assert_eq!(rule.query_limit, Some(20));

        // A DB rule shadowing the runtime tracker inherits unset fields.
        let row = store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("EnvTracker".to_owned()),
                seed_ratio: None,
                seed_time: Some(60),
                private: None,
                grab_limit: Some(5),
                query_limit: None,
            })
            .await
            .unwrap();
        let merged = store.list_tracker_rules().await.unwrap();
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].id, row.id);
        assert_eq!(merged[0].seed_ratio, Some(1.5));
        assert_eq!(merged[0].seed_time, Some(60));
        assert_eq!(merged[0].query_limit, Some(20));
        assert_eq!(merged[0].grab_limit, Some(5));
    }
}

#[tokio::test]
async fn yaml_indexers_and_timeouts_parse_like_config_schema() {
    for backend in backends() {
        let yaml = r"
INDEXERS:
  - Name: YAML Hydra
    Type: nzbhydra2
    Base_Url: http://hydra:5076/
    Api_Key: secret
    Priority: 2
    Timeout: 45000
    Categories: ['2000', '5000']
    Connection_Settings:
      Api_Path: custom/api
";
        let env = common::test_env(
            backend,
            &[
                ("INDEXER_1_NAME", "EnvIndexer"),
                ("INDEXER_1_TYPE", "newznab"),
                ("INDEXER_1_BASE_URL", "http://env.example:5076"),
                ("INDEXER_1_TIMEOUT", "12345"),
            ],
            yaml,
        )
        .await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        let indexers = store.list_indexers().await.unwrap();
        assert_eq!(indexers.len(), 2, "{backend:?}");
        let hydra = indexers
            .iter()
            .find(|i| i.name == "YAML Hydra")
            .expect("yaml indexer");
        assert_eq!(hydra.kind, "newznab");
        assert_eq!(hydra.base_url.as_deref(), Some("http://hydra:5076/"));
        assert_eq!(hydra.priority, 2);
        assert_eq!(hydra.timeout_ms, Some(45_000));
        assert_eq!(hydra.api_path(), "/custom/api");
        assert_eq!(hydra.categories, vec!["2000", "5000"]);
        assert!(hydra.runtime);
        let env_indexer = indexers
            .iter()
            .find(|i| i.name == "EnvIndexer")
            .expect("env indexer");
        assert_eq!(env_indexer.timeout_ms, Some(12_345));
        assert_eq!(env_indexer.api_path(), "/api");
    }
}

#[tokio::test]
async fn invalid_declared_indexer_fails_config_load() {
    for backend in backends() {
        let db = TestDb::migrated(backend).await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.yml");
        std::fs::write(
            &file,
            r"
indexers:
  - name: Good
    type: prowlarr
    base_url: http://good:9696
  - name: Bad
    type: bogus
    priority: 0
    rate_limit: 0
    timeout: 0
  - type: prowlarr
    base_url: http://missing-name:9696
",
        )
        .unwrap();
        let opts = LoadOptions {
            config_file: file.clone(),
            env: HashMap::new(),
        };
        let validators = IndexersFeature.config_validators();
        let err = load_with_validators(&opts, db.db(), &validators)
            .await
            .unwrap_err();
        assert!(
            matches!(err, mydia_config::ConfigError::Section { .. }),
            "{backend:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("invalid configuration for section `indexers`"),
            "{message}"
        );
        assert!(
            message.contains("indexers[1].base_url") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("indexers[1].type") && message.contains("must be one of"),
            "{message}"
        );
        assert!(message.contains("indexers[1].priority"), "{message}");
        assert!(message.contains("indexers[1].rate_limit"), "{message}");
        assert!(message.contains("indexers[1].timeout"), "{message}");
        assert!(
            message.contains("indexers[2].name") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(message.contains("config.yml"), "{message}");

        // A valid declared list still loads.
        std::fs::write(
            &file,
            "indexers:\n  - name: Good\n    type: prowlarr\n    base_url: http://good:9696\n",
        )
        .unwrap();
        load_with_validators(&opts, db.db(), &validators)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn invalid_declared_indexer_in_env_fails_config_load() {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, "").unwrap();
    let env = HashMap::from([
        ("INDEXER_1_NAME".to_owned(), "BadEnv".to_owned()),
        ("INDEXER_1_TYPE".to_owned(), "bogus".to_owned()),
        ("INDEXER_2_NAME".to_owned(), "Newznab".to_owned()),
        ("INDEXER_2_TYPE".to_owned(), "newznab".to_owned()),
        (
            "INDEXER_2_BASE_URL".to_owned(),
            "http://nzb:5076".to_owned(),
        ),
        (
            "INDEXER_2_API_PATH".to_owned(),
            "http://full/url".to_owned(),
        ),
    ]);
    let opts = LoadOptions {
        config_file: file,
        env,
    };
    let err = load_with_validators(&opts, db.db(), &IndexersFeature.config_validators())
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("INDEXER_1_TYPE") && message.contains("must be one of"),
        "{message}"
    );
    assert!(
        message.contains("INDEXER_1_BASE_URL") && message.contains("can't be blank"),
        "{message}"
    );
    assert!(
        message.contains("INDEXER_2_API_PATH") && message.contains("must be a path"),
        "{message}"
    );
    assert!(message.contains("the environment"), "{message}");
}

#[tokio::test]
async fn tracker_rules_validation_effective_terms_and_sightings() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());

        let err = store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("  ".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("tracker"), "{err}");

        let err = store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("X".to_owned()),
                seed_ratio: Some(-1.0),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("seed_ratio"), "{err}");

        let created = store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("  MyTracker ".to_owned()),
                seed_ratio: Some(1.5),
                seed_time: Some(60),
                private: Some(true),
                grab_limit: Some(3),
                query_limit: Some(10),
            })
            .await
            .unwrap();
        assert_eq!(created.tracker_key, "mytracker");
        assert_eq!(created.tracker, "MyTracker");

        let dup = store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("MYTRACKER".to_owned()),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(dup.kind_name(), "conflict");

        let updated = store
            .update_tracker_rule(
                &created.id,
                TrackerRuleInput {
                    tracker: None,
                    seed_time: Some(120),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.seed_time, Some(120));
        assert_eq!(updated.seed_ratio, Some(1.5));

        // Effective terms: rule overrides seed_time (minutes -> seconds) and
        // private; reported volume factors survive.
        let rules = store.list_tracker_rules().await.unwrap();
        let reported = TrackerTerms {
            private: Some(false),
            minimum_ratio: None,
            minimum_seed_time: Some(30),
            download_volume_factor: Some(0.0),
            upload_volume_factor: None,
        };
        let effective =
            sightings::effective_terms(Some(reported), Some("mytracker"), &rules).unwrap();
        assert_eq!(effective.private, Some(true));
        assert_eq!(effective.minimum_ratio, Some(1.5));
        assert_eq!(effective.minimum_seed_time, Some(7200));
        assert_eq!(effective.download_volume_factor, Some(0.0));

        // Record sightings and list trackers: stale override detection and
        // insertion of a rule for an unseen tracker.
        let mut result =
            SearchResult::new("Release", 100, Some(5), Some(1), "magnet:x", "MyTracker");
        result.terms = Some(TrackerTerms {
            private: Some(false),
            minimum_ratio: Some(0.5),
            minimum_seed_time: Some(100),
            download_volume_factor: None,
            upload_volume_factor: None,
        });
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        sightings::record_sightings(env.db.db(), &store, &[result], now)
            .await
            .unwrap();
        let rows = sightings::list_trackers(env.db.db(), &store, now, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.tracker, "MyTracker");
        assert_eq!(row.reported.as_ref().unwrap().minimum_ratio, Some(0.5));
        assert_eq!(
            row.effective.as_ref().unwrap().minimum_seed_time,
            Some(7200)
        );
        assert_eq!(row.last_seen_at, Some(now));
        assert!(!row.stale);

        // 31 days later, the rule (created in this test's DB "now" = real time
        // in ConfigStore) is recent only if its inserted_at is within 30 days
        // of the queried now; query with the real clock + 31 days makes it
        // stale while the sighting is old.
        let later = Utc::now() + Duration::days(31);
        let rows = sightings::list_trackers(env.db.db(), &store, later, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].stale);

        store.delete_tracker_rule(&created.id).await.unwrap();
        let rows = sightings::list_trackers(env.db.db(), &store, now, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].rule.is_none());
        assert_eq!(rows[0].effective.as_ref().unwrap().minimum_ratio, Some(0.5));
    }
}

struct FixedRecency {
    grabs: Mutex<HashMap<String, DateTime<Utc>>>,
    cutoff: Mutex<Option<DateTime<Utc>>>,
}

#[async_trait::async_trait]
impl TrackerGrabRecency for FixedRecency {
    async fn last_grabs_since(
        &self,
        cutoff: DateTime<Utc>,
    ) -> Result<HashMap<String, DateTime<Utc>>, String> {
        *self.cutoff.lock().unwrap() = Some(cutoff);
        Ok(self
            .grabs
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, at)| **at >= cutoff)
            .map(|(key, at)| (key.clone(), *at))
            .collect())
    }
}

#[tokio::test]
async fn tracker_stale_check_uses_grab_recency() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        store
            .create_tracker_rule(TrackerRuleInput {
                tracker: Some("Copper Reel".to_owned()),
                seed_ratio: Some(1.0),
                ..Default::default()
            })
            .await
            .unwrap();

        // Query past the rule's 30-day insertion window so only sightings and
        // grabs can keep it fresh.
        let now = Utc::now() + Duration::days(31);
        let clock = Arc::new(FixedClock::new(now));
        let recency = Arc::new(FixedRecency {
            grabs: Mutex::new(HashMap::new()),
            cutoff: Mutex::new(None),
        });
        let mut services = ServicesBuilder::default();
        let provide_ctx = ProvideCtx {
            db: env.db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config: env.config.clone(),
        };
        IndexersFeature
            .provide(&provide_ctx, &mut services)
            .unwrap();
        services
            .insert::<dyn TrackerGrabRecency>(recency.clone())
            .unwrap();
        let state = AppState {
            db: provide_ctx.db,
            events: provide_ctx.events,
            config: provide_ctx.config,
            clock: provide_ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let service = IndexersService::from_state(&state);

        // Never seen and never grabbed: stale, using the 30-day window.
        let rows = service.list_trackers().await.unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert!(rows[0].stale, "{backend:?}");
        assert_eq!(
            *recency.cutoff.lock().unwrap(),
            Some(now - Duration::days(30)),
            "{backend:?}"
        );

        // A recent grab with no sighting keeps the rule fresh.
        recency
            .grabs
            .lock()
            .unwrap()
            .insert("copper reel".to_owned(), now - Duration::days(5));
        let rows = service.list_trackers().await.unwrap();
        assert!(!rows[0].stale, "{backend:?}");

        // A grab older than the window does not.
        *recency.grabs.lock().unwrap() =
            HashMap::from([("copper reel".to_owned(), now - Duration::days(31))]);
        let rows = service.list_trackers().await.unwrap();
        assert!(rows[0].stale, "{backend:?}");

        // An old sighting does not either, while a recent one keeps it fresh.
        let result = SearchResult::new("Release", 100, Some(5), Some(1), "magnet:x", "Copper Reel");
        sightings::record_sightings(
            env.db.db(),
            &store,
            std::slice::from_ref(&result),
            now - Duration::days(31),
        )
        .await
        .unwrap();
        let rows = service.list_trackers().await.unwrap();
        assert!(rows[0].stale, "{backend:?}");
        sightings::record_sightings(
            env.db.db(),
            &store,
            std::slice::from_ref(&result),
            now - Duration::days(5),
        )
        .await
        .unwrap();
        let rows = service.list_trackers().await.unwrap();
        assert!(!rows[0].stale, "{backend:?}");
    }
}

#[tokio::test]
async fn search_backoff_schedule() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let store = backoff::SearchBackoffs::new(env.db.db().clone());
        let id = uuid::Uuid::new_v4();
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();

        assert!(store.eligible("movie", id, None, now).await.unwrap());
        let first = store
            .record_failure("movie", id, "no_results", None, now)
            .await
            .unwrap();
        assert_eq!(first.failure_count, 1);
        assert_eq!(
            first.next_eligible_at.unwrap().get(),
            now + Duration::seconds(900)
        );
        assert!(!store.eligible("movie", id, None, now).await.unwrap());
        assert!(
            store
                .eligible("movie", id, None, now + Duration::seconds(900))
                .await
                .unwrap()
        );

        let second = store
            .record_failure("movie", id, "no_results", None, now)
            .await
            .unwrap();
        assert_eq!(second.failure_count, 2);
        assert_eq!(
            second.next_eligible_at.unwrap().get(),
            now + Duration::seconds(1800)
        );
        // Season rows are separate from the no-season row.
        store
            .record_failure("movie", id, "no_results", Some(1), now)
            .await
            .unwrap();
        assert_eq!(store.list_in_backoff("movie", now).await.unwrap().len(), 2);

        let info = store.info("movie", id, None).await.unwrap().unwrap();
        assert_eq!(info.backoff_duration_seconds, 1800);

        assert_eq!(store.reset("movie", id, None).await.unwrap(), 1);
        assert!(store.eligible("movie", id, None, now).await.unwrap());
        assert_eq!(
            store
                .record_failure("bogus", id, "x", None, now)
                .await
                .unwrap_err()
                .kind_name(),
            "invalid_config"
        );
        // 604800 is the 7-day cap.
        assert_eq!(backoff::get_backoff_duration(99), 604_800);
    }
}

/// `Settings.list_indexer_configs/1`: the stored rows in order, then the
/// declared ones, whatever their priority, with `base_url` as declared.
#[tokio::test]
async fn declared_indexers_follow_the_stored_ones_and_keep_their_url() {
    for backend in backends() {
        let env = common::test_env(
            backend,
            &[
                ("INDEXER_1_NAME", "Declared"),
                ("INDEXER_1_TYPE", "newznab"),
                ("INDEXER_1_PRIORITY", "1"),
                ("INDEXER_1_BASE_URL", "http://env.example:5076/torznab/"),
            ],
            "",
        )
        .await;
        let store = ConfigStore::new(env.db.db().clone(), env.config.clone());
        store
            .create_indexer(IndexerConfigInput {
                priority: Some(50),
                ..indexer_input("Stored", "http://stored.example:9696/")
            })
            .await
            .unwrap();
        let listed: Vec<(String, Option<String>)> = store
            .list_indexers()
            .await
            .unwrap()
            .into_iter()
            .map(|r| (r.name, r.base_url))
            .collect();
        assert_eq!(
            listed,
            [
                (
                    "Stored".to_owned(),
                    Some("http://stored.example:9696".to_owned())
                ),
                (
                    "Declared".to_owned(),
                    Some("http://env.example:5076/torznab/".to_owned())
                ),
            ],
            "{backend:?}"
        );
    }
}

/// `FLARESOLVERR_URL` alone turns FlareSolverr on; an explicit value wins, and
/// so does the switch when the URL is saved in the database.
#[tokio::test]
async fn a_declared_flaresolverr_url_enables_it() {
    let url = ("FLARESOLVERR_URL", "http://flaresolverr:8191");
    for (env, enabled) in [
        (vec![url], true),
        (vec![url, ("FLARESOLVERR_ENABLED", "false")], false),
        (vec![], false),
    ] {
        let test = common::test_env(mydia_db::Backend::Sqlite, &env, "").await;
        let summary = mydia_indexers::admin::flaresolverr_summary(&test.config.current());
        assert_eq!(summary.enabled, enabled, "{env:?}");
        let saved = test
            .config
            .current()
            .with_overlay_change("flaresolverr.url", Some("http://saved:8191"));
        assert_eq!(
            mydia_indexers::admin::flaresolverr_summary(&saved).enabled,
            enabled,
            "{env:?}"
        );
    }
}
