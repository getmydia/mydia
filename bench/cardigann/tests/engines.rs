use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::Router;
use axum::routing::get;
use mydia_cardigann_bench::corpus::{Definition, Settings};
use mydia_cardigann_bench::engines::{Builtin, Prowlarr, ProwlarrBased};
use mydia_cardigann_bench::metrics::Failure;
use mydia_cardigann_bench::oracle::Oracle;
use mydia_cardigann_bench::release::Release;
use mydia_cardigann_bench::runner::Contestant;
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_indexers::SearchResult;
use mydia_indexers::adapters::SearchOptions;
use mydia_indexers::cardigann::prowlarr::{
    EngineKind, EngineRequest, EngineRun, GrabFailure, LoadedEngine,
};
use mydia_indexers::download::ResolvedDownload;
use mydia_indexers::error::IndexerError;
use mydia_net::Client;
use serde_json::json;

use crate::common::{HASH, definition, serve};

/// A tracker with one release, whose link redirects to its magnet.
async fn tracker() -> (String, Definition) {
    let router = Router::new()
        .route(
            "/api/search",
            get(|| async {
                axum::Json(json!({"data": {"items": [{
                    "name": "Tin Meadow", "page": "/t/1", "torrent": "/dl/1",
                    "cat": 1, "bytes": 5000, "seeds": 3, "peers": 1,
                }]}}))
            }),
        )
        .route(
            "/dl/1",
            get(|| async {
                let magnet = format!("magnet:?xt=urn:btih:{HASH}&dn=a");
                (axum::http::StatusCode::FOUND, [("location", magnet)])
            }),
        );
    let base = serve(router).await;
    let yaml = include_str!(
        "../../../crates/features/indexers/tests/fixtures/cardigann_wasm/ember-json.yml"
    )
    .replace("https://ember.invalid", &base);
    let mut definition = definition("ember", yaml);
    "Ember".clone_into(&mut definition.name);
    definition.settings = Settings::from([("pin".to_owned(), "1234".to_owned())]);
    (base, definition)
}

async fn local() -> (TestDb, ConfigHandle) {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let options = LoadOptions {
        config_file: "none.yml".into(),
        env: std::collections::HashMap::new(),
    };
    let config = load(&options, db.db()).await.unwrap();
    (db, ConfigHandle::new(config, options))
}

#[tokio::test]
async fn the_builtin_engine_searches_grabs_and_times_its_requests() {
    let (base, definition) = tracker().await;
    let (db, config) = local().await;
    let builtin = Builtin {
        db: db.db().clone(),
        config,
    };
    let tracker = builtin.open(&definition).await.unwrap();
    let found = tracker.search("1080p").await;
    let releases = found.result.unwrap();
    let expected = Release {
        title: "Tin Meadow".to_owned(),
        size: Some(5000),
        info_hash: None,
        link: Some(format!("{base}/dl/1")),
    };
    assert_eq!(releases, [expected]);
    let (wall, network) = (found.wall.unwrap(), found.network.unwrap());
    assert!(
        wall >= network && !network.is_zero(),
        "{wall:?} {network:?}"
    );
    // The second search does not count the first one's requests again.
    let again = tracker.search("").await;
    assert!(again.wall.unwrap() >= again.network.unwrap());
    assert_eq!(tracker.info_hash(&releases[0]).await, Ok(HASH.to_owned()));
}

type Grab = fn() -> Result<ResolvedDownload, GrabFailure>;

/// The stored settings, the limit and whether a person searched.
type Seen = (Option<String>, Option<i64>, bool);

struct FakeEngine {
    grab: Grab,
    seen: Mutex<Vec<Seen>>,
}

#[async_trait]
impl LoadedEngine for FakeEngine {
    async fn search(
        &self,
        req: EngineRequest<'_>,
        query: &str,
        opts: &SearchOptions,
    ) -> EngineRun<Vec<SearchResult>> {
        let config = req.model.config.clone();
        self.seen
            .lock()
            .unwrap()
            .push((config, opts.limit, opts.interactive));
        let result = SearchResult::new("Tin Meadow", 5000, None, None, "https://x.invalid/1", "x");
        EngineRun {
            engine: EngineKind::Prowlarr,
            result: if query.is_empty() {
                Err(IndexerError::Timeout("too slow".to_owned()))
            } else {
                Ok(vec![result])
            },
            promoted_link: None,
            flaresolverr_required: false,
            http_requests: Some(1),
            network_ms: Some(0),
            retry_after_ms: None,
            never_started: false,
        }
    }

    async fn download(
        &self,
        _req: EngineRequest<'_>,
        _url: &str,
    ) -> Result<ResolvedDownload, GrabFailure> {
        (self.grab)()
    }
}

async fn grab_with(grab: Grab) -> (Result<String, Failure>, Arc<FakeEngine>) {
    let (_, definition) = tracker().await;
    let (db, config) = local().await;
    let engine = Arc::new(FakeEngine {
        grab,
        seen: Mutex::default(),
    });
    let based = ProwlarrBased {
        db: db.db().clone(),
        config,
        engine: Arc::clone(&engine) as Arc<dyn LoadedEngine>,
    };
    let tracker = based.open(&definition).await.unwrap();
    let found = tracker.search("1080p").await;
    assert_eq!(found.network, Some(std::time::Duration::ZERO));
    let failure = tracker.search("").await.result.unwrap_err();
    assert_eq!(failure, Failure::new("timeout", "too slow"));
    let hash = tracker.info_hash(&found.result.unwrap()[0]).await;
    (hash, engine)
}

#[tokio::test]
async fn the_prowlarr_based_engine_gets_the_settings_and_the_benchmarks_options() {
    let magnet: Grab = || {
        Ok(ResolvedDownload::Magnet(format!(
            "magnet:?xt=urn:btih:{HASH}"
        )))
    };
    let (hash, engine) = grab_with(magnet).await;
    assert_eq!(hash, Ok(HASH.to_owned()));
    let seen = engine.seen.lock().unwrap();
    assert_eq!(
        seen[0],
        (Some(r#"{"pin":"1234"}"#.to_owned()), Some(1000), false)
    );
}

#[tokio::test]
async fn a_grab_the_prowlarr_based_engine_fails_is_not_left_to_the_builtin_one() {
    let (hash, _) = grab_with(|| Err(GrabFailure::Engine("it broke".to_owned()))).await;
    assert_eq!(hash, Err(Failure::new("engine", "it broke")));
    let refused: Grab = || {
        Err(GrabFailure::Tracker(IndexerError::NotFound(
            "gone".to_owned(),
        )))
    };
    assert_eq!(
        grab_with(refused).await.0,
        Err(Failure::new("not_found", "gone"))
    );
}

#[tokio::test]
async fn a_definition_mydia_cannot_read_is_a_failure() {
    let (db, config) = local().await;
    let builtin = Builtin {
        db: db.db().clone(),
        config,
    };
    let broken = definition("broken", "id: broken".to_owned());
    let failure = builtin.open(&broken).await.err().unwrap();
    assert_eq!(failure.kind, "invalid_config");
}

#[tokio::test]
async fn prowlarr_is_asked_for_its_own_indexer() {
    let router = Router::new()
        .route(
            "/api/v1/indexer",
            get(|| async { axum::Json(json!([{"id": 4, "definitionName": "ember"}])) }),
        )
        .route(
            "/api/v1/search",
            get(|| async { axum::Json(json!([{"title": "Tin Meadow"}])) }),
        );
    let oracle = Oracle::new(Client::direct(), &serve(router).await, "key".to_owned());
    let (_, definition) = tracker().await;
    let tracker = Prowlarr(Arc::new(oracle)).open(&definition).await.unwrap();
    let found = tracker.search("1080p").await;
    assert_eq!(found.result.unwrap()[0].title, "Tin Meadow");
    assert!(found.wall.is_some() && found.network.is_none());
}
