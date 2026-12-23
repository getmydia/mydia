//! `ErrorTracker` service and `/api/v1/system/errors` REST routes on SQLite and Postgres.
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
use chrono::{DateTime, TimeDelta, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::{Clock, FixedClock};
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, api_router};
use mydia_system::errors::NewErrorOccurrence;
use mydia_system::{System, SystemFeature};
use sea_orm::ConnectionTrait as _;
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

struct MutableClock(std::sync::Mutex<DateTime<Utc>>);

impl MutableClock {
    fn new(at: DateTime<Utc>) -> Self {
        Self(std::sync::Mutex::new(at))
    }

    fn advance(&self, delta: TimeDelta) {
        *self.0.lock().unwrap() += delta;
    }
}

impl Clock for MutableClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }
}

async fn make_app(test_db: &TestDb, clock: Arc<dyn Clock>) -> Router {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let features: Vec<Arc<dyn mydia_http::Feature>> = vec![Arc::new(SystemFeature)];
    api_router(state, &features)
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
async fn errors_require_admin_auth() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    let router = make_app(&test_db, Arc::new(FixedClock::new(now))).await;

    for (method, path) in [
        ("GET", "/api/v1/system/errors"),
        ("GET", "/api/v1/system/errors/1"),
        ("POST", "/api/v1/system/errors/1/resolve"),
        ("POST", "/api/v1/system/errors/1/unresolve"),
        ("POST", "/api/v1/system/errors/1/mute"),
        ("POST", "/api/v1/system/errors/1/unmute"),
        ("DELETE", "/api/v1/system/errors/1"),
        ("GET", "/api/v1/system/crash-reports"),
        ("DELETE", "/api/v1/system/crash-reports"),
    ] {
        let (unauth, _) = call_json(&router, method, path, None).await;
        assert_eq!(unauth, StatusCode::UNAUTHORIZED, "{method} {path}");

        let (forbidden, _) = call_json(&router, method, path, Some("user-token")).await;
        assert_eq!(forbidden, StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[tokio::test]
async fn error_tracker_lifecycle_on_both_backends() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let t0 = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let clock = Arc::new(MutableClock::new(t0));
        let router = make_app(&test_db, clock.clone()).await;
        let sys = System::new(test_db.db().clone(), clock.clone());

        let (e1, o1) = sys
            .record_error(NewErrorOccurrence {
                kind: "RuntimeError".to_owned(),
                reason: "boom 1".to_owned(),
                source_line: "lib/foo.ex:12".to_owned(),
                source_function: "Foo.bar/1".to_owned(),
                fingerprint: "fp-1".to_owned(),
                context: json!({"request_id": "req-1"}),
                stacktrace: json!({"frames": ["Foo.bar/1"]}),
                breadcrumbs: vec!["step 1".to_owned(), "step 2".to_owned()],
            })
            .await
            .unwrap();
        assert_eq!(e1.occurrences_count, 1);
        assert_eq!(o1.breadcrumbs, vec!["step 1", "step 2"]);

        clock.advance(TimeDelta::seconds(10));
        let (e2, _) = sys
            .record_error(NewErrorOccurrence {
                kind: "ArgumentError".to_owned(),
                reason: "bad arg".to_owned(),
                source_line: "lib/bar.ex:99".to_owned(),
                source_function: "Bar.baz/2".to_owned(),
                fingerprint: "fp-2".to_owned(),
                context: json!({}),
                stacktrace: json!({"frames": []}),
                breadcrumbs: vec![],
            })
            .await
            .unwrap();

        // List errors newest last_occurrence_at first, with search/filter.
        let (st, list) =
            call_json(&router, "GET", "/api/v1/system/errors", Some("admin-token")).await;
        assert_eq!(st, StatusCode::OK, "{backend:?}");
        assert_eq!(list["total"], 2);
        assert_eq!(list["items"][0]["id"], e2.id);
        assert_eq!(list["items"][1]["id"], e1.id);

        let (st, filtered) = call_json(
            &router,
            "GET",
            "/api/v1/system/errors?search=boom&status=unresolved",
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(filtered["total"], 1);
        assert_eq!(filtered["items"][0]["id"], e1.id);

        // Invalid status filter -> 422.
        let (st, _) = call_json(
            &router,
            "GET",
            "/api/v1/system/errors?status=bogus",
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

        // Resolve e1 -> status becomes resolved.
        let (st, resolved) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/errors/{}/resolve", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(resolved["status"], "resolved");

        // Elixir's `:binary` fingerprint field is a BLOB on SQLite: such rows
        // still list, and new occurrences still join their group.
        if backend == mydia_db::Backend::Sqlite {
            test_db
                .db()
                .conn()
                .execute_unprepared(
                    "UPDATE error_tracker_errors SET fingerprint = CAST(fingerprint AS BLOB)",
                )
                .await
                .unwrap();
            let (st, list) =
                call_json(&router, "GET", "/api/v1/system/errors", Some("admin-token")).await;
            assert_eq!(st, StatusCode::OK);
            assert_eq!(list["items"][1]["fingerprint"], "fp-1");
        }

        // Recurring occurrence on resolved, unmuted e1 reopens it and increments count.
        clock.advance(TimeDelta::seconds(10));
        let (e1_reopened, _) = sys
            .record_error(NewErrorOccurrence {
                kind: "RuntimeError".to_owned(),
                reason: "boom 2".to_owned(),
                source_line: "lib/foo.ex:12".to_owned(),
                source_function: "Foo.bar/1".to_owned(),
                fingerprint: "fp-1".to_owned(),
                context: json!({"request_id": "req-2"}),
                stacktrace: json!({"frames": ["Foo.bar/1"]}),
                breadcrumbs: vec!["step 3".to_owned()],
            })
            .await
            .unwrap();
        assert_eq!(e1_reopened.id, e1.id);
        assert_eq!(e1_reopened.status, "unresolved");
        assert_eq!(e1_reopened.occurrences_count, 2);

        // Detail endpoint returns occurrences newest first.
        let (st, detail) = call_json(
            &router,
            "GET",
            &format!("/api/v1/system/errors/{}?limit=1&offset=0", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(detail["error"]["occurrences_count"], 2);
        assert_eq!(detail["occurrences"].as_array().unwrap().len(), 1);
        assert_eq!(detail["occurrences"][0]["reason"], "boom 2");
        assert_eq!(detail["has_more_occurrences"], true);

        // Mute + resolve stays resolved on recurrence.
        let (st, muted) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/errors/{}/mute", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(muted["muted"], true);

        let (st, _) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/errors/{}/resolve", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        clock.advance(TimeDelta::seconds(10));
        let (e1_muted_recur, _) = sys
            .record_error(NewErrorOccurrence {
                kind: "RuntimeError".to_owned(),
                reason: "boom 3".to_owned(),
                source_line: "lib/foo.ex:12".to_owned(),
                source_function: "Foo.bar/1".to_owned(),
                fingerprint: "fp-1".to_owned(),
                context: json!({}),
                stacktrace: json!({}),
                breadcrumbs: vec![],
            })
            .await
            .unwrap();
        assert_eq!(e1_muted_recur.status, "resolved");
        assert_eq!(e1_muted_recur.occurrences_count, 3);

        // Unmute and unresolve.
        let (st, unmuted) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/errors/{}/unmute", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(unmuted["muted"], false);

        let (st, unresolved) = call_json(
            &router,
            "POST",
            &format!("/api/v1/system/errors/{}/unresolve", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(unresolved["status"], "unresolved");

        // Delete removes error and cascaded occurrences.
        let (st, _) = call_json(
            &router,
            "DELETE",
            &format!("/api/v1/system/errors/{}", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::NO_CONTENT);

        let (st, _) = call_json(
            &router,
            "GET",
            &format!("/api/v1/system/errors/{}", e1.id),
            Some("admin-token"),
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
}

fn worker_report(kind: &str, reason: &str, worker: &str) -> mydia_core::error_report::ErrorReport {
    mydia_core::error_report::ErrorReport::new(kind, reason)
        .frame(mydia_core::error_report::StackFrame::new(
            worker, "perform", 2,
        ))
        .context("job.id", 7)
}

#[test]
fn a_report_becomes_an_occurrence_like_error_trackers_error_new() {
    // `Worker.perform/2` without a file: `(nofile)` and `Module.function/arity`.
    let occurrence = NewErrorOccurrence::from_report(worker_report(
        "Oban.PerformError",
        "Mydia.Jobs.X failed with {:error, \"no\"}",
        "Mydia.Jobs.X",
    ));
    assert_eq!(occurrence.kind, "Oban.PerformError");
    assert_eq!(occurrence.source_line, "(nofile)");
    assert_eq!(occurrence.source_function, "Mydia.Jobs.X.perform/2");
    assert_eq!(occurrence.context, json!({"job.id": 7}));
    assert_eq!(
        occurrence.stacktrace["lines"][0],
        json!({
            "application": "mydia",
            "module": "Mydia.Jobs.X",
            "function": "perform",
            "arity": 2,
            "file": "",
            "line": null,
        })
    );
    // The fingerprint is the sha256 of kind, line and function, so the
    // reason does not split a group but the kind does.
    let same_group = NewErrorOccurrence::from_report(worker_report(
        "Oban.PerformError",
        "another reason",
        "Mydia.Jobs.X",
    ));
    assert_eq!(same_group.fingerprint, occurrence.fingerprint);
    let other_kind =
        NewErrorOccurrence::from_report(worker_report("RuntimeError", "x", "Mydia.Jobs.X"));
    assert_ne!(other_kind.fingerprint, occurrence.fingerprint);
    assert_eq!(
        occurrence.fingerprint,
        mydia_system::errors::fingerprint(
            "Oban.PerformError",
            "(nofile)",
            "Mydia.Jobs.X.perform/2"
        )
    );
    assert_eq!(occurrence.fingerprint.len(), 64);

    // A frame with a line is `file:line`; the first frame of this program wins.
    let mut deep = mydia_core::error_report::ErrorReport::new("RuntimeError", "x");
    deep.stacktrace = vec![
        mydia_core::error_report::StackFrame {
            application: "ecto".to_owned(),
            module: "Ecto.Repo".to_owned(),
            function: "one".to_owned(),
            arity: 2,
            file: "lib/ecto/repo.ex".to_owned(),
            line: Some(3),
        },
        mydia_core::error_report::StackFrame {
            application: "mydia".to_owned(),
            module: "Mydia.Foo".to_owned(),
            function: "bar".to_owned(),
            arity: 1,
            file: "lib/mydia/foo.ex".to_owned(),
            line: Some(12),
        },
    ];
    let deep = NewErrorOccurrence::from_report(deep);
    assert_eq!(deep.source_line, "lib/mydia/foo.ex:12");
    assert_eq!(deep.source_function, "Mydia.Foo.bar/1");

    // No stack and no explicit source: `-` for both.
    let bare = NewErrorOccurrence::from_report(mydia_core::error_report::ErrorReport::new(
        "RuntimeError",
        "x",
    ));
    assert_eq!(
        (bare.source_line.as_str(), bare.source_function.as_str()),
        ("-", "-")
    );
}

#[tokio::test]
async fn the_reporter_stores_reports_grouped_by_kind_and_failure_site() {
    use mydia_core::error_report::ErrorReporter as _;

    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let clock = Arc::new(MutableClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let system = System::new(test_db.db().clone(), clock);
        let reporter = mydia_system::errors::SystemErrorReporter::new(system.clone());
        reporter.report(worker_report("Oban.PerformError", "first", "Mydia.Jobs.A"));
        reporter.report(worker_report("Oban.PerformError", "second", "Mydia.Jobs.A"));
        reporter.report(worker_report("Oban.PerformError", "other", "Mydia.Jobs.B"));
        reporter.report(worker_report("RuntimeError", "panic", "Mydia.Jobs.A"));

        let mut page = system
            .list_errors(&mydia_system::errors::ErrorFilter::default())
            .await
            .unwrap();
        for _ in 0..100 {
            // The reports are stored in the background, and `total` comes
            // from its own count query, so wait until both have settled.
            if page.total == 3 && page.items.iter().map(|e| e.occurrences_count).sum::<u64>() == 4 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            page = system
                .list_errors(&mydia_system::errors::ErrorFilter::default())
                .await
                .unwrap();
        }
        assert_eq!(page.total, 3, "{backend:?}: {:?}", page.items);
        let group = |kind: &str, function: &str| {
            page.items
                .iter()
                .find(|e| e.kind == kind && e.source_function == function)
                .unwrap_or_else(|| panic!("no group {kind} {function}"))
        };
        assert_eq!(
            group("Oban.PerformError", "Mydia.Jobs.A.perform/2").occurrences_count,
            2
        );
        assert_eq!(
            group("Oban.PerformError", "Mydia.Jobs.B.perform/2").occurrences_count,
            1
        );
        assert_eq!(
            group("RuntimeError", "Mydia.Jobs.A.perform/2").occurrences_count,
            1
        );
    }
}

/// First reports of one error that arrive together must all be stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_first_reports_share_one_group() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let clock = Arc::new(MutableClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let system = System::new(test_db.db().clone(), clock);
        for round in 0..5 {
            let occurrence = || {
                NewErrorOccurrence::from_report(worker_report(
                    "RuntimeError",
                    "boom",
                    &format!("Mydia.Jobs.Round{round}"),
                ))
            };
            let (a, b, c) = tokio::join!(
                system.record_error(occurrence()),
                system.record_error(occurrence()),
                system.record_error(occurrence()),
            );
            let ids = [a, b, c].map(|r| r.unwrap_or_else(|e| panic!("{backend:?}: {e}")).0.id);
            assert!(ids.iter().all(|id| *id == ids[0]), "{backend:?}: {ids:?}");
        }
    }
}
