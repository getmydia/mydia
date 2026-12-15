//! `library_path_exists`, the check other slices use for stored path ids.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use chrono::{TimeZone as _, Utc};
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_settings::entities::library_paths;
use mydia_settings::library_path_exists;
use sea_orm::{ActiveModelTrait as _, IntoActiveModel as _};

#[tokio::test]
async fn library_path_exists_finds_only_stored_ids() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let now = UtcSeconds::new(Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap());
        let id = uuid::Uuid::new_v4();
        library_paths::Model {
            id: DbUuid(id),
            path: "/media/movies".to_owned(),
            r#type: "movies".to_owned(),
            monitored: Some(true),
            scan_interval: None,
            last_scan_at: None,
            last_scan_status: None,
            last_scan_error: None,
            quality_profile_id: None,
            updated_by_id: None,
            inserted_at: now,
            updated_at: now,
            from_env: false,
            disabled: false,
            category_paths: None,
            auto_organize: None,
            auto_import: None,
            auto_rename: None,
            write_nfo: false,
            tv_metadata_source: "tvdb".to_owned(),
            default_for_movies: false,
            default_for_series: false,
            name: None,
        }
        .into_active_model()
        .insert(db.conn())
        .await
        .unwrap();
        assert!(library_path_exists(db, id).await.unwrap());
        assert!(!library_path_exists(db, uuid::Uuid::new_v4()).await.unwrap());
    }
}
