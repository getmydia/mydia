//! `TrackerGrabRecency` over the `downloads` table and the tracker stale
//! check that resolves it through the hook `DownloadsFeature::provide`
//! registers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::sync::Arc;

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use common::ctx;
use mydia_config::SettingsRegistry;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::{DownloadsFeature, DownloadsTrackerGrabRecency};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::configs::tracker_key;
use mydia_indexers::hooks::TrackerGrabRecency as _;
use mydia_indexers::{IndexersFeature, IndexersService};
use uuid::Uuid;

fn fixed_now() -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(common::NOW_SECS, 0).unwrap()
}

async fn download_row(db: &mydia_db::Db, indexer: Option<&str>, at: DateTime<Utc>) {
    let id = Uuid::new_v4();
    let ts = at.to_rfc3339_opts(SecondsFormat::Secs, true);
    let indexer = indexer.map_or_else(|| "NULL".to_owned(), |value| format!("'{value}'"));
    execute_all(
        db,
        &[&format!(
            "INSERT INTO downloads (id, indexer, title, inserted_at, updated_at) \
             VALUES ('{id}', {indexer}, 'Release', '{ts}', '{ts}')"
        )],
    )
    .await;
}

async fn tracker_rule(db: &mydia_db::Db, tracker: &str, at: DateTime<Utc>) {
    let id = Uuid::new_v4();
    let key = tracker_key(tracker);
    let ts = at.to_rfc3339_opts(SecondsFormat::Secs, true);
    execute_all(
        db,
        &[&format!(
            "INSERT INTO tracker_rule_configs \
             (id, tracker, tracker_key, inserted_at, updated_at) \
             VALUES ('{id}', '{tracker}', '{key}', '{ts}', '{ts}')"
        )],
    )
    .await;
}

fn build_state(ctx: &common::Ctx) -> AppState {
    let mut services = ServicesBuilder::default();
    let provide_ctx = ProvideCtx {
        db: ctx.db.db().clone(),
        events: EventBus::new(64),
        clock: ctx.clock.clone(),
        config: ctx.config.clone(),
    };
    DownloadsFeature
        .provide(&provide_ctx, &mut services)
        .unwrap();
    IndexersFeature
        .provide(&provide_ctx, &mut services)
        .unwrap();
    AppState {
        db: provide_ctx.db,
        events: provide_ctx.events,
        config: provide_ctx.config,
        clock: provide_ctx.clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    }
}

#[tokio::test]
async fn grab_recency_reports_latest_grab_per_tracker_key() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let db = ctx.db.db();
        let now = fixed_now();
        let cutoff = now - Duration::days(30);

        // Case and whitespace spellings merge under one key and the newest
        // grab wins.
        download_row(db, Some("Copper Reel"), now - Duration::minutes(10)).await;
        download_row(db, Some("COPPER REEL"), now - Duration::minutes(5)).await;
        download_row(db, Some(" copper reel "), now - Duration::minutes(20)).await;
        // Outside the window: not reported.
        download_row(db, Some("OldTracker"), cutoff - Duration::seconds(1)).await;
        // On the cutoff is included.
        download_row(db, Some("BoundaryTracker"), cutoff).await;
        // Rows without an indexer are ignored.
        download_row(db, None, now).await;

        let hook = DownloadsTrackerGrabRecency::new(db.clone());
        let grabs = hook.last_grabs_since(cutoff).await.unwrap();
        assert_eq!(
            grabs.get("copper reel"),
            Some(&(now - Duration::minutes(5))),
            "{backend:?} {grabs:?}"
        );
        assert_eq!(
            grabs.get("boundarytracker"),
            Some(&cutoff),
            "{backend:?} {grabs:?}"
        );
        assert!(!grabs.contains_key("oldtracker"), "{backend:?} {grabs:?}");
        assert_eq!(grabs.len(), 2, "{backend:?} {grabs:?}");
    }
}

#[tokio::test]
async fn list_trackers_treats_a_recent_grab_as_fresh_without_a_sighting() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        let now = fixed_now();
        tracker_rule(&state.db, "Copper Reel", now - Duration::days(60)).await;
        tracker_rule(&state.db, "Old Grab", now - Duration::days(60)).await;
        tracker_rule(&state.db, "Ghost Reel", now - Duration::days(60)).await;
        download_row(&state.db, Some("COPPER REEL"), now - Duration::days(5)).await;
        download_row(&state.db, Some("Old Grab"), now - Duration::days(31)).await;

        let service = IndexersService::from_state(&state);
        let rows = service.list_trackers().await.unwrap();
        let row = |key: &str| {
            rows.iter()
                .find(|row| row.key == key)
                .unwrap_or_else(|| panic!("missing tracker {key} in {rows:?}"))
        };

        let copper = row("copper reel");
        assert_eq!(copper.last_seen_at, None, "{backend:?}");
        assert!(!copper.stale, "{backend:?}");

        assert!(row("old grab").stale, "{backend:?}");
        assert!(row("ghost reel").stale, "{backend:?}");
    }
}
