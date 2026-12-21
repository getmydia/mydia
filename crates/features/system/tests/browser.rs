//! Browser routes: `/admin/transcodes` and `/metrics`; `/admin/errors` is the
//! SPA page served by the fallback.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::events::JobFinished;
use mydia_jobs::{Engine, Job, JobState, Jobs, Outcome, Worker, WorkerDef};
use mydia_system::SystemFeature;
use serde_json::json;
use tower::ServiceExt as _;
use uuid::Uuid;

struct StubAuth;

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::nil(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Bearer,
    )
}

#[async_trait::async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        match c.bearer.as_deref() {
            Some("admin-token") => Ok(Some(principal(Role::Admin))),
            Some("user-token") => Ok(Some(principal(Role::User))),
            Some(_) => Err(AuthFailure::InvalidToken),
            None => Ok(None),
        }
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
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

async fn make_app(test_db: &TestDb, env: &[(&str, &str)]) -> (Router, Arc<Jobs>, EventBus) {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    let clock = Arc::new(FixedClock::new(now));
    let jobs = Arc::new(Jobs::new(test_db.db().clone(), clock.clone()));
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    services.insert(jobs.clone()).unwrap();
    let events = EventBus::new(16);
    let state = AppState {
        db: test_db.db().clone(),
        events: events.clone(),
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    (
        SystemFeature.browser_routes().with_state(state),
        jobs,
        events,
    )
}

async fn make_router(test_db: &TestDb, env: &[(&str, &str)]) -> (Router, Arc<Jobs>) {
    let (router, jobs, _) = make_app(test_db, env).await;
    (router, jobs)
}

struct ScriptedWorker {
    def: WorkerDef,
    outcome: Outcome,
}

#[async_trait::async_trait]
impl Worker for ScriptedWorker {
    fn def(&self) -> &WorkerDef {
        &self.def
    }

    async fn perform(&self, _job: &Job) -> Outcome {
        self.outcome.clone()
    }
}

#[tokio::test]
async fn admin_transcodes_redirect_by_role() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let (router, _) = make_router(&test_db, &[]).await;

    for (path, expected_admin_status, expected_admin_target) in [
        ("/admin", StatusCode::MOVED_PERMANENTLY, "/admin/status"),
        (
            "/admin/transcodes",
            StatusCode::MOVED_PERMANENTLY,
            "/admin/dashboard",
        ),
    ] {
        // Anonymous -> 302 /auth/login
        let anon = router
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::FOUND, "{path}");
        assert_eq!(anon.headers()[header::LOCATION], "/auth/login");

        // Regular user -> 302 /
        let user = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::AUTHORIZATION, "Bearer user-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(user.status(), StatusCode::FOUND, "{path}");
        assert_eq!(user.headers()[header::LOCATION], "/");

        // Admin -> target
        let admin = router
            .clone()
            .oneshot(
                Request::get(path)
                    .header(header::AUTHORIZATION, "Bearer admin-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(admin.status(), expected_admin_status, "{path}");
        assert_eq!(admin.headers()[header::LOCATION], expected_admin_target);
    }

    // `/admin/errors` is not intercepted by this slice's browser routes: the
    // SPA fallback serves the ErrorTracker page there.
    let spa = router
        .oneshot(Request::get("/admin/errors").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(spa.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn metrics_disabled_returns_404() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let (router, _) = make_router(&test_db, &[]).await;
    let res = router
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // CLI mode disables metrics even when MYDIA_METRICS_ENABLED=true.
    let (router_cli, _) = make_router(
        &test_db,
        &[
            ("MYDIA_METRICS_ENABLED", "true"),
            ("MYDIA_CLI_MODE", "true"),
        ],
    )
    .await;
    let res_cli = router_cli
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res_cli.status(), StatusCode::NOT_FOUND);
}

async fn metrics_status(test_db: &TestDb, env: &[(&str, &str)]) -> StatusCode {
    let (router, _) = make_router(test_db, env).await;
    router
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn metrics_enabled_matches_elixir_exact_env_strings() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;

    // Elixir's `System.get_env("MYDIA_METRICS_ENABLED") in ~w(true 1 yes on)`:
    // exact, untrimmed and case-sensitive.
    for value in ["true", "1", "yes", "on"] {
        assert_eq!(
            metrics_status(&test_db, &[("MYDIA_METRICS_ENABLED", value)]).await,
            StatusCode::OK,
            "{value:?}"
        );
    }
    for value in [
        "TRUE", "True", "YES", "On", " true", "true ", " true ", "1 ", "on\n", "0", "false", "no",
        "off", "yes!",
    ] {
        assert_eq!(
            metrics_status(&test_db, &[("MYDIA_METRICS_ENABLED", value)]).await,
            StatusCode::NOT_FOUND,
            "{value:?}"
        );
    }

    // `MYDIA_CLI_MODE == "true"` is exact too: other spellings keep metrics on.
    for cli in ["TRUE", "True", " true", "true ", " true "] {
        assert_eq!(
            metrics_status(
                &test_db,
                &[("MYDIA_METRICS_ENABLED", "true"), ("MYDIA_CLI_MODE", cli)]
            )
            .await,
            StatusCode::OK,
            "{cli:?}"
        );
    }
    assert_eq!(
        metrics_status(
            &test_db,
            &[
                ("MYDIA_METRICS_ENABLED", "true"),
                ("MYDIA_CLI_MODE", "true")
            ]
        )
        .await,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn metrics_enabled_exports_prometheus_text_on_both_backends() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (router, jobs) = make_router(&test_db, &[("MYDIA_METRICS_ENABLED", "true")]).await;

        let def = WorkerDef::new("Mydia.Jobs.EventCleanup").queue("maintenance");
        jobs.insert(def.new_job(json!({}))).await.unwrap();

        let res = router
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{backend:?}");
        assert_eq!(
            res.headers()[header::CONTENT_TYPE],
            "text/plain; version=0.0.4; charset=utf-8"
        );
        let body = String::from_utf8(
            axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();

        assert!(body.contains("# TYPE mydia_uptime_seconds gauge"), "{body}");
        assert!(
            body.contains(&format!(
                "mydia_build_info{{version=\"{}\"}} 1",
                mydia_system::compat::server_version()
            )),
            "{body}"
        );
        assert!(
            body.contains("mydia_oban_jobs{queue=\"maintenance\",state=\"available\"} 1"),
            "{body}"
        );
        assert!(
            body.contains("mydia_oban_jobs{queue=\"default\",state=\"available\"} 0"),
            "{body}"
        );
    }
}

#[tokio::test]
async fn metrics_exports_oban_job_duration_and_failures_like_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (router, jobs, events) = make_app(&test_db, &[("MYDIA_METRICS_ENABLED", "true")]).await;

        let ok_def = WorkerDef::new("Mydia.Jobs.MetricsOk")
            .queue("default")
            .max_attempts(1);
        let fail_def = WorkerDef::new("Mydia.Jobs.MetricsFail")
            .queue("maintenance")
            .max_attempts(2);
        let engine = Engine::builder((*jobs).clone())
            .worker(Arc::new(ScriptedWorker {
                def: ok_def,
                outcome: Outcome::Ok,
            }))
            .worker(Arc::new(ScriptedWorker {
                def: fail_def,
                outcome: Outcome::Error("boom".into()),
            }))
            .events(events.clone())
            .manual()
            .build()
            .unwrap();

        let mut finished = events.subscribe::<JobFinished>();
        let ok_id = jobs.insert(ok_def.new_job(json!({}))).await.unwrap().job.id;
        // One failure retries (`attempt < max_attempts`), one exhausts.
        let retry_id = jobs
            .insert(fail_def.new_job(json!({})))
            .await
            .unwrap()
            .job
            .id;
        let exhausted_id = jobs
            .insert(fail_def.new_job(json!({})).max_attempts(1))
            .await
            .unwrap()
            .job
            .id;
        assert_eq!(
            engine.drain("default").await.unwrap(),
            [(ok_id, JobState::Completed)]
        );
        assert_eq!(
            engine.drain("maintenance").await.unwrap(),
            [
                (retry_id, JobState::Retryable),
                (exhausted_id, JobState::Discarded)
            ]
        );

        let mut ok_duration_ms = None;
        for _ in 0..3 {
            let event = finished.recv().await.unwrap();
            if event.worker == ok_def.name {
                assert_eq!(event.state, JobState::Completed);
                ok_duration_ms = Some(event.duration_ms);
            } else {
                assert!(event.error.is_some());
            }
        }
        let duration_ms = ok_duration_ms.unwrap();
        assert!(duration_ms < 100, "fixture job took {duration_ms} ms");

        let res = router
            .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{backend:?}");
        let body = String::from_utf8(
            axum::body::to_bytes(res.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();

        // Elixir's `Mydia.Metrics.Definitions.oban/0` rendered by
        // `Peep.Prometheus`: the job histogram (Peep's float bucket labels,
        // `le` after the sorted tags) and the failure counter.
        let expected_histogram = format!(
            "# HELP mydia_oban_job_duration_milliseconds Oban job duration\n\
             # TYPE mydia_oban_job_duration_milliseconds histogram\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"100.0\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"500.0\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"1.0e3\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"5.0e3\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"1.5e4\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"6.0e4\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"3.0e5\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"9.0e5\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"3.6e6\"}} 1\n\
             mydia_oban_job_duration_milliseconds_bucket{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\",le=\"+Inf\"}} 1\n\
             mydia_oban_job_duration_milliseconds_sum{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\"}} {duration_ms}\n\
             mydia_oban_job_duration_milliseconds_count{{queue=\"default\",worker=\"Mydia.Jobs.MetricsOk\"}} 1\n"
        );
        assert!(body.contains(&expected_histogram), "{body}");
        let expected_failures = "# HELP mydia_oban_job_failures_total Oban job attempts that raised or returned an error\n\
             # TYPE mydia_oban_job_failures_total counter\n\
             mydia_oban_job_failures_total{queue=\"maintenance\",worker=\"Mydia.Jobs.MetricsFail\"} 2\n";
        assert!(body.contains(expected_failures), "{body}");
        // Failed attempts count as failures, not durations; successful ones
        // are not failures.
        assert!(
            !body.contains("mydia_oban_job_duration_milliseconds_bucket{queue=\"maintenance\""),
            "{body}"
        );
        assert!(
            !body.contains("mydia_oban_job_failures_total{queue=\"default\""),
            "{body}"
        );
    }
}
