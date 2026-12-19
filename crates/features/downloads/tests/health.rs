//! Download client health: cached statuses for the alert watcher and the
//! 2-minute background checks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use crate::common;

use common::ctx_with_env;
use mydia_db::harness::backends;
use mydia_downloads::health::CLIENT_HEALTH_CHECK_INTERVAL;
use mydia_downloads::model::{ClientConfigInput, HealthStatus};
use mydia_system::hooks::DownloadClientHealthSource;
use serde_json::json;

#[tokio::test]
async fn health_source_reads_the_cache_and_the_scheduler_fills_it() {
    for backend in backends() {
        let ctx = ctx_with_env(backend, &[]).await;
        let watch = tempfile::tempdir().unwrap();
        let completed = tempfile::tempdir().unwrap();
        let settings = json!({
            "watch_folder": watch.path().to_string_lossy(),
            "completed_folder": completed.path().to_string_lossy(),
        });
        let enabled = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("blackhole-on".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(settings.clone()),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let disabled = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("blackhole-off".to_owned()),
                client_type: Some("blackhole".to_owned()),
                enabled: Some(false),
                connection_settings: Some(settings),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();

        assert_eq!(CLIENT_HEALTH_CHECK_INTERVAL.as_secs(), 120);

        // Before any check: enabled is unknown, disabled is disabled.
        let map = ctx.service.client_health_status_map().await.unwrap();
        assert_eq!(map[&enabled.id].status, HealthStatus::Unknown);
        assert_eq!(map[&disabled.id].status, HealthStatus::Disabled);
        let statuses = DownloadClientHealthSource::statuses(&ctx.service)
            .await
            .unwrap();
        assert!(statuses.contains(&"unknown".to_owned()), "{statuses:?}");
        assert!(statuses.contains(&"disabled".to_owned()), "{statuses:?}");

        // The scheduler runs the boot check immediately, filling the cache;
        // the alert watcher then sees the healthy/disabled statuses.
        ctx.service.spawn_health_scheduler();
        for _ in 0..400 {
            let map = ctx.service.client_health_status_map().await.unwrap();
            if map[&enabled.id].status == HealthStatus::Healthy {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        ctx.service.stop_health_scheduler();
        let map = ctx.service.client_health_status_map().await.unwrap();
        assert_eq!(map[&enabled.id].status, HealthStatus::Healthy);
        assert_eq!(map[&disabled.id].status, HealthStatus::Disabled);
        let statuses = DownloadClientHealthSource::statuses(&ctx.service)
            .await
            .unwrap();
        assert!(statuses.contains(&"healthy".to_owned()), "{statuses:?}");
        assert!(statuses.contains(&"disabled".to_owned()), "{statuses:?}");

        // A blackhole client missing its watch folder is unhealthy.
        let missing = tempfile::tempdir().unwrap();
        let absent = missing.path().join("gone");
        let failing = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("blackhole-missing".to_owned()),
                client_type: Some("blackhole".to_owned()),
                connection_settings: Some(json!({
                    "watch_folder": absent.to_string_lossy(),
                    "completed_folder": completed.path().to_string_lossy(),
                })),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let health = ctx
            .service
            .check_client_health(&failing.id, true)
            .await
            .unwrap();
        assert_eq!(health.status, HealthStatus::Unhealthy);
    }
}
