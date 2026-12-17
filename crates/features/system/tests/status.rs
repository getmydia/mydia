//! `System::status` and the `/health` browser route, on every backend.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_system::status::Adapter;
use mydia_system::{System, SystemFeature};
use serde_json::Value;
use tower::ServiceExt as _;

async fn config(test_db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts)
}

#[tokio::test]
async fn status_reports_backend() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let config = config(&test_db, &[("DATABASE_URL", test_db.url())]).await;
        let status = System::status(test_db.db(), &config).await;
        let db = &status.database;
        assert!(db.healthy, "{backend:?}");
        assert!(db.size_bytes.unwrap() > 0, "{backend:?}");
        match backend {
            Backend::Sqlite => {
                let path = test_db.url().strip_prefix("sqlite://").unwrap();
                assert_eq!(db.adapter, Adapter::Sqlite);
                assert_eq!(db.path.as_deref(), Some(path));
                assert_eq!(db.exists, Some(true));
                assert_eq!(db.size_bytes, Some(std::fs::metadata(path).unwrap().len()));
                assert_eq!(
                    (db.hostname.as_ref(), db.port, db.database.as_ref()),
                    (None, None, None)
                );
            }
            Backend::Postgres => {
                let url = url::Url::parse(test_db.url()).unwrap();
                assert_eq!(db.adapter, Adapter::Postgres);
                assert_eq!(db.hostname.as_deref(), url.host_str());
                assert_eq!(db.port, Some(url.port().unwrap_or(5432)));
                assert_eq!(
                    db.database.as_deref(),
                    Some(url.path().trim_start_matches('/'))
                );
                assert_eq!((db.path.as_ref(), db.exists), (None, None));
            }
        }
        // The build's version, `0.0.0-dev` without `BUILD_VERSION` (as the Elixir app's).
        assert_eq!(
            status.system.app_version,
            mydia_system::compat::server_version()
        );
        assert!(status.system.runtime_version.starts_with("rustc "));
        assert!(status.system.available_update.is_none());
        assert_eq!(status.system.dev_mode, cfg!(debug_assertions));
        if cfg!(target_os = "linux") {
            assert!(status.system.memory_used_bytes.unwrap() > 0);
        }
        assert_eq!(status.counts.download_clients, None);
        assert_eq!(status.counts.indexers, None);

        let json = serde_json::to_value(&status).unwrap();
        assert!(json["counts"]["indexers"].is_null());
        assert!(json["system"]["uptime_seconds"].is_u64());
    }
}

/// A configured SQLite file that is not there yet: size 0, `exists` false.
#[tokio::test]
async fn status_reports_a_missing_sqlite_file() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let config = config(&test_db, &[("DATABASE_PATH", "/nonexistent/mydia.db")]).await;
    let status = System::status(test_db.db(), &config).await;
    assert_eq!(
        status.database.path.as_deref(),
        Some("/nonexistent/mydia.db")
    );
    assert_eq!(status.database.exists, Some(false));
}

#[tokio::test]
async fn health_shape() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 123_456_000).unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(4),
        config: config(&test_db, &[]).await,
        clock: Arc::new(FixedClock::new(now)),
        services: ServicesBuilder::default().build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let router = SystemFeature.browser_routes().with_state(state);

    let res = router
        .clone()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "application/json");
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "status": "ok",
            "service": "mydia",
            "version": mydia_system::compat::server_version(),
            "dev_mode": cfg!(debug_assertions),
            "timestamp": "2027-01-15T08:00:00.123456Z",
        })
    );

    // Without an authenticator nobody is signed in: `/admin` sends to sign-in.
    let res = router
        .oneshot(Request::get("/admin").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FOUND);
    assert_eq!(res.headers()[header::LOCATION], "/auth/login");
}
