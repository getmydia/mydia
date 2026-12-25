//! The library gauges of `GET /metrics` (`Mydia.Metrics.ContextCountsTest`).
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_core::clock::FixedClock;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{Feature as _, ProvideCtx};
use mydia_library::LibraryFeature;
use mydia_system::hooks::{LibraryMetrics, LibraryMetricsSource};

use crate::common::{Episode, File, Fixture, Item};

/// The hook as the slice registers it.
async fn source(test_db: &TestDb) -> Arc<dyn LibraryMetricsSource> {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::new(),
    };
    let ctx = ProvideCtx {
        db: test_db.db().clone(),
        events: EventBus::new(8),
        clock: Arc::new(FixedClock::new("2026-06-15T12:00:00Z".parse().unwrap())),
        config: ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts),
    };
    let mut services = ServicesBuilder::default();
    LibraryFeature.provide(&ctx, &mut services).unwrap();
    services.build().get().unwrap()
}

#[tokio::test]
async fn library_metrics_count_items_episodes_and_untrashed_files() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let source = source(&test_db).await;
        assert_eq!(
            source.library_metrics().await.unwrap(),
            LibraryMetrics::default(),
            "{backend:?}"
        );

        let fx = Fixture::new(test_db.db());
        let movie = fx.insert_movie(Item::new("Quiet Meridian")).await;
        let show = fx.insert_show(Item::new("The Salt Orchard")).await;
        let sized = |size: i64| {
            let mut file = File::new();
            file.size = Some(size);
            file
        };
        // More than 32 bits, and a file whose size is unknown.
        fx.insert_movie_file(movie, sized(6_000_000_000)).await;
        fx.insert_movie_file(movie, File::new()).await;

        let episode = |number: i32, date: &str| Episode::new(1, number).aired(date);
        let first = fx
            .insert_episode_with(show, &episode(1, "2026-06-01"))
            .await;
        // The second episode of a two-episode file, not aired yet.
        let second = fx
            .insert_episode_with(show, &episode(2, "2026-06-30"))
            .await;
        fx.insert_episode_file(&[first, second], sized(1_000)).await;
        fx.insert_episode_file(&[first], sized(10)).await;
        // Aired today is missing; trash and extras do not make an episode
        // downloaded, but an extra is still a file.
        let today = fx
            .insert_episode_with(show, &episode(3, "2026-06-15"))
            .await;
        fx.insert_episode_file(&[today], sized(77).trashed()).await;
        fx.insert_episode_file(&[today], sized(5).extra("trailer"))
            .await;
        fx.insert_episode_with(show, &episode(4, "2026-06-02").monitored(false))
            .await;
        fx.insert_episode_with(show, &episode(5, "2026-06-16"))
            .await;
        fx.insert_episode(show, 6, None, true).await;

        let state = |name: &str, monitored: bool| (name.to_owned(), monitored);
        assert_eq!(
            source.library_metrics().await.unwrap(),
            LibraryMetrics {
                movies: 1,
                tv_shows: 1,
                episodes: BTreeMap::from([
                    (state("downloaded", true), 2),
                    (state("missing", true), 1),
                    (state("missing", false), 1),
                    (state("upcoming", true), 1),
                    (state("tba", true), 1),
                ]),
                media_files: 5,
                size_bytes: 6_000_001_015,
            },
            "{backend:?}"
        );
    }
}
