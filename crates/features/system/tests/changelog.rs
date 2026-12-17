//! Bundled changelog and `/api/v1/system/changelog`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, api_router};
use mydia_system::SystemFeature;
use mydia_system::changelog;
use mydia_system::hooks::ChangelogSeen;
use serde_json::Value;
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

async fn make_app_with_hook(test_db: &TestDb, hook: Option<Arc<dyn ChangelogSeen>>) -> Router {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    if let Some(hook) = hook {
        services.insert::<dyn ChangelogSeen>(hook).unwrap();
    }
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config,
        clock: Arc::new(FixedClock::new(now)),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let features: Vec<Arc<dyn mydia_http::Feature>> = vec![Arc::new(SystemFeature)];
    api_router(state, &features)
}

async fn make_app(test_db: &TestDb) -> Router {
    make_app_with_hook(test_db, None).await
}

#[tokio::test]
async fn changelog_lists_bundled_entries_and_unseen_flag() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let router = make_app(&test_db).await;

    // Requires signed-in user.
    let unauth = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Signed-in regular user gets all bundled entries newest first.
    let res = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog?since=0.19.0")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["latest"], "0.20.0");
    let entries = body["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 44);
    assert_eq!(entries[0]["version"], "0.20.0");
    assert_eq!(entries[0]["unseen"], true);
    assert_eq!(entries[1]["version"], "0.19.1");
    assert_eq!(entries[1]["unseen"], true);
    assert_eq!(entries[2]["version"], "0.19.0");
    assert_eq!(entries[2]["unseen"], false);
    assert_eq!(entries.last().unwrap()["version"], "0.2.0");

    let html = entries[0]["html"].as_str().unwrap();
    assert!(
        html.contains("<h2>Built-in VPN and downloads</h2>"),
        "{html}"
    );
    assert!(html.contains("<strong>"), "{html}");
    assert!(html.contains("<code>"), "{html}");

    // Unparseable `since` marks nothing unseen (Elixir `Changelog.unseen/1`).
    let invalid = changelog::entries(Some("not-a-version"));
    assert!(invalid.entries.iter().all(|e| !e.unseen));
}

struct FakeSeen {
    seen: Mutex<Option<String>>,
    marked: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ChangelogSeen for FakeSeen {
    async fn last_seen(&self, _user_id: Uuid) -> Result<Option<String>, String> {
        Ok(self.seen.lock().unwrap().clone())
    }

    async fn mark_seen(&self, _user_id: Uuid, version: &str) -> Result<(), String> {
        *self.seen.lock().unwrap() = Some(version.to_owned());
        self.marked.lock().unwrap().push(version.to_owned());
        Ok(())
    }
}

#[tokio::test]
async fn changelog_reads_and_updates_last_seen_version_through_hook() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let hook = Arc::new(FakeSeen {
        seen: Mutex::new(Some("0.19.0".to_owned())),
        marked: Mutex::new(Vec::new()),
    });
    let router = make_app_with_hook(&test_db, Some(hook.clone())).await;

    let first = router
        .clone()
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body["entries"][0]["version"], "0.20.0");
    assert_eq!(body["entries"][0]["unseen"], true);
    assert_eq!(body["entries"][1]["unseen"], true);
    assert_eq!(body["entries"][2]["version"], "0.19.0");
    assert_eq!(body["entries"][2]["unseen"], false);
    assert_eq!(*hook.marked.lock().unwrap(), vec!["0.20.0".to_owned()]);

    // The next read uses the stored version, so nothing is unseen and the
    // preference is not rewritten.
    let second = router
        .oneshot(
            Request::get("/api/v1/system/changelog")
                .header(header::AUTHORIZATION, "Bearer user-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        body["entries"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["unseen"] == false)
    );
    assert_eq!(hook.marked.lock().unwrap().len(), 1);
}
