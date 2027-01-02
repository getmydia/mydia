//! The `settings` implementation of `quality`'s default-profile-setting hook.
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
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature as _, ProvideCtx};
use mydia_quality::hooks::DefaultProfileSetting;
use mydia_settings::entities::config_settings;
use mydia_settings::{ConfigReloaded, SettingsFeature};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, TransactionTrait as _};
use uuid::Uuid;

const KEY: &str = "media.default_quality_profile_id";

#[tokio::test]
async fn default_profile_setting_hook_seeds_only_an_absent_row() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let events = EventBus::new(8);
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: events.clone(),
            clock: Arc::new(FixedClock::new(now)),
            config: config.clone(),
        };
        let mut services = ServicesBuilder::default();
        SettingsFeature.provide(&ctx, &mut services).unwrap();
        let services = services.build();
        let hook = services.get::<dyn DefaultProfileSetting>().unwrap();
        let mut reloads = events.subscribe::<ConfigReloaded>();

        let profile_id = Uuid::new_v4();
        assert!(
            hook.seed_default_profile_if_absent(profile_id)
                .await
                .unwrap(),
            "{backend:?}"
        );
        let row = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(KEY))
            .one(test_db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.value.as_deref(),
            Some(profile_id.to_string().as_str()),
            "{backend:?}"
        );
        assert_eq!(row.category, "media");
        assert_eq!(
            row.description.as_deref(),
            Some("Default quality profile for adding media")
        );
        assert_eq!(
            config.current().overlay_rows().get(KEY),
            Some(&profile_id.to_string()),
            "{backend:?}"
        );
        assert_eq!(reloads.try_recv().unwrap().key, KEY);

        // A second call leaves the existing row alone and publishes nothing.
        let other_id = Uuid::new_v4();
        assert!(
            !hook.seed_default_profile_if_absent(other_id).await.unwrap(),
            "{backend:?}"
        );
        assert!(reloads.try_recv().is_err());
        let rows = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(KEY))
            .all(test_db.db().conn())
            .await
            .unwrap();
        assert_eq!(rows.len(), 1, "{backend:?}");
        assert_eq!(
            rows[0].value.as_deref(),
            Some(profile_id.to_string().as_str())
        );

        // A cleared row (empty value) still counts as configured: boot must
        // not re-seed the default over the operator's explicit choice.
        execute_all(
            test_db.db(),
            &[&format!(
                "UPDATE config_settings SET value = '' WHERE key = '{KEY}'"
            )],
        )
        .await;
        config.reload(test_db.db()).await.unwrap();
        assert!(
            !hook.seed_default_profile_if_absent(other_id).await.unwrap(),
            "{backend:?}"
        );
        assert!(reloads.try_recv().is_err());
        let row = config_settings::Entity::find()
            .filter(config_settings::Column::Key.eq(KEY))
            .one(test_db.db().conn())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.value.as_deref(), Some(""), "{backend:?}");
        assert_eq!(
            config.current().overlay_rows().get(KEY).map(String::as_str),
            Some("")
        );
    }
}

#[tokio::test]
async fn store_guide_writes_both_settings_and_replaces_them() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let now = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap();
        let events = EventBus::new(8);
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: events.clone(),
            clock: Arc::new(FixedClock::new(now)),
            config: config.clone(),
        };
        let mut services = ServicesBuilder::default();
        SettingsFeature.provide(&ctx, &mut services).unwrap();
        let services = services.build();
        let hook = services.get::<dyn DefaultProfileSetting>().unwrap();
        let mut reloads = events.subscribe::<ConfigReloaded>();

        let value = |key: &str| config.current().overlay_rows().get(key).cloned();
        for answers in [r#"{"a":1}"#, r#"{"a":2}"#] {
            let profile_id = Uuid::new_v4();
            let txn = test_db.db().conn().begin().await.unwrap();
            hook.store_guide(&txn, profile_id, answers).await.unwrap();
            txn.commit().await.unwrap();
            hook.guide_stored().await.unwrap();
            assert_eq!(value(KEY), Some(profile_id.to_string()), "{backend:?}");
            assert_eq!(
                value("quality.guide").as_deref(),
                Some(answers),
                "{backend:?}"
            );
            assert_eq!(reloads.try_recv().unwrap().key, KEY);
            assert_eq!(reloads.try_recv().unwrap().key, "quality.guide");
            assert!(reloads.try_recv().is_err());
        }
        let rows = config_settings::Entity::find()
            .filter(config_settings::Column::Key.is_in([KEY, "quality.guide"]))
            .all(test_db.db().conn())
            .await
            .unwrap();
        assert_eq!(rows.len(), 2, "{backend:?}");
    }
}
