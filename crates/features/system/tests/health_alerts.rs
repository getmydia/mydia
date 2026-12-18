//! Fatal health alerts: the evaluator's grace/clear windows and the watcher's
//! observations through the slice hooks.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test: a setup failure must fail the test"
)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{TimeDelta, TimeZone as _, Utc};
use mydia_core::clock::FixedClock;
use mydia_http::services::ServicesBuilder;
use mydia_system::HealthAlerts;
use mydia_system::hooks::{
    DownloadClientHealthSource, IndexerHealthSource, LibraryRootHealthSource,
    LibraryRootObservation, LibraryRootState,
};

#[derive(Default)]
struct FakeSources {
    clients: Mutex<Vec<String>>,
    indexers: Mutex<Vec<String>>,
    roots: Mutex<Vec<LibraryRootObservation>>,
    fail_clients: Mutex<bool>,
}

#[async_trait]
impl DownloadClientHealthSource for FakeSources {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        if *self.fail_clients.lock().unwrap() {
            return Err("database asleep".to_owned());
        }
        Ok(self.clients.lock().unwrap().clone())
    }
}

#[async_trait]
impl IndexerHealthSource for FakeSources {
    async fn statuses(&self) -> Result<Vec<String>, String> {
        Ok(self.indexers.lock().unwrap().clone())
    }
}

#[async_trait]
impl LibraryRootHealthSource for FakeSources {
    async fn failing_roots(&self) -> Result<Vec<LibraryRootObservation>, String> {
        Ok(self.roots.lock().unwrap().clone())
    }
}

fn setup() -> (Arc<FakeSources>, Arc<FixedClock>, Arc<HealthAlerts>) {
    let sources = Arc::new(FakeSources::default());
    let mut builder = ServicesBuilder::default();
    builder
        .insert::<dyn DownloadClientHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn IndexerHealthSource>(sources.clone())
        .unwrap();
    builder
        .insert::<dyn LibraryRootHealthSource>(sources.clone())
        .unwrap();
    let services = builder.build();
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap(),
    ));
    let alerts = Arc::new(HealthAlerts::new(clock.clone()));
    alerts.configure(services);
    (sources, clock, alerts)
}

#[tokio::test]
async fn alerts_raise_after_ten_minutes_and_clear_after_five() {
    let (sources, clock, alerts) = setup();
    *sources.clients.lock().unwrap() = vec!["unhealthy".to_owned(), "disabled".to_owned()];

    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(9));
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(1));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 1);
    assert_eq!(raised[0].key, "all_download_clients_down");
    assert_eq!(raised[0].title, "Every download client is unreachable");
    assert_eq!(raised[0].fix_path, "/admin/clients");
    assert_eq!(raised[0].detail, None);
    assert_eq!(
        raised[0].since,
        Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
    );
    assert_eq!(alerts.current(), raised);

    // A disabled-only or empty list is not an outage.
    *sources.clients.lock().unwrap() = vec!["disabled".to_owned()];
    clock.advance(TimeDelta::minutes(1));
    assert_eq!(
        alerts.refresh().await.len(),
        1,
        "clear period still running"
    );
    clock.advance(TimeDelta::minutes(4));
    assert!(
        alerts.refresh().await.is_empty(),
        "five clear minutes drop it"
    );
}

#[tokio::test]
async fn indexers_and_missing_library_roots_observe_with_their_fix_paths() {
    let (sources, clock, alerts) = setup();
    *sources.indexers.lock().unwrap() = vec!["unhealthy".to_owned(), "unhealthy".to_owned()];
    *sources.roots.lock().unwrap() = vec![
        LibraryRootObservation {
            key: "lp-movies".to_owned(),
            path: "/srv/movies".to_owned(),
            state: LibraryRootState::Missing,
        },
        LibraryRootObservation {
            key: "lp-share".to_owned(),
            path: "/mnt/share".to_owned(),
            state: LibraryRootState::Timeout,
        },
    ];
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    let raised = alerts.refresh().await;
    assert_eq!(raised.len(), 3, "{raised:?}");
    let find = |key: &str| raised.iter().find(|alert| alert.key == key).unwrap();
    let indexers = find("all_indexers_down");
    assert_eq!(indexers.title, "Every indexer is failing");
    assert_eq!(indexers.fix_path, "/admin/indexers");
    let movies = find("library_root_missing:lp-movies");
    assert_eq!(movies.title, "A library folder is missing");
    assert_eq!(
        movies.detail.as_deref(),
        Some("/srv/movies does not exist or is not a folder.")
    );
    assert_eq!(movies.fix_path, "/admin/library-paths");
    let share = find("library_root_missing:lp-share");
    assert_eq!(
        share.detail.as_deref(),
        Some("/mnt/share is not responding. Its drive or network share may be hung.")
    );
}

#[tokio::test]
async fn a_failing_source_reads_as_clear_and_never_raises() {
    let (sources, clock, alerts) = setup();
    *sources.clients.lock().unwrap() = vec!["unhealthy".to_owned()];
    assert!(alerts.refresh().await.is_empty());
    clock.advance(TimeDelta::minutes(10));
    assert_eq!(alerts.refresh().await.len(), 1);
    // The source starts raising: its conditions read as clear, so after the
    // clear period the alert drops rather than inventing a banner.
    *sources.fail_clients.lock().unwrap() = true;
    clock.advance(TimeDelta::minutes(5));
    assert!(alerts.refresh().await.is_empty());
}

#[tokio::test]
async fn scheduler_starts_and_stops_without_panicking() {
    let (_sources, _clock, alerts) = setup();
    alerts.spawn_scheduler();
    alerts.stop_scheduler();
    alerts.stop_scheduler();
}
