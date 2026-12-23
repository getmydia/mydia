//! Library root probes for system's fatal health alerts.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_library::Library;
use mydia_library::health_hooks::LibraryRootHealth;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory, ScanRecord};
use mydia_system::hooks::{LibraryRootHealthSource, LibraryRootState};

struct FakePaths(Vec<LibraryPathData>);

#[async_trait]
impl LibraryPathDirectory for FakePaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self.0.clone())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.0.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(
        &self,
        ids: &[uuid::Uuid],
    ) -> Result<std::collections::HashMap<uuid::Uuid, String>, String> {
        Ok(self
            .0
            .iter()
            .filter_map(|p| {
                let id = uuid::Uuid::parse_str(&p.id).ok()?;
                ids.contains(&id).then(|| (id, p.path.clone()))
            })
            .collect())
    }

    async fn record_scan(&self, _id: uuid::Uuid, _record: ScanRecord) -> Result<(), String> {
        Ok(())
    }

    async fn disabled(&self, _id: &str) -> Result<bool, String> {
        Ok(false)
    }

    async fn default_path(&self, _kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn category_paths(&self, _id: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    async fn display_name(&self, _id: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

fn path_data(id: &str, path: &str) -> LibraryPathData {
    LibraryPathData {
        id: id.to_owned(),
        path: path.to_owned(),
        r#type: "mixed".to_owned(),
        monitored: true,
        scan_interval: None,
        last_scan_at: None,
        auto_organize: false,
        auto_import: false,
        write_nfo: false,
        auto_rename: false,
        tv_metadata_source: None,
    }
}

#[tokio::test]
async fn failing_roots_reports_missing_local_roots_and_skips_s3() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let existing = tempfile::tempdir().unwrap();
        let missing = existing.path().join("not-a-folder");
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let events = EventBus::new(8);
        let paths = FakePaths(vec![
            path_data("lp-ok", &existing.path().to_string_lossy()),
            path_data("lp-missing", &missing.to_string_lossy()),
            path_data("lp-s3", "s3://media/movies"),
        ]);
        let library =
            Library::new(test_db.db().clone(), clock, events).with_library_paths(Arc::new(paths));
        let roots = LibraryRootHealth::new();
        roots.configure(library);
        let failing = roots.failing_roots().await.unwrap();
        assert_eq!(failing.len(), 1, "{failing:?}");
        assert_eq!(failing[0].key, "lp-missing");
        assert_eq!(failing[0].path, missing.to_string_lossy());
        assert_eq!(failing[0].state, LibraryRootState::Missing);

        // Without a configured library (before `start`), roots read as clear.
        let unconfigured = LibraryRootHealth::new();
        assert!(unconfigured.failing_roots().await.unwrap().is_empty());
    }
}
