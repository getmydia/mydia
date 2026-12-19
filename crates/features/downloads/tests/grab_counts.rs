//! `TrackerGrabCounts` over the `downloads` table and the production
//! `skip_capped_trackers` path that resolves it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::http::header::CONTENT_TYPE;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use common::{ctx, spawn_router};
use mydia_config::SettingsRegistry;
use mydia_db::harness::{backends, execute_all};
use mydia_downloads::{DownloadsFeature, DownloadsTrackerGrabCounts};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_indexers::configs::{ConfigStore, IndexerConfigInput, TrackerRuleInput};
use mydia_indexers::hooks::TrackerGrabCounts as _;
use mydia_indexers::{IndexersFeature, IndexersService, SearchAllOptions};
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

async fn spawn_indexer(title: &str, guid: &str) -> String {
    let xml = format!(
        r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <title>{title}</title>
  <guid>{guid}</guid>
  <enclosure url="http://example.test/dl/{guid}.torrent" length="1000"/>
  <torznab:attr name="category" value="2040"/>
  <torznab:attr name="seeders" value="20"/>
</item></channel></rss>"#
    );
    let app = Router::new().fallback(move || {
        let xml = xml.clone();
        async move { ([(CONTENT_TYPE, "application/xml")], xml) }
    });
    spawn_router(app).await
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

async fn configure_trackers(state: &AppState, grab_limit: i32) {
    let capped_base = spawn_indexer("Capped Release 1080p", "capped-1").await;
    let open_base = spawn_indexer("Open Release 1080p", "open-1").await;
    let store = ConfigStore::new(state.db.clone(), state.config.clone());
    store
        .create_indexer(IndexerConfigInput {
            name: Some("CappedTracker".to_owned()),
            kind: Some("jackett".to_owned()),
            base_url: Some(capped_base),
            api_key: Some("key".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    store
        .create_indexer(IndexerConfigInput {
            name: Some("OpenTracker".to_owned()),
            kind: Some("jackett".to_owned()),
            base_url: Some(open_base),
            api_key: Some("key".to_owned()),
            ..Default::default()
        })
        .await
        .unwrap();
    store
        .create_tracker_rule(TrackerRuleInput {
            tracker: Some("CappedTracker".to_owned()),
            grab_limit: Some(grab_limit),
            ..TrackerRuleInput::default()
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn grab_counts_counts_last_24h_by_tracker_key() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let db = ctx.db.db();
        let now = fixed_now();
        // Two recent rows plus one spelling that differs by case/whitespace:
        // all three merge under `cappedtracker`.
        download_row(db, Some("CappedTracker"), now - Duration::minutes(10)).await;
        download_row(db, Some("CappedTracker"), now - Duration::minutes(20)).await;
        download_row(db, Some(" CappedTracker "), now - Duration::minutes(30)).await;
        // Outside the rolling 24h window: not counted.
        download_row(db, Some("CappedTracker"), now - Duration::hours(25)).await;
        // On the cutoff is included (`inserted_at >= cutoff`).
        download_row(db, Some("BoundaryTracker"), now - Duration::hours(24)).await;
        download_row(
            db,
            Some("BoundaryTracker"),
            now - Duration::hours(24) - Duration::seconds(1),
        )
        .await;
        download_row(db, Some("OpenTracker"), now - Duration::hours(1)).await;
        // Rows without an indexer do not count.
        download_row(db, None, now).await;

        let clock: Arc<dyn mydia_core::clock::Clock> = ctx.clock.clone();
        let hook = DownloadsTrackerGrabCounts::new(db.clone(), clock);
        let counts = hook.grab_counts().await.unwrap();
        assert_eq!(counts.get("cappedtracker"), Some(&3), "{backend:?}");
        assert_eq!(counts.get("boundarytracker"), Some(&1), "{backend:?}");
        assert_eq!(counts.get("opentracker"), Some(&1), "{backend:?}");
        assert_eq!(counts.len(), 3, "{backend:?} {counts:?}");
    }
}

#[tokio::test]
async fn search_all_enforces_grab_caps_through_registered_downloads_hook() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        configure_trackers(&state, 2).await;
        let now = fixed_now();
        // Three rows name CappedTracker but only two are inside 24h; those
        // two reach the grab_limit of 2.
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(1)).await;
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(2)).await;
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(25)).await;

        let service = IndexersService::from_state(&state);
        let response = service
            .search_all(
                "Release",
                &SearchAllOptions {
                    skip_capped_trackers: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(response.indexers_searched, 2, "{backend:?}");
        let titles: Vec<_> = response.results.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, vec!["Open Release 1080p"], "{response:?}");

        // Manual searches keep the capped tracker's results.
        let response = service
            .search_all("Release", &SearchAllOptions::default())
            .await
            .unwrap();
        let titles: HashSet<_> = response.results.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(
            titles,
            HashSet::from(["Open Release 1080p", "Capped Release 1080p"]),
            "{response:?}"
        );
    }
}

#[tokio::test]
async fn search_all_does_not_count_grabs_older_than_24h() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let state = build_state(&ctx);
        configure_trackers(&state, 2).await;
        let now = fixed_now();
        // Two old rows and one recent row: counting the old rows would reach
        // the cap of 2, but only one grab is inside the last 24h.
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(25)).await;
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(30)).await;
        download_row(&state.db, Some("CappedTracker"), now - Duration::hours(2)).await;

        let service = IndexersService::from_state(&state);
        let response = service
            .search_all(
                "Release",
                &SearchAllOptions {
                    skip_capped_trackers: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let titles: HashSet<_> = response.results.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(
            titles,
            HashSet::from(["Open Release 1080p", "Capped Release 1080p"]),
            "{response:?}"
        );
    }
}
