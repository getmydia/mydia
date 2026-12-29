//! The `/metrics` families other slices and the HTTP layer feed, as
//! `Mydia.Metrics.Definitions` names them and `Peep.Prometheus` writes them.
//! The job families and the on/off switch are in `browser.rs`.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{any, get};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::clock::SystemClock;
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_events::EventBus;
use mydia_http::metrics::{HttpMetrics, track};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _};
use mydia_jobs::{JOB_DURATION_BUCKETS_MS, JobHistogram};
use mydia_system::SystemFeature;
use mydia_system::hooks::{
    DownloadCounts, DownloadMetricsSource, IndexerCallLabels, IndexerCallMetrics,
    IndexerMetricsSource, LibraryMetrics, LibraryMetricsSource, StreamingMetricsSource,
    StreamingSessionCounts,
};
use tower::ServiceExt as _;

/// Every hook, with fixed answers; `broken` fails those that can.
struct Fake {
    broken: bool,
}

impl Fake {
    fn answer<T>(&self, value: T) -> Result<T, String> {
        if self.broken {
            Err("boom".to_owned())
        } else {
            Ok(value)
        }
    }
}

#[async_trait]
impl LibraryMetricsSource for Fake {
    async fn library_metrics(&self) -> Result<LibraryMetrics, String> {
        self.answer(LibraryMetrics {
            movies: 3,
            tv_shows: 2,
            episodes: BTreeMap::from([
                (("downloaded".to_owned(), true), 7),
                (("missing".to_owned(), false), 4),
            ]),
            media_files: 11,
            size_bytes: 5_000_000_000,
        })
    }
}

#[async_trait]
impl DownloadMetricsSource for Fake {
    async fn download_counts(&self) -> Result<DownloadCounts, String> {
        self.answer(DownloadCounts {
            active: 2,
            failed: 0,
            awaiting_import: 1,
        })
    }

    async fn clients_up(&self) -> Result<BTreeMap<String, bool>, String> {
        self.answer(BTreeMap::from([
            ("Attic \"Seedbox\"".to_owned(), true),
            ("Basement Usenet".to_owned(), false),
        ]))
    }
}

#[async_trait]
impl StreamingMetricsSource for Fake {
    async fn session_counts(&self) -> StreamingSessionCounts {
        StreamingSessionCounts {
            hls_copy: 1,
            hls_transcode: 2,
            direct: 3,
            remux: 0,
        }
    }
}

impl IndexerMetricsSource for Fake {
    fn indexer_calls(&self) -> IndexerCallMetrics {
        let labels = IndexerCallLabels {
            engine: "none".to_owned(),
            indexer_name: "Fictional Tracker".to_owned(),
            kind: "search".to_owned(),
        };
        let mut histogram = JobHistogram::default();
        for ms in [40, 700, 4_000_000] {
            histogram.record(&JOB_DURATION_BUCKETS_MS, Duration::from_millis(ms));
        }
        IndexerCallMetrics {
            totals: BTreeMap::from([
                ((labels.clone(), "ok".to_owned()), 2),
                ((labels.clone(), "timeout".to_owned()), 1),
            ]),
            durations: BTreeMap::from([(labels, histogram)]),
        }
    }
}

/// The system slice's browser routes and two routes to time, as the server
/// assembles them: the layer outermost, a fallback for everything else.
async fn router(test_db: &TestDb, configure: impl FnOnce(&mut ServicesBuilder)) -> Router {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: HashMap::from([("MYDIA_METRICS_ENABLED".to_owned(), "true".to_owned())]),
    };
    let http = Arc::new(HttpMetrics::default());
    let mut services = ServicesBuilder::default();
    services.insert(http.clone()).unwrap();
    configure(&mut services);
    let state = AppState {
        db: test_db.db().clone(),
        events: EventBus::new(16),
        config: ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts),
        clock: Arc::new(SystemClock),
        services: services.build(),
        settings: Arc::new(SettingsRegistry::default()),
    };
    let nested = Router::new()
        .route("/{id}", any(|| async { "found" }))
        .fallback(|| async { StatusCode::NOT_FOUND });
    SystemFeature
        .browser_routes()
        .with_state(state)
        .nest("/api/v1/things", nested)
        .route("/broken", get(|| async { StatusCode::BAD_GATEWAY }))
        .fallback(|| async { "the SPA" })
        .layer(axum::middleware::from_fn_with_state(http, track))
}

async fn send(router: &Router, method: &str, path: &str) -> String {
    let request = Request::builder().method(method).uri(path);
    let response = router
        .clone()
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    String::from_utf8(body.to_vec()).unwrap()
}

/// The lines of one family: its header and its samples.
fn family<'a>(body: &'a str, name: &str) -> Vec<&'a str> {
    let start = body
        .lines()
        .position(|line| line.starts_with(&format!("# HELP {name} ")));
    let Some(start) = start else {
        return Vec::new();
    };
    let mut lines = body.lines().skip(start);
    let help = lines.next();
    help.into_iter()
        .chain(lines.take_while(|line| !line.starts_with("# HELP")))
        .collect()
}

fn insert(services: &mut ServicesBuilder, broken: bool) {
    let fake = Arc::new(Fake { broken });
    services
        .insert::<dyn LibraryMetricsSource>(fake.clone())
        .unwrap();
    services
        .insert::<dyn DownloadMetricsSource>(fake.clone())
        .unwrap();
    services
        .insert::<dyn StreamingMetricsSource>(fake.clone())
        .unwrap();
    services.insert::<dyn IndexerMetricsSource>(fake).unwrap();
}

#[tokio::test]
async fn gauges_of_other_slices_are_exported_like_elixir() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let router = router(&test_db, |services| insert(services, false)).await;
    let body = send(&router, "GET", "/metrics").await;

    let expected = [
        (
            "mydia_library_items",
            vec![
                "# HELP mydia_library_items Movies and shows in the library",
                "# TYPE mydia_library_items gauge",
                "mydia_library_items{type=\"movie\"} 3",
                "mydia_library_items{type=\"tv_show\"} 2",
            ],
        ),
        (
            // Zero-filled over every state and monitored value.
            "mydia_library_episodes",
            vec![
                "# HELP mydia_library_episodes Episodes by availability",
                "# TYPE mydia_library_episodes gauge",
                "mydia_library_episodes{monitored=\"true\",state=\"downloaded\"} 7",
                "mydia_library_episodes{monitored=\"false\",state=\"downloaded\"} 0",
                "mydia_library_episodes{monitored=\"true\",state=\"missing\"} 0",
                "mydia_library_episodes{monitored=\"false\",state=\"missing\"} 4",
                "mydia_library_episodes{monitored=\"true\",state=\"upcoming\"} 0",
                "mydia_library_episodes{monitored=\"false\",state=\"upcoming\"} 0",
                "mydia_library_episodes{monitored=\"true\",state=\"tba\"} 0",
                "mydia_library_episodes{monitored=\"false\",state=\"tba\"} 0",
            ],
        ),
        (
            "mydia_library_media_files",
            vec![
                "# HELP mydia_library_media_files Media files, excluding trash",
                "# TYPE mydia_library_media_files gauge",
                "mydia_library_media_files 11",
            ],
        ),
        (
            "mydia_library_size_bytes",
            vec![
                "# HELP mydia_library_size_bytes Bytes of media, excluding trash",
                "# TYPE mydia_library_size_bytes gauge",
                "mydia_library_size_bytes 5000000000",
            ],
        ),
        (
            "mydia_downloads",
            vec![
                "# HELP mydia_downloads Downloads by derived state",
                "# TYPE mydia_downloads gauge",
                "mydia_downloads{state=\"active\"} 2",
                "mydia_downloads{state=\"failed\"} 0",
                "mydia_downloads{state=\"awaiting_import\"} 1",
            ],
        ),
        (
            "mydia_download_client_up",
            vec![
                "# HELP mydia_download_client_up 1 when the client's last health check passed",
                "# TYPE mydia_download_client_up gauge",
                "mydia_download_client_up{client=\"Attic \\\"Seedbox\\\"\"} 1",
                "mydia_download_client_up{client=\"Basement Usenet\"} 0",
            ],
        ),
        (
            "mydia_hls_sessions",
            vec![
                "# HELP mydia_hls_sessions Running HLS sessions",
                "# TYPE mydia_hls_sessions gauge",
                "mydia_hls_sessions{mode=\"copy\"} 1",
                "mydia_hls_sessions{mode=\"transcode\"} 2",
            ],
        ),
        (
            "mydia_direct_play_sessions",
            vec![
                "# HELP mydia_direct_play_sessions Running direct-play and remux sessions",
                "# TYPE mydia_direct_play_sessions gauge",
                "mydia_direct_play_sessions{kind=\"direct\"} 3",
                "mydia_direct_play_sessions{kind=\"remux\"} 0",
            ],
        ),
    ];
    for (name, lines) in expected {
        assert_eq!(family(&body, name), lines, "{body}");
    }
}

#[tokio::test]
async fn indexer_calls_are_exported_like_elixir() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let router = router(&test_db, |services| insert(services, false)).await;
    let body = send(&router, "GET", "/metrics").await;

    let labels = "engine=\"none\",indexer_name=\"Fictional Tracker\",kind=\"search\"";
    assert_eq!(
        family(&body, "mydia_indexer_search_total"),
        [
            "# HELP mydia_indexer_search_total Indexer calls by indexer, engine, kind and outcome",
            "# TYPE mydia_indexer_search_total counter",
            &format!("mydia_indexer_search_total{{{labels},outcome=\"ok\"}} 2"),
            &format!("mydia_indexer_search_total{{{labels},outcome=\"timeout\"}} 1"),
        ],
        "{body}"
    );
    let name = "mydia_indexer_search_duration_milliseconds";
    let mut expected = vec![
        format!("# HELP {name} Indexer call duration, failures included"),
        format!("# TYPE {name} histogram"),
    ];
    for (le, count) in [
        ("100.0", 1),
        ("500.0", 1),
        ("1.0e3", 2),
        ("5.0e3", 2),
        ("1.5e4", 2),
        ("6.0e4", 2),
        ("3.0e5", 2),
        ("9.0e5", 2),
        ("3.6e6", 2),
        ("+Inf", 3),
    ] {
        expected.push(format!("{name}_bucket{{{labels},le=\"{le}\"}} {count}"));
    }
    expected.push(format!("{name}_sum{{{labels}}} 4000740"));
    expected.push(format!("{name}_count{{{labels}}} 3"));
    assert_eq!(family(&body, name), expected, "{body}");
}

#[tokio::test]
async fn a_failing_source_only_loses_its_own_families() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let router = router(&test_db, |services| insert(services, true)).await;
    let body = send(&router, "GET", "/metrics").await;
    assert!(!body.contains("mydia_library_"), "{body}");
    assert!(!body.contains("mydia_download"), "{body}");
    assert!(body.contains("mydia_hls_sessions{"), "{body}");
    assert!(body.contains("mydia_uptime_seconds "), "{body}");
}

#[tokio::test]
async fn http_requests_are_timed_by_route_pattern() {
    let test_db = TestDb::migrated(Backend::Sqlite).await;
    let router = router(&test_db, |_| {}).await;
    let body = send(&router, "GET", "/metrics").await;
    assert!(!body.contains("mydia_http_"), "{body}");

    for (method, path) in [
        ("GET", "/api/v1/things/first-secret"),
        ("GET", "/api/v1/things/second-secret"),
        ("HEAD", "/api/v1/things/third-secret"),
        ("XYZZY", "/api/v1/things/first-secret"),
        ("GET", "/broken"),
        // Not counted: preflights, health checks, scrapes and whatever a
        // fallback answers.
        ("OPTIONS", "/api/v1/things/first-secret"),
        ("GET", "/health"),
        ("GET", "/api/v1/things/no/such/route"),
        ("GET", "/movies/first-secret"),
    ] {
        send(&router, method, path).await;
    }
    let body = send(&router, "GET", "/metrics").await;
    let name = "mydia_http_request_duration_milliseconds";
    let lines = family(&body, name);
    assert_eq!(
        lines[..2],
        [
            format!("# HELP {name} HTTP request duration by route pattern"),
            format!("# TYPE {name} histogram"),
        ]
    );
    let counts: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.strip_prefix("mydia_http_request_duration_milliseconds_count"))
        .collect();
    assert_eq!(
        counts,
        [
            "{method=\"GET\",route=\"/api/v1/things/:id\",status_class=\"2xx\"} 3",
            "{method=\"GET\",route=\"/broken\",status_class=\"5xx\"} 1",
            "{method=\"unknown\",route=\"/api/v1/things/:id\",status_class=\"2xx\"} 1",
        ],
        "{body}"
    );
    let bounds: Vec<&str> = lines
        .iter()
        .filter(|line| line.contains("route=\"/broken\""))
        .filter_map(|line| line.split_once("le=\"")?.1.split_once('"'))
        .map(|(le, _)| le)
        .collect();
    assert_eq!(
        bounds,
        [
            "5.0", "10.0", "25.0", "50.0", "100.0", "250.0", "500.0", "1.0e3", "5.0e3", "3.0e4",
            "+Inf"
        ]
    );
    assert!(!body.contains("secret"), "{body}");
}
