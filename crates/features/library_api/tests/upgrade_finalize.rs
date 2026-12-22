//! The `library_api` slice's `UpgradeFinalize` hook provider: registered in
//! `provide`, configured in `start`, and delegating to
//! `Library::finalize_upgrade`.
#![allow(
    clippy::unwrap_used,
    reason = "test: setup and assertion failures must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::hooks::UpgradeFinalize;
use mydia_library::Library;
use mydia_library_api::LibraryUpgradeFinalizeProvider;
use uuid::Uuid;

async fn setup() -> (TestDb, ConfigHandle, Arc<FixedClock>, EventBus) {
    let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
    ));
    (db, config, clock, EventBus::new(16))
}

#[tokio::test]
async fn unconfigured_provider_refuses_and_configured_delegates() {
    let (db, config, clock, events) = setup().await;
    let provider = LibraryUpgradeFinalizeProvider::default();
    let error = provider.finalize(Uuid::new_v4()).await.unwrap_err();
    assert!(error.contains("not configured"), "{error}");

    let library = Library::from_parts(db.db().clone(), clock.clone(), events.clone(), &config);
    provider.configure(library);
    // Missing media_file_id is a noop outcome, so delegation answers Ok.
    provider.finalize(Uuid::new_v4()).await.unwrap();
}

#[tokio::test]
async fn feature_provides_and_configures_the_hook() {
    let (db, config, clock, events) = setup().await;
    let mut services = ServicesBuilder::default();
    let ctx = ProvideCtx {
        db: db.db().clone(),
        events: events.clone(),
        clock: clock.clone(),
        config: config.clone(),
    };
    mydia_library_api::LibraryApiFeature
        .provide(&ctx, &mut services)
        .unwrap();
    let services = services.build();
    assert!(
        services
            .provided()
            .iter()
            .any(|name| name.ends_with("UpgradeFinalize")),
        "{:?}",
        services.provided()
    );
    let hook = services.get::<dyn UpgradeFinalize>().unwrap();
    // Before start the provider exists but has no Library yet.
    assert!(
        hook.finalize(Uuid::new_v4())
            .await
            .unwrap_err()
            .contains("not configured")
    );

    // `start` fills it once the server's services are frozen. Build an
    // `AppState` around the same services; Library::from_state tolerates the
    // absent optional hooks.
    let state = AppState {
        db: db.db().clone(),
        events,
        config,
        clock,
        services,
        settings: Arc::new(SettingsRegistry::default()),
    };
    mydia_library_api::LibraryApiFeature.start(&state);
    state
        .services
        .get::<dyn UpgradeFinalize>()
        .unwrap()
        .finalize(Uuid::new_v4())
        .await
        .unwrap();
    let _ = db;
}
