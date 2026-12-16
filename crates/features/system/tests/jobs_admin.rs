//! Admin Jobs API (`/api/v1/system/jobs*`) on SQLite and Postgres.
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
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, api_router};
use mydia_jobs::{Jobs, WorkerDef};
use mydia_system::SystemFeature;
use serde_json::{Value, json};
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

async fn make_app(test_db: &TestDb) -> (Router, Arc<Jobs>) {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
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
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let features: Vec<Arc<dyn mydia_http::Feature>> = vec![Arc::new(SystemFeature)];
    (api_router(state, &features), jobs)
}

async fn call_json(
    router: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(tok) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {tok}"));
    }
    let res = router
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn jobs_routes_require_admin_auth() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let (router, _) = make_app(&test_db).await;

    for (method, path) in [
        ("GET", "/api/v1/system/jobs"),
        ("GET", "/api/v1/system/jobs/1"),
        ("POST", "/api/v1/system/jobs/1/retry"),
        ("POST", "/api/v1/system/jobs/1/cancel"),
        ("POST", "/api/v1/system/jobs/1/discard"),
    ] {
        let (unauth, _) = call_json(&router, method, path, None).await;
        assert_eq!(unauth, StatusCode::UNAUTHORIZED, "{method} {path}");

        let (forbidden, _) = call_json(&router, method, path, Some("user-token")).await;
        assert_eq!(forbidden, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn jobs_list_filters_counts_and_actions_on_both_backends() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (router, jobs) = make_app(&test_db).await;

        let cleanup_def = WorkerDef::new("Mydia.Jobs.EventCleanup")
            .queue("maintenance")
            .max_attempts(3);
        let update_def = WorkerDef::new("Mydia.Jobs.UpdateCheck")
            .queue("maintenance")
            .max_attempts(1);

        let j1 = jobs
            .insert(cleanup_def.new_job(json!({"run": 1})))
            .await
            .unwrap()
            .job;
        let j2 = jobs
            .insert(update_def.new_job(json!({"spread": true})).schedule_in(600))
            .await
            .unwrap()
            .job;

        // List all jobs.
        let (st, list) =
            call_json(&router, "GET", "/api/v1/system/jobs", Some("admin-token")).await;
        assert_eq!(st, StatusCode::OK, "{backend:?}");
        assert_eq!(list["total"], 2);
        assert_eq!(list["has_more"], false);
        assert_eq!(list["items"].as_array().unwrap().len(), 2);
        assert!(
            list["queue_counts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|q| q["queue"] == "maintenance"
                    && q["state"] == "available"
                    && q["count"] == 1)
        );
        assert!(
            list["queue_counts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|q| q["queue"] == "maintenance"
                    && q["state"] == "scheduled"
                    && q["count"] == 1)
        );
        assert_eq!(list["workers"].as_array().unwrap().len(), 2);

        // Filter by worker and state.
        let (st, filtered) = call_json(
            &router,
            "GET",
            "/api/v1/system/jobs?worker=Mydia.Jobs.UpdateCheck&state=scheduled",
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["items"][0]["id"], j2.id);

        // Invalid state -> 422.
        let (st, _) = call_json(
            &router,
            "GET",
            "/api/v1/system/jobs?state=invalid_state",
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        // Get single job & 404.
        let (st, detail) = call_json(
            &router,
            "GET",
            &format!("/api/v1/system/jobs/{}", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(detail["id"], j1.id);
        assert_eq!(detail["state"], "available");

        let (st, _) = call_json(
            &router,
            "GET",
            "/api/v1/system/jobs/999999",
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);

        // Cancel j1 -> cancelled; cancelling again -> 409.
        let (st, cancelled) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/cancel", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(cancelled["state"], "cancelled");

        let (st, _) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/cancel", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Retry cancelled j1 -> available; retrying available j1 -> 409.
        let (st, retried) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/retry", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(retried["state"], "available");
        assert!(retried["cancelled_at"].is_null());

        let (st, _) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/retry", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Discard available j1 -> discarded; discarding again -> 409.
        let (st, discarded) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/discard", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(discarded["state"], "discarded");

        let (st, _) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/discard", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::CONFLICT);

        // Retrying a job whose attempt == max_attempts bumps max_attempts.
        execute_all(
            test_db.db(),
            &[&format!(
                "UPDATE oban_jobs SET attempt = 3, max_attempts = 3 WHERE id = {}",
                j1.id
            )],
        )
        .await;
        let (st, retried_bumped) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/jobs/{}/retry", j1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(retried_bumped["state"], "available");
        assert_eq!(retried_bumped["max_attempts"], 4);
    }
}
