//! Worker and cron registration, and the three media-server workers against
//! the in-process Jellyfin fake and a migrated database on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: setup failures must fail the test"
)]

use crate::common;

use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::routing::get;
use common::{Env, job};
use mydia_config::SettingsRegistry;
use mydia_db::harness::backends;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{CronExpr, Outcome, Worker as _};
use mydia_media_servers::config::MediaServerConfigInput;
use mydia_media_servers::jobs::link_seed::{
    MEDIA_SERVER_LINK_SEED, MediaServerLinkSeed, seeded_before,
};
use mydia_media_servers::jobs::sync_run_cleanup::{SYNC_RUN_CLEANUP, SyncRunCleanup};
use mydia_media_servers::jobs::watched_sync::{MEDIA_SERVER_WATCHED_SYNC, MediaServerWatchedSync};
use mydia_media_servers::{LinkInput, MediaServersFeature, SyncRunFilter, UpsertOptions};
use sea_orm::{ConnectionTrait, Statement};
use serde_json::{Value, json};

fn input(value: Value) -> MediaServerConfigInput {
    serde_json::from_value(value).unwrap()
}

async fn fake_users(users: Value, status: u16) -> String {
    let router = Router::new().route(
        "/Users",
        get(move || {
            let users = users.clone();
            async move {
                let status = axum::http::StatusCode::from_u16(status).unwrap();
                (status, Json(users))
            }
        }),
    );
    common::serve(router).await
}

async fn fake_empty_items() -> String {
    let router = Router::new()
        .route(
            "/Users",
            get(|| async { Json(json!([{"Id": "jf1", "Name": "tonix"}])) }),
        )
        .route(
            "/Items",
            get(|| async { Json(json!({"Items": [], "TotalRecordCount": 0})) }),
        );
    common::serve(router).await
}

async fn fake_failing_items() -> String {
    let router = Router::new().route(
        "/Items",
        get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
    );
    common::serve(router).await
}

async fn clear_runs(env: &Env) {
    env.db
        .conn()
        .execute_unprepared("DELETE FROM sync_runs")
        .await
        .unwrap();
}

async fn job_args(env: &Env, worker: &str) -> Vec<Value> {
    let conn = env.db.conn();
    let rows = conn
        .query_all_raw(Statement::from_sql_and_values(
            conn.get_database_backend(),
            "SELECT CAST(args AS TEXT) FROM oban_jobs WHERE worker = $1 ORDER BY id",
            [worker.into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|r| {
            let text: String = r.try_get_by_index(0).unwrap();
            serde_json::from_str(&text).unwrap()
        })
        .collect()
}

#[tokio::test]
async fn feature_registers_workers_and_cron() {
    let env = Env::new(mydia_db::Backend::Sqlite, &[]).await;
    let mut services = ServicesBuilder::default();
    services.insert(env.jobs.clone()).unwrap();
    let state = AppState {
        db: env.db.clone(),
        events: env.events.clone(),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let feature = MediaServersFeature;
    let workers = feature.workers(&state);
    let names: Vec<&str> = workers.iter().map(|w| w.def().name).collect();
    assert_eq!(
        names,
        [
            "Mydia.Jobs.MediaServerLinkSeed",
            "Mydia.Jobs.MediaServerWatchedSync",
            "Mydia.Jobs.SyncRunCleanup"
        ]
    );
    let seed = workers[0].def();
    assert_eq!(seed.queue, "integrations");
    assert_eq!(seed.max_attempts, 3);
    let unique = seed.unique.expect("link seed is unique");
    assert_eq!(unique.period, mydia_jobs::Period::Seconds(120));
    assert_eq!(unique.keys, ["config_id"]);
    assert_eq!(workers[1].def().queue, "integrations");
    assert_eq!(workers[1].def().max_attempts, 3);
    assert_eq!(workers[2].def().queue, "maintenance");
    assert_eq!(workers[2].def().max_attempts, 3);

    let cron = feature.cron();
    assert_eq!(cron.len(), 2);
    assert_eq!(cron[0].expr, "*/30 * * * *");
    assert_eq!(cron[0].worker, MEDIA_SERVER_WATCHED_SYNC);
    assert_eq!(cron[0].args, json!({"mode": "all_enabled"}));
    assert_eq!(cron[1].expr, "0 4 * * *");
    assert_eq!(cron[1].worker, SYNC_RUN_CLEANUP);
    for entry in &cron {
        CronExpr::parse(&entry.expr).unwrap();
    }
}

#[tokio::test]
async fn link_seed_worker_seeds_and_records_outcomes() {
    for backend in backends() {
        // Watched sync off: no-op.
        let env = Env::new(backend, &[]).await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "No Sync",
                    "type": "jellyfin",
                    "url": "http://127.0.0.1:9",
                    "token": "tok",
                    "connection_settings": {"sync_watched": false}
                })),
                None,
            )
            .await
            .unwrap();
        let worker = MediaServerLinkSeed::new(env.servers.clone());
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_LINK_SEED.name,
                json!({"config_id": config.id}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        assert!(env.servers.list_links(&config.id).await.unwrap().is_empty());
        assert!(
            env.servers
                .last_run("jellyfin", &config.id)
                .await
                .unwrap()
                .is_none()
        );

        // Successful seed: links, stamps, enqueues a server-mode sync.
        let env = Env::new(backend, &[]).await;
        let alice = env.insert_user("tonix").await;
        let url = fake_users(json!([{"Id": "guid-7", "Name": "Tonix"}]), 200).await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "Jelly",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let worker = MediaServerLinkSeed::new(env.servers.clone());
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_LINK_SEED.name,
                json!({"config_id": config.id}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let links = env.servers.list_links(&config.id).await.unwrap();
        assert_eq!(links.len(), 1, "{backend:?}");
        assert_eq!(links[0].user_id, alice);
        assert_eq!(links[0].remote_user_id.as_deref(), Some("guid-7"));
        assert_eq!(links[0].access_token, None);
        let reloaded = env.servers.get_config(&config.id).await.unwrap();
        assert!(seeded_before(&reloaded));
        let sync_jobs = job_args(&env, MEDIA_SERVER_WATCHED_SYNC.name).await;
        assert_eq!(
            sync_jobs,
            vec![json!({"mode": "server", "config_id": config.id})],
            "{backend:?}"
        );

        // No matching users: records a skip and still stamps the config.
        let env = Env::new(backend, &[]).await;
        let url = fake_users(json!([{"Id": "guid-9", "Name": "nobody-here"}]), 200).await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "Jelly",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let worker = MediaServerLinkSeed::new(env.servers.clone());
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_LINK_SEED.name,
                json!({"config_id": config.id}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        assert!(env.servers.list_links(&config.id).await.unwrap().is_empty());
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.status, "skipped");
        assert_eq!(last.skip_reason.as_deref(), Some("no_matching_users"));
        assert!(seeded_before(
            &env.servers.get_config(&config.id).await.unwrap()
        ));
        assert!(
            job_args(&env, MEDIA_SERVER_WATCHED_SYNC.name)
                .await
                .is_empty()
        );

        // Auth rejection: records link_seeding_failed, errors and does not stamp.
        let env = Env::new(backend, &[]).await;
        let url = fake_users(json!([]), 401).await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "Jelly",
                    "type": "jellyfin",
                    "url": url,
                    "token": "bad",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let worker = MediaServerLinkSeed::new(env.servers.clone());
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_LINK_SEED.name,
                json!({"config_id": config.id}),
            ))
            .await;
        assert!(
            matches!(outcome, Outcome::Error(_)),
            "{backend:?}: {outcome:?}"
        );
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("link_seeding_failed"));
        assert!(!seeded_before(
            &env.servers.get_config(&config.id).await.unwrap()
        ));

        // Deleted config and runtime config are no-ops.
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_LINK_SEED.name,
                json!({"config_id": uuid::Uuid::new_v4().to_string()}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let _ = env
            .servers
            .create_config(
                input(json!({
                    "name": "No Token",
                    "type": "jellyfin",
                    "url": url,
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let noop = env.servers.list_configs().await.unwrap();
        assert!(noop.iter().any(|c| c.token.is_none()));
    }
}

#[tokio::test]
async fn link_seed_worker_noop_for_runtime_and_missing_token() {
    let env = Env::new(
        mydia_db::Backend::Sqlite,
        &[
            ("MEDIA_SERVER_1_NAME", "Env"),
            ("MEDIA_SERVER_1_TYPE", "jellyfin"),
            ("MEDIA_SERVER_1_URL", "http://127.0.0.1:9"),
        ],
    )
    .await;
    let worker = MediaServerLinkSeed::new(env.servers.clone());
    let outcome = worker
        .perform(&job(
            MEDIA_SERVER_LINK_SEED.name,
            json!({"config_id": "runtime::media_server::Env"}),
        ))
        .await;
    assert_eq!(outcome, Outcome::Ok);
    assert!(
        env.servers
            .list_links("runtime::media_server::Env")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn watched_sync_worker_fanout_skips_and_real_sync() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;

        // Scheduler skip for a disabled server.
        let disabled = env
            .servers
            .create_config(
                input(json!({
                    "name": "Disabled",
                    "type": "jellyfin",
                    "url": "http://127.0.0.1:9",
                    "token": "tok",
                    "enabled": false,
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let worker = MediaServerWatchedSync::from_state(&env_state(&env));
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({"mode": "all_enabled"}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let last = env
            .servers
            .last_run("jellyfin", &disabled.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("server_disabled"));

        // Server mode fans out one job per link.
        let url = fake_empty_items().await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "Synced",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let link = env
            .servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(user),
                    remote_user_id: Some("jf1".into()),
                    remote_username: Some("Alice".into()),
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({"mode": "server", "config_id": config.id}),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let user_jobs = job_args(&env, MEDIA_SERVER_WATCHED_SYNC.name).await;
        assert!(
            user_jobs.iter().any(|args| args
                == &json!({
                    "config_id": config.id,
                    "user_id": user.to_string(),
                    "link_id": link.id.to_string()
                })),
            "{backend:?}: {user_jobs:?}"
        );

        // A server with no links seeds them, and a seeded one records
        // no_user_mapping without re-seeding.
        let unseeded = env
            .servers
            .create_config(
                input(json!({
                    "name": "Unseeded",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let before_seed_jobs = job_args(&env, MEDIA_SERVER_LINK_SEED.name).await.len();
        worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({"mode": "server", "config_id": unseeded.id}),
            ))
            .await;
        let last = env
            .servers
            .last_run("jellyfin", &unseeded.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("seeding_links"));
        let seed_jobs = job_args(&env, MEDIA_SERVER_LINK_SEED.name).await;
        assert_eq!(
            seed_jobs.len(),
            before_seed_jobs,
            "the 120s unique window collapses the save-path and scheduler enqueues"
        );
        assert!(
            seed_jobs
                .iter()
                .any(|args| args["config_id"] == json!(unseeded.id)),
            "a seed job names the unseeded config"
        );
        let seeded = env
            .servers
            .create_config(
                input(json!({
                    "name": "Seeded",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {
                        "sync_watched": true,
                        "plex_links_seeded_at": "2026-08-12T00:00:00Z"
                    }
                })),
                None,
            )
            .await
            .unwrap();
        worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({"mode": "server", "config_id": seeded.id}),
            ))
            .await;
        let last = env
            .servers
            .last_run("jellyfin", &seeded.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("no_user_mapping"));

        // Individual mode with no link id records link_not_found.
        clear_runs(&env).await;
        worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({"config_id": config.id, "user_id": user.to_string()}),
            ))
            .await;
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("link_not_found"));

        // Individual mode with a link that has no identity records
        // link_identity_missing.
        clear_runs(&env).await;
        let bare_link = env
            .servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(env.insert_user("bob").await),
                    remote_user_id: None,
                    remote_username: None,
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        let bob = bare_link.user_id;
        worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({
                    "config_id": config.id,
                    "user_id": bob.to_string(),
                    "link_id": bare_link.id.to_string()
                }),
            ))
            .await;
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.skip_reason.as_deref(), Some("link_identity_missing"));

        // A real individual sync completes and stamps the config.
        clear_runs(&env).await;
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({
                    "config_id": config.id,
                    "user_id": user.to_string(),
                    "link_id": link.id.to_string()
                }),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.status, "ok");
        assert_eq!(last.skip_reason, None);
        let reloaded = env.servers.get_config(&config.id).await.unwrap();
        assert!(
            reloaded
                .connection_setting("last_watched_sync_at")
                .is_some()
        );
        assert!(
            reloaded
                .connection_setting("last_mapping_refresh_at")
                .is_some()
        );
    }
}

fn env_state(env: &Env) -> AppState {
    let mut services = ServicesBuilder::default();
    services.insert(env.jobs.clone()).unwrap();
    AppState {
        db: env.db.clone(),
        events: env.events.clone(),
        config: env.config.clone(),
        clock: env.clock.clone(),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    }
}

#[tokio::test]
async fn watched_sync_worker_restores_mapping_refresh_on_failure_and_skips_misconfigured() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let url = fake_failing_items().await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "Broken",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let link = env
            .servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(user),
                    remote_user_id: Some("jf1".into()),
                    remote_username: Some("Alice".into()),
                    access_token: None,
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        let worker = MediaServerWatchedSync::from_state(&env_state(&env));
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({
                    "config_id": config.id,
                    "user_id": user.to_string(),
                    "link_id": link.id.to_string()
                }),
            ))
            .await;
        assert!(
            matches!(outcome, Outcome::Error(_)),
            "{backend:?}: {outcome:?}"
        );
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.status, "error");
        assert!(last.error.is_some());
        let reloaded = env.servers.get_config(&config.id).await.unwrap();
        assert!(
            reloaded
                .connection_setting("last_mapping_refresh_at")
                .is_none(),
            "the claim is undone when the crawl/sync fails"
        );
        assert!(
            reloaded
                .connection_setting("last_watched_sync_at")
                .is_none()
        );

        // A Jellyfin link with a token but no account GUID is a recorded skip.
        let env = Env::new(backend, &[]).await;
        let user = env.insert_user("alice").await;
        let url = fake_empty_items().await;
        let config = env
            .servers
            .create_config(
                input(json!({
                    "name": "No Guid",
                    "type": "jellyfin",
                    "url": url,
                    "token": "api-key",
                    "connection_settings": {"sync_watched": true}
                })),
                None,
            )
            .await
            .unwrap();
        let link = env
            .servers
            .upsert_link(
                &config.id,
                LinkInput {
                    user_id: Some(user),
                    remote_user_id: None,
                    remote_username: None,
                    access_token: Some("user-token".into()),
                    enabled: Some(true),
                },
                UpsertOptions::default(),
            )
            .await
            .unwrap();
        let worker = MediaServerWatchedSync::from_state(&env_state(&env));
        let outcome = worker
            .perform(&job(
                MEDIA_SERVER_WATCHED_SYNC.name,
                json!({
                    "config_id": config.id,
                    "user_id": user.to_string(),
                    "link_id": link.id.to_string()
                }),
            ))
            .await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let last = env
            .servers
            .last_run("jellyfin", &config.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(last.status, "skipped");
        assert_eq!(last.skip_reason.as_deref(), Some("missing_remote_user_id"));
    }
}

#[tokio::test]
async fn sync_run_cleanup_prunes_only_old_runs() {
    for backend in backends() {
        let env = Env::new(backend, &[]).await;
        let old = env
            .servers
            .record_run(mydia_media_servers::RecordRunInput {
                provider: "jellyfin".into(),
                provider_instance_id: "old".into(),
                status: "ok".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let recent = env
            .servers
            .record_run(mydia_media_servers::RecordRunInput {
                provider: "jellyfin".into(),
                provider_instance_id: "recent".into(),
                status: "ok".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let conn = env.db.conn();
        conn.execute_unprepared(&format!(
            "UPDATE sync_runs SET inserted_at = '2026-01-01T00:00:00.000000Z' WHERE id = '{}'",
            old.id
        ))
        .await
        .unwrap();
        let worker = SyncRunCleanup::new(env.servers.clone());
        let outcome = worker.perform(&job(SYNC_RUN_CLEANUP.name, json!({}))).await;
        assert_eq!(outcome, Outcome::Ok, "{backend:?}");
        let remaining = env
            .servers
            .list_sync_runs(&SyncRunFilter::default())
            .await
            .unwrap();
        let ids: Vec<uuid::Uuid> = remaining.iter().map(|r| r.id).collect();
        assert_eq!(ids, vec![recent.id], "{backend:?}");
    }
}
