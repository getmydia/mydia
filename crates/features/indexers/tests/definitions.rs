//! Cardigann definition health writes (`Definitions::check_definition`).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use chrono::{DateTime, Duration, TimeZone as _, Utc};
use mydia_core::clock::Clock as _;
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_indexers::cardigann::prowlarr::EngineKind;
use mydia_indexers::cardigann::session::SessionManager;
use mydia_indexers::cardigann::support::EngineSupport;
use mydia_indexers::definitions::{DEFAULT_CARDIGANN_RATE_LIMIT, Definitions};
use mydia_indexers::entities::cardigann_definitions;
use mydia_indexers::health::RuntimeState;
use mydia_net::Client;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use uuid::Uuid;

const HEALTH_HTML: &str = r#"<html><body><table>
<tr class="row"><td class="title"><a href="/dl/1.torrent">The Matrix 1999 1080p</a></td></tr>
</table></body></html>"#;

fn definition_yaml(base: &str) -> String {
    format!(
        r#"---
id: fakehealth
name: FakeHealth
description: Health check test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  modes:
    search: [q]
search:
  paths:
    - path: search
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    title:
      selector: td.title
    download:
      selector: "td.title a"
      attribute: href
"#
    )
}

async fn insert_definition(
    env: &common::Env,
    base: &str,
    now: DateTime<Utc>,
    slug: &str,
) -> cardigann_definitions::Model {
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        indexer_id: Set(slug.to_owned()),
        name: Set("FakeHealth".to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("public".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!({"default": format!("{base}/")}).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(definition_yaml(base)),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(None),
        last_synced_at: Set(Some(UtcSeconds::new(now))),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
        health_status: Set(Some("unknown".to_owned())),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(Some(2)),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(false)),
        active_link: Set(None),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(env.db.db().conn())
    .await
    .unwrap()
}

#[tokio::test]
async fn health_check_keeps_a_definition_parked_as_needs_login_during_the_probe() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");
        let model = insert_definition(&env, &base, env.clock.now(), "fakehealth").await;
        let park_now = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        {
            let db = env.db.db().clone();
            let park_model = model.clone();
            tokio::spawn(async move {
                while let Ok((mut connection, _)) = listener.accept().await {
                    let db = db.clone();
                    let park_model = park_model.clone();
                    tokio::spawn(async move {
                        let mut head = Vec::new();
                        let mut buf = [0u8; 1024];
                        while !head.contains(&b'\n') {
                            let Ok(read) = connection.read(&mut buf).await else {
                                return;
                            };
                            if read == 0 {
                                return;
                            }
                            head.extend_from_slice(&buf[..read]);
                        }
                        let net = Client::direct();
                        let session = SessionManager::new(&db, &net, park_now);
                        let _ = session.park(&park_model).await;
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{HEALTH_HTML}",
                            HEALTH_HTML.len()
                        );
                        let _ = connection.write_all(response.as_bytes()).await;
                        let _ = connection.shutdown().await;
                    });
                }
            });
        }

        let definitions = Definitions::new(env.db.db().clone());
        let runtime = RuntimeState::new(env.clock.clone());
        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &runtime,
                &model.id.0.to_string(),
                env.clock.now(),
            )
            .await
            .unwrap();
        assert_eq!(result.status, "healthy", "{backend:?}");

        let row = cardigann_definitions::Entity::find_by_id(model.id)
            .one(env.db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.health_status.as_deref(),
            Some("needs_login"),
            "{backend:?}"
        );
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(park_now)),
            "{backend:?}"
        );
        assert_eq!(row.consecutive_failures, Some(2), "{backend:?}");
        assert_eq!(row.last_successful_query_at, None, "{backend:?}");
    }
}

async fn set_health(
    env: &common::Env,
    id: DbUuid,
    health_status: &str,
    last_health_check_at: Option<DateTime<Utc>>,
    consecutive_failures: i32,
) {
    let row = cardigann_definitions::Entity::find_by_id(id)
        .one(env.db.db().conn())
        .await
        .unwrap()
        .unwrap();
    let mut active: cardigann_definitions::ActiveModel = row.into();
    active.health_status = Set(Some(health_status.to_owned()));
    active.last_health_check_at = Set(last_health_check_at.map(UtcSeconds::new));
    active.consecutive_failures = Set(Some(consecutive_failures));
    active.update(env.db.db().conn()).await.unwrap();
}

async fn find_row(env: &common::Env, id: DbUuid) -> cardigann_definitions::Model {
    cardigann_definitions::Entity::find_by_id(id)
        .one(env.db.db().conn())
        .await
        .unwrap()
        .unwrap()
}

async fn healthy_server() -> common::FakeServer {
    common::FakeServer::start(common::FakeServer::handler(|_| {
        common::xml_response(200, HEALTH_HTML)
    }))
    .await
}

#[tokio::test]
async fn health_sweep_skips_a_cooling_definition_and_keeps_its_status() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let checked_at = Utc.with_ymd_and_hms(2026, 1, 1, 11, 0, 0).unwrap();
        set_health(&env, model.id, "degraded", Some(checked_at), 2).await;

        let runtime = RuntimeState::new(env.clock.clone());
        runtime.record_rate_limited(&id, None);

        let definitions = Definitions::new(env.db.db().clone());
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        assert!(!results.contains_key(&id), "{backend:?} {results:?}");
        assert!(
            server.requests.lock().unwrap().is_empty(),
            "{backend:?}: cooling definition must not be contacted"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("degraded"),
            "{backend:?}"
        );
        assert_eq!(row.consecutive_failures, Some(2), "{backend:?}");
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(checked_at)),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn health_sweep_trusts_a_recent_successful_search_without_contacting_the_tracker() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let checked_at = env.clock.now() - Duration::seconds(1_800);
        set_health(&env, model.id, "degraded", Some(checked_at), 2).await;

        let runtime = RuntimeState::new(env.clock.clone());
        runtime.record_success(&id);

        let definitions = Definitions::new(env.db.db().clone());
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        let result = results.get(&id).unwrap();
        assert!(result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "healthy", "{backend:?}");
        assert!(
            result
                .message
                .starts_with("Healthy: a search succeeded at "),
            "{backend:?} {}",
            result.message
        );
        assert_eq!(result.response_time_ms, None, "{backend:?}");
        assert!(
            server.requests.lock().unwrap().is_empty(),
            "{backend:?}: recent success must not be probed"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(row.health_status.as_deref(), Some("healthy"), "{backend:?}");
        assert_eq!(row.consecutive_failures, Some(0), "{backend:?}");
        assert!(
            row.last_health_check_at.unwrap().get() > checked_at,
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn health_sweep_trusting_a_recent_success_leaves_a_needs_login_row_parked() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        set_health(&env, model.id, "needs_login", None, 0).await;

        let runtime = RuntimeState::new(env.clock.clone());
        runtime.record_success(&id);

        let definitions = Definitions::new(env.db.db().clone());
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        let result = results.get(&id).unwrap();
        assert!(!result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "needs_login", "{backend:?}");
        assert!(
            server.requests.lock().unwrap().is_empty(),
            "{backend:?}: recent success must not be probed"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("needs_login"),
            "{backend:?}"
        );
        assert_eq!(row.last_health_check_at, None, "{backend:?}");
    }
}

#[tokio::test]
async fn health_sweep_skips_a_definition_at_its_per_minute_slot_limit() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let checked_at = env.clock.now() - Duration::seconds(1_800);
        set_health(&env, model.id, "degraded", Some(checked_at), 2).await;

        let runtime = RuntimeState::new(env.clock.clone());
        for _ in 0..DEFAULT_CARDIGANN_RATE_LIMIT {
            runtime
                .take_search_slot(&id, Some(DEFAULT_CARDIGANN_RATE_LIMIT))
                .unwrap();
        }

        let definitions = Definitions::new(env.db.db().clone());
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        assert!(!results.contains_key(&id), "{backend:?} {results:?}");
        assert!(
            server.requests.lock().unwrap().is_empty(),
            "{backend:?}: a definition without a search slot must not be contacted"
        );
        assert_eq!(
            runtime.search_requests_last_minute(&id),
            i64::from(DEFAULT_CARDIGANN_RATE_LIMIT),
            "{backend:?}"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("degraded"),
            "{backend:?}"
        );
        assert_eq!(row.consecutive_failures, Some(2), "{backend:?}");
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(checked_at)),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn health_sweep_probe_takes_a_slot_and_records_success() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let runtime = RuntimeState::new(env.clock.clone());
        let definitions = Definitions::new(env.db.db().clone());

        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        let result = results.get(&id).unwrap();
        assert!(result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "healthy", "{backend:?}");
        assert_eq!(
            runtime.search_requests_last_minute(&id),
            1,
            "{backend:?}: the probe takes one search slot"
        );
        assert_eq!(
            runtime.last_success_at(&id),
            Some(env.clock.now()),
            "{backend:?}: the probe records its success"
        );
        assert_eq!(server.requests.lock().unwrap().len(), 1, "{backend:?}");

        // The probe's own success is not later than the check it wrote, so the
        // next sweep probes again instead of trusting itself.
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        assert!(results.get(&id).unwrap().success, "{backend:?}");
        assert_eq!(server.requests.lock().unwrap().len(), 2, "{backend:?}");
        assert_eq!(runtime.search_requests_last_minute(&id), 2, "{backend:?}");
    }
}

#[tokio::test]
async fn health_sweep_probe_429_sets_cooldown_and_rate_limited_result() {
    for backend in backends() {
        let server = common::FakeServer::start(common::FakeServer::handler(|_| {
            (
                429,
                vec![("retry-after".to_owned(), "300".to_owned())],
                b"Too Many Requests".to_vec(),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let checked_at = env.clock.now() - Duration::seconds(1_800);
        set_health(&env, model.id, "healthy", Some(checked_at), 1).await;

        let runtime = RuntimeState::new(env.clock.clone());
        let definitions = Definitions::new(env.db.db().clone());
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        let result = results.get(&id).unwrap();
        assert!(!result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "degraded", "{backend:?}");
        assert_eq!(result.rate_limited, Some(true), "{backend:?}");
        assert!(
            result
                .message
                .starts_with("Tracker answered HTTP 429; paused until "),
            "{backend:?} {}",
            result.message
        );

        let until = runtime
            .cooldown_until(&id)
            .unwrap_or_else(|| panic!("{backend:?}: 429 must set a cooldown"));
        assert_eq!(
            (until - env.clock.now()).num_seconds(),
            300,
            "{backend:?}: Retry-After must be honoured"
        );
        assert_eq!(runtime.last_success_at(&id), None, "{backend:?}");
        assert_eq!(runtime.search_requests_last_minute(&id), 1, "{backend:?}");

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("degraded"),
            "{backend:?}"
        );
        assert_eq!(
            row.consecutive_failures,
            Some(1),
            "{backend:?}: a 429 is not a failure"
        );
        assert_eq!(row.last_successful_query_at, None, "{backend:?}");
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(env.clock.now())),
            "{backend:?}"
        );

        let requests = server.requests.lock().unwrap().len();
        let results = definitions
            .check_all_enabled(&Client::direct(), &env.config, &runtime, env.clock.now())
            .await
            .unwrap();
        assert!(results.is_empty(), "{backend:?} {results:?}");
        assert_eq!(
            server.requests.lock().unwrap().len(),
            requests,
            "{backend:?}: a cooling definition is not probed again"
        );
    }
}

#[tokio::test]
async fn manual_health_check_probes_during_cooldown_and_records_success() {
    for backend in backends() {
        let server = healthy_server().await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let id = model.id.0.to_string();
        let runtime = RuntimeState::new(env.clock.clone());
        runtime.record_rate_limited(&id, None);

        let definitions = Definitions::new(env.db.db().clone());
        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &runtime,
                &id,
                env.clock.now(),
            )
            .await
            .unwrap();
        assert!(result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "healthy", "{backend:?}");
        assert_eq!(
            runtime.cooldown_until(&id),
            None,
            "{backend:?}: a successful probe clears the cooldown"
        );
        assert_eq!(
            runtime.search_requests_last_minute(&id),
            0,
            "{backend:?}: a manual check does not take a slot"
        );
        assert_eq!(
            runtime.last_success_at(&id),
            Some(env.clock.now()),
            "{backend:?}"
        );
        assert_eq!(server.requests.lock().unwrap().len(), 1, "{backend:?}");
    }
}

#[tokio::test]
async fn health_check_slow_success_is_degraded_and_still_a_success() {
    for backend in backends() {
        let server = common::FakeServer::start_delayed(
            std::time::Duration::from_millis(5_100),
            common::FakeServer::handler(|_| common::xml_response(200, HEALTH_HTML)),
        )
        .await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        set_health(&env, model.id, "unknown", None, 2).await;
        let id = model.id.0.to_string();
        let definitions = Definitions::new(env.db.db().clone());
        let runtime = RuntimeState::new(env.clock.clone());

        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &runtime,
                &id,
                env.clock.now(),
            )
            .await
            .unwrap();
        assert!(result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "degraded", "{backend:?}");
        assert!(
            result.response_time_ms.unwrap() >= 5_000,
            "{backend:?}: the probe must time the slow response"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("degraded"),
            "{backend:?}"
        );
        assert_eq!(
            row.consecutive_failures,
            Some(0),
            "{backend:?}: a slow success still resets the failure streak"
        );
        assert_eq!(
            row.last_successful_query_at,
            Some(UtcSeconds::new(env.clock.now())),
            "{backend:?}: a slow success is still a success"
        );
    }
}

#[tokio::test]
async fn health_check_failures_escalate_to_unhealthy_after_three_consecutive_failures() {
    for backend in backends() {
        let server = common::FakeServer::start(common::FakeServer::handler(|_| {
            common::FakeServer::text(500, "boom")
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        set_health(&env, model.id, "unknown", None, 0).await;
        let id = model.id.0.to_string();
        let definitions = Definitions::new(env.db.db().clone());
        let runtime = RuntimeState::new(env.clock.clone());

        for failures in 1..=3 {
            let result = definitions
                .check_definition(
                    &Client::direct(),
                    &env.config,
                    &runtime,
                    &id,
                    env.clock.now(),
                )
                .await
                .unwrap();
            assert!(!result.success, "{backend:?} {result:?}");
            assert_eq!(
                result.status, "degraded",
                "{backend:?}: failure {failures} stays degraded"
            );

            let row = find_row(&env, model.id).await;
            assert_eq!(
                row.health_status.as_deref(),
                Some("degraded"),
                "{backend:?}"
            );
            assert_eq!(row.consecutive_failures, Some(failures), "{backend:?}");
            assert_eq!(row.last_successful_query_at, None, "{backend:?}");
        }

        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &runtime,
                &id,
                env.clock.now(),
            )
            .await
            .unwrap();
        assert!(!result.success, "{backend:?} {result:?}");
        assert_eq!(
            result.status, "unhealthy",
            "{backend:?}: the streak reached three"
        );

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("unhealthy"),
            "{backend:?}"
        );
        assert_eq!(row.consecutive_failures, Some(4), "{backend:?}");
    }
}

#[tokio::test]
async fn health_check_429_is_rate_limited_without_adding_a_failure() {
    for backend in backends() {
        let server = common::FakeServer::start(common::FakeServer::handler(|_| {
            (
                429,
                vec![("retry-after".to_owned(), "300".to_owned())],
                b"Too Many Requests".to_vec(),
            )
        }))
        .await;
        let env = common::test_env(backend, &[], "").await;
        let model = insert_definition(&env, &server.base, env.clock.now(), "fakehealth").await;
        let checked_at = env.clock.now() - Duration::seconds(1_800);
        set_health(&env, model.id, "unhealthy", Some(checked_at), 3).await;
        let id = model.id.0.to_string();
        let definitions = Definitions::new(env.db.db().clone());
        let runtime = RuntimeState::new(env.clock.clone());

        let result = definitions
            .check_definition(
                &Client::direct(),
                &env.config,
                &runtime,
                &id,
                env.clock.now(),
            )
            .await
            .unwrap();
        assert!(!result.success, "{backend:?} {result:?}");
        assert_eq!(result.status, "degraded", "{backend:?}");
        assert_eq!(result.rate_limited, Some(true), "{backend:?}");

        let row = find_row(&env, model.id).await;
        assert_eq!(
            row.health_status.as_deref(),
            Some("degraded"),
            "{backend:?}: the tracker answered"
        );
        assert_eq!(
            row.consecutive_failures,
            Some(3),
            "{backend:?}: a 429 leaves the failure streak alone"
        );
        assert_eq!(row.last_successful_query_at, None, "{backend:?}");
        assert_eq!(
            row.last_health_check_at,
            Some(UtcSeconds::new(env.clock.now())),
            "{backend:?}"
        );
    }
}

#[tokio::test]
async fn health_summary_counts_library_trackers_and_rolls_up_the_enabled_ones() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let definitions = Definitions::new(env.db.db().clone());
        for (slug, health, enabled, in_library) in [
            ("slow", "degraded", true, true),
            ("parked", "needs_login", true, true),
            ("fresh", "unknown", true, true),
            ("off", "healthy", false, true),
            ("gone", "healthy", false, false),
        ] {
            let row = insert_definition(&env, "http://127.0.0.1", env.clock.now(), slug).await;
            let mut active: cardigann_definitions::ActiveModel = row.into();
            active.health_status = Set(Some(health.to_owned()));
            active.enabled = Set(enabled);
            active.in_library = Set(in_library);
            active.update(env.db.db().conn()).await.unwrap();
        }
        let health = definitions.health(EngineKind::Builtin).await.unwrap();
        assert_eq!((health.enabled, health.installed), (3, 4), "{backend:?}");
        let mut trackers = health.trackers;
        trackers.sort();
        assert_eq!(trackers, ["healthy", "unhealthy", "unknown"]);
    }
}

#[tokio::test]
async fn a_definition_carries_the_engines_it_was_verified_on() {
    let env = common::test_env(Backend::Sqlite, &[], "").await;
    let now = env.clock.now();
    let support = EngineSupport::bundled();
    let mut ids: Vec<&str> = support
        .verified
        .keys()
        .map(String::as_str)
        .take(3)
        .collect();
    ids.push("not-in-the-benchmark");
    let definitions = Definitions::new(env.db.db().clone());
    for id in ids {
        let model = insert_definition(&env, "http://tracker.example", now, id).await;
        let view = definitions.get(&model.id.0.to_string()).await.unwrap();
        assert_eq!(view.verified_engines, support.verified_engines(id), "{id}");
    }
}

#[tokio::test]
async fn a_stored_definition_is_created_and_then_updated() {
    let env = common::test_env(Backend::Sqlite, &[], "").await;
    let now = env.clock.now();
    let definitions = Definitions::new(env.db.db().clone());
    let yaml = definition_yaml("http://tracker.example");
    assert!(definitions.store(&yaml, "file.yml", now).await.unwrap());
    let renamed = yaml.replace("name: FakeHealth", "name: Renamed");
    assert!(!definitions.store(&renamed, "file.yml", now).await.unwrap());
    let model = definitions.get_by_indexer_id("fakehealth").await.unwrap();
    let model = model.unwrap();
    assert_eq!(model.name, "Renamed");
    assert_eq!(model.definition, renamed);
}
