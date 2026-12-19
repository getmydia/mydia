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

use chrono::{TimeZone as _, Utc};
use mydia_db::harness::backends;
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput, TrackerRuleInput};
use mydia_indexers::model::{SearchResult, TrackerTerms};
use mydia_indexers::{backoff, sightings};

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
                    rate_limit: Some(10),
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
  - name: bad-timeout
    type: prowlarr
    base_url: http://bad:9696
    timeout: 0
  - name: no-url
    type: prowlarr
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
        assert_eq!(hydra.base_url.as_deref(), Some("http://hydra:5076"));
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
        let rows = sightings::list_trackers(env.db.db(), &store, now)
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
        let later = Utc::now() + chrono::Duration::days(31);
        let rows = sightings::list_trackers(env.db.db(), &store, later)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].stale);

        store.delete_tracker_rule(&created.id).await.unwrap();
        let rows = sightings::list_trackers(env.db.db(), &store, now)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].rule.is_none());
        assert_eq!(rows[0].effective.as_ref().unwrap().minimum_ratio, Some(0.5));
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
            now + chrono::Duration::seconds(900)
        );
        assert!(!store.eligible("movie", id, None, now).await.unwrap());
        assert!(
            store
                .eligible("movie", id, None, now + chrono::Duration::seconds(900))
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
            now + chrono::Duration::seconds(1800)
        );
        // Season rows are separate from the no-season row.
        store
            .record_failure("movie", id, "no_results", Some(1), now)
            .await
            .unwrap();
        assert_eq!(store.list_in_backoff("movie", now).await.unwrap().len(), 2);

        let info = store.info("movie", id, None).await.unwrap().unwrap();
        assert_eq!(info.backoff_duration_seconds, 1800);
        assert_eq!(backoff::format_backoff_duration(1800), "30 minutes");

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
