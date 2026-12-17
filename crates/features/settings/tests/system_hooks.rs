//! The `settings` implementation of `system`'s install-id hook.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature as _, ProvideCtx};
use mydia_settings::SettingsFeature;
use mydia_settings::entities::config_settings;
use mydia_system::hooks::InstallIdStore;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};

#[tokio::test]
async fn install_id_store_writes_config_settings_and_reloads_config() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(4),
            clock: Arc::new(FixedClock::new(now)),
            config: config.clone(),
        };
        let mut services = ServicesBuilder::default();
        SettingsFeature.provide(&ctx, &mut services).unwrap();
        let services = services.build();
        let hook = services.get::<dyn InstallIdStore>().unwrap();

        let id = "a".repeat(64);
        hook.store_install_id(&id).await.unwrap();
        let row = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq("update_check.install_id"))
            .one(test_db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.value.as_deref(), Some(id.as_str()), "{backend:?}");
        assert_eq!(row.category, "general");
        assert_eq!(
            config
                .current()
                .overlay_rows()
                .get("update_check.install_id"),
            Some(&id),
            "{backend:?}"
        );

        // A second write updates the single row instead of duplicating it.
        let next = "b".repeat(64);
        hook.store_install_id(&next).await.unwrap();
        let rows = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq("update_check.install_id"))
            .all(test_db.db().conn())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(rows[0].value.as_deref(), Some(next.as_str()));
        assert_eq!(
            config
                .current()
                .overlay_rows()
                .get("update_check.install_id"),
            Some(&next),
            "{backend:?}"
        );
    }
}
