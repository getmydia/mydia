//! Indexer health: cached statuses for the alert watcher and the 3-minute
//! background checks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::{AppState, Feature};
use mydia_indexers::configs::IndexerConfigInput;
use mydia_indexers::entities::cardigann_definitions;
use mydia_indexers::health::INDEXER_HEALTH_CHECK_INTERVAL;
use mydia_indexers::service::IndexersService;
use mydia_indexers::{IndexersFeature, settings};
use sea_orm::{ActiveModelTrait as _, Set};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn health_source_reports_config_and_cardigann_statuses_and_scheduler_fills_cache() {
    for backend in backends() {
        let env = common::test_env(backend, &[("ENABLE_CARDIGANN", "true")], "").await;
        let service = IndexersService::new(
            env.db.db().clone(),
            env.config.clone(),
            env.clock.clone(),
            EventBus::new(16),
        );
        assert_eq!(INDEXER_HEALTH_CHECK_INTERVAL.as_secs(), 180);
        assert!(settings::defs().iter().any(|d| d.key == "cardigann.engine"));

        let enabled = service
            .create_indexer(IndexerConfigInput {
                name: Some("Alive".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some("http://127.0.0.1:1".to_owned()),
                api_key: Some("key".to_owned()),
                ..IndexerConfigInput::default()
            })
            .await
            .unwrap();
        let disabled = service
            .create_indexer(IndexerConfigInput {
                name: Some("Off".to_owned()),
                kind: Some("jackett".to_owned()),
                base_url: Some("http://127.0.0.1:1".to_owned()),
                api_key: Some("key".to_owned()),
                enabled: Some(false),
                ..IndexerConfigInput::default()
            })
            .await
            .unwrap();
        let now = UtcSeconds::new(service.now());
        cardigann_definitions::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            indexer_id: Set("cardigann-test".to_owned()),
            name: Set("Cardigann Test".to_owned()),
            description: Set(None),
            language: Set(Some("en-US".to_owned())),
            r#type: Set("public".to_owned()),
            encoding: Set(Some("UTF-8".to_owned())),
            links: Set(json!({}).to_string()),
            capabilities: Set(json!({}).to_string()),
            definition: Set("{}".to_owned()),
            schema_version: Set("v11".to_owned()),
            enabled: Set(true),
            config: Set(None),
            last_synced_at: Set(Some(now)),
            inserted_at: Set(now),
            updated_at: Set(now),
            health_status: Set(Some("unhealthy".to_owned())),
            last_health_check_at: Set(None),
            last_successful_query_at: Set(None),
            consecutive_failures: Set(Some(1)),
            flaresolverr_required: Set(Some(false)),
            flaresolverr_enabled: Set(Some(false)),
            active_link: Set(None),
            link_status: Set(None),
            in_library: Set(true),
        }
        .insert(env.db.db().conn())
        .await
        .unwrap();

        // Cache misses read unknown; disabled reads disabled; Cardigann
        // rollups map healthy/degraded to healthy, unhealthy/needs_login to
        // unhealthy.
        let statuses = mydia_system::hooks::IndexerHealthSource::statuses(&service)
            .await
            .unwrap();
        assert!(statuses.contains(&"unknown".to_owned()), "{statuses:?}");
        assert!(statuses.contains(&"disabled".to_owned()), "{statuses:?}");
        assert!(statuses.contains(&"unhealthy".to_owned()), "{statuses:?}");

        // The scheduler runs the boot check immediately.
        let mut builder = mydia_http::services::ServicesBuilder::default();
        let provide_ctx = mydia_http::ProvideCtx {
            db: env.db.db().clone(),
            events: EventBus::new(16),
            clock: env.clock.clone(),
            config: env.config.clone(),
        };
        IndexersFeature.provide(&provide_ctx, &mut builder).unwrap();
        let state = AppState {
            db: env.db.db().clone(),
            events: provide_ctx.events,
            config: env.config.clone(),
            clock: env.clock.clone(),
            services: builder.build(),
            settings: std::sync::Arc::new(mydia_config::SettingsRegistry::default()),
        };
        IndexersFeature.start(&state);
        for _ in 0..400 {
            let status = service.runtime().display_health(&enabled.id, true).status;
            if status == "unhealthy" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let statuses = mydia_system::hooks::IndexerHealthSource::statuses(&service)
            .await
            .unwrap();
        assert!(statuses.contains(&"unhealthy".to_owned()), "{statuses:?}");
        assert!(
            statuses.contains(&"disabled".to_owned()),
            "{statuses:?} {disabled:?}"
        );
        IndexersFeature.stop(&state).await;
    }
}
