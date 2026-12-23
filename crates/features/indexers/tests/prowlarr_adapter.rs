//! Searches and grabs through Prowlarr's engine: the real component against
//! local fake trackers.
//!
//! Every adapter here has its own `Slots`. The server's are process-wide, and
//! `cargo test` runs these tests as threads of one process, where a test
//! holding slots would starve the others.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use chrono::{DateTime, TimeZone as _, Utc};
use mydia_cardigann_engine::{Guest, Setting};
use mydia_db::Backend;
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_indexers::adapters::SearchOptions;
use mydia_indexers::cardigann::engine::{BuiltinEngine, CardigannEngines, EngineSource};
use mydia_indexers::cardigann::login::LoginSession;
use mydia_indexers::cardigann::prowlarr::{
    DeliveryError, EngineKind, EngineRequest, EngineRun, GrabFailure, LoadedEngine,
    ProwlarrAdapter, Slots, guest_settings,
};
use mydia_indexers::cardigann::session::SessionManager;
use mydia_indexers::cardigann::{ParsedDefinition, parse_definition};
use mydia_indexers::download::{CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::{cardigann_definitions, cardigann_search_sessions};
use mydia_indexers::error::IndexerError;
use mydia_indexers::model::{SearchResult, TrackerTerms};
use mydia_net::Client;
use mydia_net::gate::AddressPolicy;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::Instant;
use uuid::Uuid;

use crate::cardigann_guest::guest;
use crate::common::{Env, FakeServer, RequestRecord, insert_definition, test_env};

type Answer = (u16, Vec<(String, String)>, Vec<u8>);

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/cardigann_wasm/", $name))
    };
}

const LANTERN: &str = fixture!("lantern-public.yml");
const LANTERN_ROWS: &str = fixture!("lantern-search.html");
const QUILL: &str = fixture!("quill-login.yml");
const QUILL_CAPTCHA: &str = fixture!("quill-captcha.yml");
const LOGGED_OUT: &str = "<html><body>please log in</body></html>";
const NO_ROWS: &str = "<html><body><a href=\"logout.php\">logout</a></body></html>";
const TORRENT: &[u8] =
    b"d4:infod6:lengthi5e4:name1:a12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee";

/// One database, one adapter.
struct Bench {
    env: Env,
    adapter: ProwlarrAdapter,
    slots: Slots,
}

impl Bench {
    async fn new(guest: &Guest, backend: Backend, vars: &[(&str, &str)]) -> Self {
        let env = test_env(backend, vars, "").await;
        let slots = Slots::new();
        let adapter = ProwlarrAdapter::new(
            guest.clone(),
            env.db.db().clone(),
            env.config.clone(),
            env.clock.clone(),
        )
        .with_address_policy(AddressPolicy::Approved)
        .with_slots(slots.clone());
        Self {
            env,
            adapter,
            slots,
        }
    }

    async fn insert(&self, yaml: &str, config: Value) -> cardigann_definitions::Model {
        self.insert_with(yaml, config, None).await
    }

    async fn insert_with(
        &self,
        yaml: &str,
        config: Value,
        active_link: Option<String>,
    ) -> cardigann_definitions::Model {
        insert_definition(&self.env, yaml, Some(config), active_link).await
    }

    async fn reload(&self, model: &cardigann_definitions::Model) -> cardigann_definitions::Model {
        cardigann_definitions::Entity::find_by_id(model.id)
            .one(self.env.db.db().conn())
            .await
            .unwrap()
            .unwrap()
    }

    async fn sessions(&self) -> Vec<cardigann_search_sessions::Model> {
        cardigann_search_sessions::Entity::find()
            .all(self.env.db.db().conn())
            .await
            .unwrap()
    }

    /// The stored cookies, one string per cookie.
    async fn cookies(&self) -> Vec<String> {
        let rows = self.sessions().await;
        assert_eq!(rows.len(), 1);
        serde_json::from_str(&rows[0].cookies).unwrap()
    }

    async fn search(&self, model: &cardigann_definitions::Model) -> EngineRun<Vec<SearchResult>> {
        self.search_with(model, &SearchOptions::default(), Duration::from_mins(1))
            .await
    }

    async fn search_with(
        &self,
        model: &cardigann_definitions::Model,
        opts: &SearchOptions,
        budget: Duration,
    ) -> EngineRun<Vec<SearchResult>> {
        let parsed = parse_definition(&model.definition).unwrap();
        let run = self
            .adapter
            .search(request(model, &parsed, budget), "harbor", opts)
            .await;
        assert_eq!(run.engine, EngineKind::Prowlarr);
        run
    }

    async fn download(
        &self,
        model: &cardigann_definitions::Model,
        url: &str,
    ) -> Result<ResolvedDownload, GrabFailure> {
        let parsed = parse_definition(&model.definition).unwrap();
        self.adapter
            .download(request(model, &parsed, Duration::from_mins(1)), url)
            .await
    }
}

fn start() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn request<'a>(
    model: &'a cardigann_definitions::Model,
    parsed: &'a ParsedDefinition,
    budget: Duration,
) -> EngineRequest<'a> {
    EngineRequest {
        model,
        parsed,
        deadline: Instant::now() + budget,
    }
}

/// Stores a session as the built-in engine and the Indexers page do.
async fn store_session(
    db: &mydia_db::Db,
    model: &cardigann_definitions::Model,
    cookies: &[&str],
    now: DateTime<Utc>,
) {
    let session = LoginSession {
        cookies: cookies.iter().map(|&cookie| cookie.to_owned()).collect(),
        method: None,
    };
    SessionManager::new(db, &Client::direct(), now)
        .store(model, &session)
        .await
        .unwrap();
}

/// `yaml` with its `links:` entry replaced by `links`.
fn linked(yaml: &str, links: &[&str]) -> String {
    let own = yaml
        .lines()
        .find(|line| line.trim_start().starts_with("- https://") && line.ends_with(".invalid/"))
        .unwrap();
    let links: Vec<_> = links.iter().map(|link| format!("  - {link}/")).collect();
    yaml.replace(own, &links.join("\n"))
}

async fn serve(answer: impl Fn(&RequestRecord) -> Answer + Send + Sync + 'static) -> FakeServer {
    FakeServer::start(FakeServer::handler(answer)).await
}

async fn always(status: u16, body: &'static str) -> FakeServer {
    serve(move |_| FakeServer::text(status, body)).await
}

/// A server whose answer can wait on something, such as the database.
async fn serve_async<F, Fut>(answer: F) -> String
where
    F: Fn(String, String) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Answer> + Send + 'static,
{
    let router = Router::new().fallback(move |req: Request| {
        let cookie = req.headers().get("cookie");
        let cookie = cookie.map_or("", |value| value.to_str().unwrap());
        let answer = answer(req.uri().path().to_owned(), cookie.to_owned());
        async move {
            let (status, headers, body) = answer.await;
            let mut response = Response::builder().status(status);
            for (name, value) in headers {
                response = response.header(name, value);
            }
            response.body(Body::from(body)).unwrap()
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    base
}

/// The invented private tracker: rows for a session it handed out, a login
/// form otherwise.
fn quill(seen: &RequestRecord) -> Answer {
    let cookie = seen.headers.get("cookie").map_or("", String::as_str);
    quill_page(&seen.path, cookie, fixture!("quill-login-page.html"))
}

fn quill_page(path: &str, cookie: &str, login_page: &str) -> Answer {
    match path {
        "/login.php" => FakeServer::text(200, login_page),
        "/captcha.png" => FakeServer::text(200, "png"),
        "/takelogin.php" => (
            200,
            vec![("set-cookie".to_owned(), "sid=abc123; Path=/".to_owned())],
            NO_ROWS.as_bytes().to_vec(),
        ),
        "/search" if cookie.contains("sid=abc123") => {
            FakeServer::text(200, fixture!("quill-search.html"))
        }
        _ => FakeServer::text(200, LOGGED_OUT),
    }
}

fn count(server: &FakeServer) -> usize {
    server.requests.lock().unwrap().len()
}

fn paths(server: &FakeServer, method: &str) -> Vec<String> {
    let requests = server.requests.lock().unwrap();
    let matching = requests.iter().filter(|request| request.method == method);
    matching.map(|request| request.path.clone()).collect()
}

fn titles(run: &EngineRun<Vec<SearchResult>>) -> Vec<&str> {
    let results = run.result.as_ref().unwrap();
    results.iter().map(|result| result.title.as_str()).collect()
}

async fn closed_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

fn credentials() -> Value {
    json!({"username": "ada", "password": "pw"})
}

#[tokio::test]
async fn search_maps_releases_and_applies_filters() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        // A row without a size. (One without a category never gets here: the
        // engine drops those itself, manual search or not.)
        let page = LANTERN_ROWS.replace(
            "</tbody>",
            "<tr><td class=\"cat\">2</td><td class=\"name\"><a href=\"/t/103\">Quiet Harbor 2030</a></td>\
             <td class=\"dl\"><a href=\"/dl/103.torrent\">dl</a></td><td class=\"size\">0 GB</td>\
             <td class=\"seed\">90</td><td class=\"leech\">0</td><td class=\"date\">2031-04-01</td></tr></tbody>",
        );
        let server = serve(move |_| FakeServer::text(200, page.clone())).await;
        let bench = Bench::new(&guest, backend, &[]).await;
        let model = bench
            .insert(&linked(LANTERN, &[&server.base]), json!({}))
            .await;

        let run = bench.search(&model).await;
        let base = &server.base;
        let title = "Paper Harbor 2031 1080p WEB-DL x264";
        let expected = SearchResult {
            info_url: Some(format!("{base}/t/101")),
            category: Some(2000),
            published_at: Some(Utc.with_ymd_and_hms(2031, 4, 2, 0, 0, 0).unwrap()),
            download_protocol: Some("torrent".to_owned()),
            guid: Some(format!("{base}/dl/101.torrent")),
            terms: Some(TrackerTerms {
                private: Some(false),
                ..TrackerTerms::default()
            }),
            ..SearchResult::new(
                title,
                1_610_612_736,
                Some(42),
                Some(3),
                format!("{base}/dl/101.torrent"),
                "Lantern",
            )
            .with_quality(title)
        };
        let results = run.result.as_ref().unwrap();
        assert_eq!(results[0], expected);
        assert_eq!(results[1].category, Some(5000));
        assert_eq!(results.len(), 2, "the empty release is dropped");
        assert_eq!(run.promoted_link, None);
        assert!(!run.flaresolverr_required);
        assert_eq!(server.last_request().query_value("q"), Some("harbor"));

        // The filters are the built-in engine's: a manual search keeps the
        // releases it would call invalid, and `min_seeders` applies to both.
        let wait = Duration::from_mins(1);
        for (interactive, min_seeders, expected) in [
            (false, None, vec![42, 7]),
            (false, Some(10), vec![42]),
            (true, None, vec![42, 7, 90]),
            (true, Some(10), vec![42, 90]),
        ] {
            let opts = SearchOptions {
                interactive,
                min_seeders,
                ..SearchOptions::default()
            };
            let run = bench.search_with(&model, &opts, wait).await;
            let mut seeders: Vec<_> = run.result.unwrap().iter().map(|r| r.seeders).collect();
            let mut expected: Vec<_> = expected.into_iter().map(Some).collect();
            seeders.sort_unstable();
            expected.sort_unstable();
            assert_eq!(seeders, expected, "{interactive} {min_seeders:?}");
        }
    }
}

#[tokio::test]
async fn json_xml_and_windows_1251_definitions_search() {
    let Some(guest) = guest() else { return };
    let (willow, _, lossy) = encoding_rs::WINDOWS_1251.encode(fixture!("willow-search.html"));
    assert!(!lossy);
    for (yaml, content_type, body, expected) in [
        (
            fixture!("ember-json.yml"),
            "application/json",
            fixture!("ember-search.json").as_bytes().to_vec(),
            vec!["Tin Meadow 2032 1080p BluRay x265"],
        ),
        (
            fixture!("slate-xml.yml"),
            "application/xml",
            fixture!("slate-search.xml").as_bytes().to_vec(),
            vec![
                "Salt Meridian 2033 720p WEB-DL x264",
                "Hollow Pines S01E02 1080p WEB-DL x264",
            ],
        ),
        (
            fixture!("willow-1251.yml"),
            "text/html; charset=windows-1251",
            willow.into_owned(),
            vec!["Привет Мир 2031 1080p WEB-DL x264"],
        ),
    ] {
        let headers = vec![("content-type".to_owned(), content_type.to_owned())];
        let server = serve(move |_| (200, headers.clone(), body.clone())).await;
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let model = bench
            .insert(&linked(yaml, &[&server.base]), json!({}))
            .await;
        assert_eq!(titles(&bench.search(&model).await), expected);
    }
}

#[test]
fn settings_are_mapped() {
    let declaring = |names: &[&str]| {
        let settings: Vec<_> = names
            .iter()
            .map(|name| format!("{{name: {name}, type: text, label: x}}"))
            .collect();
        let settings = format!("settings: [{}]", settings.join(", "));
        parse_definition(&LANTERN.replace("settings: []", &settings)).unwrap()
    };
    let cases = [
        (
            &["sort", "freeleech", "note"][..],
            json!({"sort": "seeders", "freeleech": false, "pages": 3, "note": "", "gap": " ",
                   "none": null, "empty": [], "bare": {}, "tags": ["a", 2]}),
            None,
            vec![
                ("freeleech", "false"),
                ("pages", "3"),
                ("sort", "seeders"),
                ("tags", "a; 2"),
            ],
        ),
        (
            &["cookie"],
            json!({"cookies": ["a=1", "b=2"]}),
            None,
            vec![("cookie", "a=1; b=2")],
        ),
        (
            &["cookie"],
            json!({"cookie": "own=1", "cookies": "a=1"}),
            None,
            vec![("cookie", "own=1")],
        ),
        (
            &["cookie", "cookies"],
            json!({"cookies": "a=1"}),
            None,
            vec![("cookies", "a=1")],
        ),
        (&["sort"], json!({"cookies": "a=1"}), None, vec![]),
        (
            &["sort"],
            json!({"baseUrl": "https://elsewhere.invalid", "sort": "size"}),
            Some("https://lantern.invalid/sub"),
            vec![
                ("baseUrl", "https://lantern.invalid/sub/"),
                ("sort", "size"),
            ],
        ),
        (&[], json!("not a map"), None, vec![]),
    ];
    for (declared, config, base_url, expected) in cases {
        let settings: Vec<Setting> = guest_settings(&config, &declaring(declared), base_url);
        let settings: Vec<_> = settings
            .iter()
            .map(|setting| (setting.name.as_str(), setting.value.as_str()))
            .collect();
        assert_eq!(settings, expected, "{config}");
    }
}

#[tokio::test]
async fn a_blocked_mirror_fails_over_and_is_promoted() {
    let Some(guest) = guest() else { return };
    let blocked = always(403, "blocked").await;
    let open = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&blocked.base, &open.base]);
    let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
    assert_eq!(titles(&run).len(), 2);
    assert_eq!(run.promoted_link.as_ref(), Some(&open.base));
    assert_eq!(run.http_requests, Some(2));
}

#[tokio::test]
async fn an_empty_answer_is_final() {
    let Some(guest) = guest() else { return };
    let empty = always(200, NO_ROWS).await;
    let other = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&empty.base, &other.base]);
    let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
    assert!(titles(&run).is_empty());
    assert_eq!(run.promoted_link, None);
    assert_eq!(count(&other), 0);
}

#[tokio::test]
async fn at_most_three_links_are_tried() {
    let Some(guest) = guest() else { return };
    let mut servers = Vec::new();
    for _ in 0..4 {
        servers.push(always(403, "blocked").await);
    }
    let links: Vec<_> = servers.iter().map(|server| server.base.as_str()).collect();
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let model = bench.insert(&linked(LANTERN, &links), json!({})).await;
    let run = bench.search(&model).await;
    assert!(run.result.is_err());
    assert_eq!(run.promoted_link, None);
    let counts: Vec<_> = servers.iter().map(count).collect();
    assert_eq!(counts, [1, 1, 1, 0]);
}

#[tokio::test]
async fn the_stored_active_link_goes_first() {
    let Some(guest) = guest() else { return };
    let first = always(200, LANTERN_ROWS).await;
    let active = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&first.base, &active.base]);
    let model = bench
        .insert_with(&yaml, json!({}), Some(active.base.clone()))
        .await;
    let run = bench.search(&model).await;
    assert_eq!(titles(&run).len(), 2);
    assert_eq!(run.promoted_link, None);
    assert_eq!((count(&first), count(&active)), (0, 1));
}

#[tokio::test]
async fn legacy_links_are_not_tried() {
    let Some(guest) = guest() else { return };
    let current = always(403, "blocked").await;
    let legacy = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = format!(
        "{}\nlegacylinks:\n  - {}/\n",
        linked(LANTERN, &[&current.base]),
        legacy.base
    );
    // Also when an older version of the definition left it as the active link.
    let model = bench
        .insert_with(&yaml, json!({}), Some(legacy.base.clone()))
        .await;
    assert!(bench.search(&model).await.result.is_err());
    assert_eq!((count(&current), count(&legacy)), (1, 0));
}

#[tokio::test]
async fn no_mirror_starts_with_under_two_seconds_left() {
    let Some(guest) = guest() else { return };
    let slow = FakeServer::start_delayed(
        Duration::from_millis(4500),
        FakeServer::handler(|_| FakeServer::text(403, "blocked")),
    )
    .await;
    let other = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&slow.base, &other.base]);
    let model = bench.insert(&yaml, json!({})).await;
    let opts = SearchOptions::default();
    let run = bench
        .search_with(&model, &opts, Duration::from_secs(6))
        .await;
    assert!(run.result.is_err());
    assert_eq!((count(&slow), count(&other)), (1, 0));

    // The first mirror is no exception.
    let run = bench
        .search_with(&model, &opts, Duration::from_millis(1900))
        .await;
    assert_eq!(run.result, Err(IndexerError::Timeout("Timed out".into())));
    assert_eq!(count(&slow), 1);
}

#[tokio::test]
async fn failures_name_the_cause() {
    let Some(guest) = guest() else { return };
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let answers = |status, headers: &'static [(&str, &str)]| {
        let headers: Vec<_> = headers
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        serve(move |_| (status, headers.clone(), b"no".to_vec()))
    };
    let unavailable = answers(503, &[]).await;
    let forbidden = answers(403, &[]).await;
    let missing = answers(404, &[]).await;
    let limited = answers(429, &[("retry-after", "120")]).await;
    let forever = answers(429, &[("retry-after", "9223372036854775807")]).await;
    let closed = format!("http://{}", closed_port().await);
    let day = 24 * 3600 * 1000;
    for (base, expected) in [
        (
            &unavailable.base,
            IndexerError::search_failed_status("Server error: HTTP 503", 503),
        ),
        (
            &forbidden.base,
            IndexerError::search_failed_status("HTTP 403", 403),
        ),
        (
            &missing.base,
            IndexerError::search_failed_status("HTTP 404", 404),
        ),
        (
            &limited.base,
            IndexerError::rate_limited("Rate limit exceeded", Some(120_000), None, None),
        ),
        (
            &forever.base,
            IndexerError::rate_limited("Rate limit exceeded", Some(day), None, None),
        ),
        (
            &closed,
            IndexerError::ConnectionFailed("No answer from the tracker".to_owned()),
        ),
    ] {
        let yaml = linked(LANTERN, &[base]).replace("id: lantern", &format!("id: '{base}'"));
        let model = bench.insert(&yaml, json!({})).await;
        let run = bench.search(&model).await;
        if let IndexerError::RateLimited { retry_after, .. } = &expected {
            let hint = retry_after.map(|ms| i64::try_from(ms).unwrap());
            assert_eq!(run.retry_after_ms, hint);
        }
        assert_eq!(run.result, Err(expected));
    }

    // A public address, so the request belongs to the proxy, which is local.
    let proxy = closed_port().await;
    let url = format!("http://user:hush@{proxy}");
    let bench = Bench::new(&guest, Backend::Sqlite, &[("MYDIA_PROXY_URL", &url)]).await;
    let yaml = linked(LANTERN, &["http://8.8.8.8:8080"]);
    let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
    let Err(IndexerError::ConnectionFailed(message)) = run.result else {
        panic!("{run:?}");
    };
    assert!(
        message.starts_with(&format!("connection through proxy {proxy} failed: ")),
        "{message}"
    );
    assert!(!message.contains("hush"), "{message}");
}

/// Behind an HTTP proxy too: Mydia checks where a name leads before it hands
/// the request to the proxy, which may know names this server does not.
#[tokio::test]
async fn a_name_that_cannot_be_looked_up_is_named() {
    let Some(guest) = guest() else { return };
    let expected = || {
        let text = "Could not look up the name tracker.invalid".to_owned();
        IndexerError::ConnectionFailed(text)
    };
    let proxy = always(200, LANTERN_ROWS).await;
    let url = proxy.base.as_str();
    let block = "download:\n  selectors:\n    - selector: a.torrent\n      attribute: href\n";
    for vars in [&[][..], &[("MYDIA_PROXY_URL", url)]] {
        let bench = Bench::new(&guest, Backend::Sqlite, vars).await;
        // It wants a login that needs a person, and is not at that point.
        for (id, yaml, config) in [
            ("open", LANTERN.to_owned(), json!({})),
            ("person", QUILL_CAPTCHA.to_owned(), credentials()),
            ("block", format!("{LANTERN}\n{block}"), json!({})),
        ] {
            let own = parse_definition(&yaml).unwrap().id;
            let yaml = linked(&yaml, &["http://tracker.invalid"])
                .replace(&format!("id: {own}"), &format!("id: {id}"));
            let model = bench.insert(&yaml, config).await;
            let run = bench.search(&model).await;
            assert_eq!(run.result, Err(expected()), "{id} {vars:?}");
            assert_eq!(run.http_requests, Some(0));
            assert!(!run.never_started);
            let after = bench.reload(&model).await;
            assert_eq!(after.health_status, model.health_status);
            let grab = bench.download(&model, "http://tracker.invalid/t/1").await;
            let Err(GrabFailure::Tracker(error)) = grab else {
                panic!("{id} {vars:?}: {grab:?}");
            };
            assert_eq!(error, expected(), "{id} {vars:?}");
        }
        assert!(bench.sessions().await.is_empty());
    }
    assert_eq!(count(&proxy), 0);

    let gone = format!("http://{}", closed_port().await);
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &["http://tracker.invalid", &gone]);
    let model = bench.insert(&yaml, json!({})).await;
    // The first link's failure is the one that counts.
    assert_eq!(bench.search(&model).await.result, Err(expected()));
}

/// The engine refuses private addresses, and says so: no tracker failed to
/// answer. A grab finds out in two ways, with and without a `download:` block.
#[tokio::test]
async fn a_private_address_is_not_called_a_silent_tracker() {
    let Some(guest) = guest() else { return };
    let server = always(200, LANTERN_ROWS).await;
    let refused = IndexerError::ConnectionFailed(
        "The Prowlarr engine may not connect to this address".to_owned(),
    );
    let mut bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    bench.adapter = bench.adapter.with_address_policy(AddressPolicy::PublicOnly);
    let block = "download:\n  selectors:\n    - selector: a.torrent\n      attribute: href\n";
    for (id, yaml, config) in [
        ("open", LANTERN.to_owned(), json!({})),
        ("person", QUILL_CAPTCHA.to_owned(), credentials()),
        ("block", format!("{LANTERN}\n{block}"), json!({})),
    ] {
        let own = parse_definition(&yaml).unwrap().id;
        let yaml =
            linked(&yaml, &[&server.base]).replace(&format!("id: {own}"), &format!("id: {id}"));
        let model = bench.insert(&yaml, config).await;
        let run = bench.search(&model).await;
        assert_eq!(run.result, Err(refused.clone()), "{id}");
        assert_eq!(run.http_requests, Some(0));
        let health = bench.reload(&model).await.health_status;
        assert_eq!(health, model.health_status);
        let grab = bench
            .download(&model, &format!("{}/t/1", server.base))
            .await;
        let Err(GrabFailure::Tracker(error)) = grab else {
            panic!("{id}: {grab:?}");
        };
        assert_eq!(error, refused, "{id}");
    }
    assert_eq!(count(&server), 0);
}

/// The tracker shows its login page, whose form goes to a name nobody knows.
#[tokio::test]
async fn an_unknown_name_during_a_login_does_not_blame_the_login() {
    let Some(guest) = guest() else { return };
    let tracker = serve(|seen| match seen.method.as_str() {
        "POST" => redirect("http://login.invalid/done"),
        _ => quill(seen),
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&tracker.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let text = "Could not look up the name login.invalid".to_owned();
    assert_eq!(
        bench.search(&model).await.result,
        Err(IndexerError::ConnectionFailed(text))
    );
    assert_eq!(bench.reload(&model).await, model);
    assert!(bench.sessions().await.is_empty());
}

/// Otherwise the next search would ask the tracker that just refused.
#[tokio::test]
async fn a_rate_limit_on_any_link_is_reported() {
    let Some(guest) = guest() else { return };
    let limited = async |seconds: &'static str| {
        let headers = vec![("retry-after".to_owned(), seconds.to_owned())];
        serve(move |_| (429, headers.clone(), b"slow down".to_vec())).await
    };
    let blocked = always(403, "blocked").await;
    let (short, long) = (limited("120").await, limited("900").await);
    let open = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let search = async |links: &[&str]| {
        let id = format!("id: 'lantern-{}'", Uuid::new_v4());
        let yaml = linked(LANTERN, links).replace("id: lantern", &id);
        bench.search(&bench.insert(&yaml, json!({})).await).await
    };
    for (links, wait) in [
        ([&blocked.base, &short.base, &blocked.base], 120_000),
        ([&short.base, &blocked.base, &long.base], 900_000),
        ([&long.base, &short.base, &blocked.base], 900_000),
    ] {
        let run = search(&links.map(String::as_str)).await;
        let error = IndexerError::rate_limited("Rate limit exceeded", Some(wait), None, None);
        assert_eq!(run.result, Err(error));
    }
    let run = search(&[&short.base, &open.base]).await;
    assert_eq!(titles(&run).len(), 2);
}

#[tokio::test]
async fn a_challenge_asks_for_flaresolverr() {
    let Some(guest) = guest() else { return };
    let challenge = "<html><head><title>Just a moment...</title></head><body></body></html>";
    let server = always(403, challenge).await;
    let open = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let model = bench
        .insert(&linked(LANTERN, &[&server.base]), json!({}))
        .await;
    let run = bench.search(&model).await;
    assert!(run.result.is_err());
    assert!(run.flaresolverr_required);

    // A mirror that needs no solver takes over instead.
    let yaml = linked(LANTERN, &[&server.base, &open.base]).replace("id: lantern", "id: other");
    let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
    assert_eq!(run.promoted_link.as_ref(), Some(&open.base));
    assert!(!run.flaresolverr_required);
}

#[tokio::test]
async fn a_login_is_stored_once_and_reused() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        let server = serve(quill).await;
        let bench = Bench::new(&guest, backend, &[]).await;
        let yaml = linked(QUILL, &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;

        let run = bench.search(&model).await;
        assert_eq!(titles(&run), ["Copper Lantern Society 2030 2160p WEB-DL"]);
        let results = run.result.unwrap();
        assert_eq!(results[0].terms.as_ref().unwrap().private, Some(true));
        assert_eq!(bench.cookies().await, ["sid=abc123"]);

        bench.env.clock.advance(chrono::Duration::hours(1));
        assert_eq!(titles(&bench.search(&model).await).len(), 1);
        assert_eq!(paths(&server, "POST"), ["/takelogin.php"]);
        let rows = bench.sessions().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].updated_at.get(), start());
        assert_eq!(rows[0].expires_at, None);
    }
}

#[tokio::test]
async fn a_builtin_session_is_accepted() {
    let Some(guest) = guest() else { return };
    let server = serve(quill).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&server.base]);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
    assert_eq!(titles(&bench.search(&model).await).len(), 1);
    assert!(paths(&server, "POST").is_empty());
}

#[tokio::test]
async fn a_newer_session_is_not_overwritten() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        // Both make the engine log in, which changes the cookies it hands back.
        for stored in [Some("sid=stale"), None] {
            let bench = Bench::new(&guest, backend, &[]).await;
            let slot: Arc<Mutex<Option<cardigann_definitions::Model>>> = Arc::default();
            let base = {
                let (db, slot) = (bench.env.db.db().clone(), Arc::clone(&slot));
                serve_async(move |path, sent| {
                    let (db, slot) = (db.clone(), Arc::clone(&slot));
                    async move {
                        if path == "/search" && sent.contains("sid=abc123") {
                            let model = slot.lock().unwrap().clone().unwrap();
                            store_session(&db, &model, &["sid=newer"], start()).await;
                        }
                        quill_page(&path, &sent, fixture!("quill-login-page.html"))
                    }
                })
                .await
            };
            let yaml = linked(QUILL, &[&base]);
            let model = bench.insert(&yaml, credentials()).await;
            if let Some(stored) = stored {
                store_session(bench.env.db.db(), &model, &[stored], start()).await;
            }
            *slot.lock().unwrap() = Some(model.clone());
            assert_eq!(titles(&bench.search(&model).await).len(), 1);
            assert_eq!(bench.cookies().await, ["sid=newer"]);
        }
    }
}

#[tokio::test]
async fn a_session_is_only_written_over_the_one_that_was_read() {
    for backend in backends() {
        let env = test_env(backend, &[], "").await;
        let bench_db = env.db.db();
        let net = Client::direct();
        let now = start();
        let manager = SessionManager::new(bench_db, &net, now);
        let strings = |cookies: &[&str]| -> Vec<String> {
            cookies.iter().map(|&cookie| cookie.to_owned()).collect()
        };
        let model = insert_bare(bench_db).await;
        let stored = || async { manager.stored_session(model.id).await.unwrap() };
        let write = |read: &[&str], cookies: &[&str]| {
            let (read, cookies) = (strings(read), strings(cookies));
            let (manager, model) = (&manager, &model);
            async move {
                manager
                    .store_if_unchanged(model, &read, &cookies)
                    .await
                    .unwrap()
            }
        };

        // Someone dropped the session the call had read.
        assert!(!write(&["a=0"], &["a=1"]).await);
        assert_eq!(stored().await, None);

        assert!(write(&[], &["a=1"]).await);
        assert!(!write(&[], &["a=2"]).await);
        assert!(!write(&["a=0"], &["a=2"]).await);
        assert_eq!(stored().await, Some(strings(&["a=1"])));
        assert!(write(&["a=1"], &["a=2"]).await);
        assert_eq!(stored().await, Some(strings(&["a=2"])));

        // An expired row reads as no session, and is replaced.
        let row = cardigann_search_sessions::Entity::find()
            .one(bench_db.conn())
            .await
            .unwrap()
            .unwrap();
        let mut row: cardigann_search_sessions::ActiveModel = row.into();
        row.expires_at = Set(Some(UtcSeconds::new(now - chrono::Duration::hours(1))));
        row.update(bench_db.conn()).await.unwrap();
        assert_eq!(stored().await, None);
        assert!(write(&[], &["a=3"]).await);
        assert_eq!(stored().await, Some(strings(&["a=3"])));
    }
}

async fn insert_bare(db: &mydia_db::Db) -> cardigann_definitions::Model {
    let now = UtcSeconds::new(start());
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        indexer_id: Set("quill".to_owned()),
        name: Set("Quill".to_owned()),
        r#type: Set("private".to_owned()),
        links: Set("{}".to_owned()),
        capabilities: Set("{}".to_owned()),
        definition: Set(QUILL.to_owned()),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        in_library: Set(true),
        inserted_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    }
    .insert(db.conn())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_captcha_login_parks_the_definition() {
    let Some(guest) = guest() else { return };
    // Trackers answer a logged-out search with the page or with a 403.
    for (backend, status) in backends()
        .into_iter()
        .flat_map(|backend| [(backend, 200), (backend, 403)])
    {
        let server = serve(move |seen| {
            if seen.path == "/search" {
                return FakeServer::text(status, LOGGED_OUT);
            }
            quill_page(&seen.path, "", fixture!("quill-captcha-page.html"))
        })
        .await;
        let bench = Bench::new(&guest, backend, &[]).await;
        let yaml = linked(QUILL_CAPTCHA, &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=stale"], start()).await;

        let needs_login = IndexerError::LoginRequired(
            "Quill Captcha needs someone to log in from the Indexers page".to_owned(),
        );
        let run = bench.search(&model).await;
        assert_eq!(run.result, Err(needs_login.clone()), "{status}");
        let model = bench.reload(&model).await;
        assert_eq!(model.health_status.as_deref(), Some("needs_login"));
        assert!(bench.sessions().await.is_empty(), "the rejected session");

        let before = count(&server);
        let run = bench.search(&model).await;
        assert_eq!(run.result, Err(needs_login.clone()));
        assert_eq!(run.http_requests, Some(0));
        let grab = bench
            .download(&model, &format!("{}/dl/1", server.base))
            .await;
        assert!(matches!(grab, Err(GrabFailure::Tracker(error)) if error == needs_login));
        assert_eq!(count(&server), before);
    }
}

#[tokio::test]
async fn a_login_page_that_is_down_parks_nothing() {
    let Some(guest) = guest() else { return };
    let server = serve(|seen| match seen.path.as_str() {
        "/login.php" => FakeServer::text(404, "gone"),
        _ => FakeServer::text(200, LOGGED_OUT),
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL_CAPTCHA, &[&server.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let run = bench.search(&model).await;
    assert_eq!(
        run.result,
        Err(IndexerError::search_failed_status("HTTP 404", 404))
    );
    let model = bench.reload(&model).await;
    assert_eq!(model.health_status.as_deref(), Some("unknown"));
}

#[tokio::test]
async fn a_session_stored_meanwhile_is_used_once() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        // What someone's login brings: a session that works, or one that the
        // tracker refuses like the last.
        for (cookie, works) in [("sid=abc123", true), ("sid=wrong", false)] {
            let bench = Bench::new(&guest, backend, &[]).await;
            let slot: Arc<Mutex<Option<cardigann_definitions::Model>>> = Arc::default();
            let searches = Arc::new(Mutex::new(0));
            let base = {
                let (db, slot) = (bench.env.db.db().clone(), Arc::clone(&slot));
                let searches = Arc::clone(&searches);
                serve_async(move |path, sent| {
                    let (db, slot) = (db.clone(), Arc::clone(&slot));
                    if path == "/search" {
                        *searches.lock().unwrap() += 1;
                    }
                    async move {
                        if path == "/captcha.png" {
                            let model = slot.lock().unwrap().take();
                            if let Some(model) = model {
                                store_session(&db, &model, &[cookie], start()).await;
                            }
                        }
                        quill_page(&path, &sent, fixture!("quill-captcha-page.html"))
                    }
                })
                .await
            };
            let yaml = linked(QUILL_CAPTCHA, &[&base]);
            let model = bench.insert(&yaml, credentials()).await;
            *slot.lock().unwrap() = Some(model.clone());

            let run = bench.search(&model).await;
            let health = bench.reload(&model).await.health_status;
            assert_eq!(*searches.lock().unwrap(), 2);
            if works {
                assert_eq!(titles(&run).len(), 1);
                assert_eq!(health.as_deref(), Some("healthy"));
            } else {
                assert!(matches!(run.result, Err(IndexerError::LoginRequired(_))));
                assert_eq!(health.as_deref(), Some("needs_login"));
            }
        }
    }
}

#[tokio::test]
async fn stats_are_filled_in_on_failure_too() {
    let Some(guest) = guest() else { return };
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    for (status, id) in [(200, "up"), (503, "down")] {
        let server = FakeServer::start_delayed(
            Duration::from_millis(50),
            FakeServer::handler(move |_| FakeServer::text(status, LANTERN_ROWS)),
        )
        .await;
        let yaml = linked(LANTERN, &[&server.base]).replace("id: lantern", &format!("id: {id}"));
        let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
        assert_eq!(run.result.is_ok(), status == 200);
        let requests = u32::try_from(count(&server)).unwrap();
        assert!(requests > 0);
        assert_eq!(run.http_requests, Some(requests));
        assert!(run.network_ms.unwrap() >= 50 * i64::from(requests));
    }
}

#[tokio::test]
async fn download_returns_bytes_or_a_magnet() {
    let Some(guest) = guest() else { return };
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Paper+Harbor";
    let server = serve(move |seen| {
        let header = |name: &str, value: &str| vec![(name.to_owned(), value.to_owned())];
        match seen.path.as_str() {
            "/dl/1.torrent" => (
                200,
                header("content-type", "application/x-bittorrent"),
                TORRENT.to_vec(),
            ),
            "/dl/magnet" => (302, header("location", magnet), Vec::new()),
            "/dl/page" => (200, header("content-type", "text/html"), b"<html>".to_vec()),
            "/dl/text" => FakeServer::text(200, "not a torrent"),
            "/dl/limited" => (429, header("retry-after", "60"), Vec::new()),
            path => {
                let status = path.trim_start_matches("/dl/").parse().unwrap();
                FakeServer::text(status, "no")
            }
        }
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&server.base]);
    let model = bench.insert(&yaml, json!({})).await;
    let at = |path: &str| format!("{}/dl/{path}?passkey=hush", server.base);

    let bytes = bench.download(&model, &at("1.torrent")).await.unwrap();
    assert_eq!(bytes, ResolvedDownload::Torrent(TORRENT.to_vec()));
    let link = bench.download(&model, &at("magnet")).await.unwrap();
    assert_eq!(link, ResolvedDownload::Magnet(magnet.to_owned()));

    let closed = format!("http://{}/dl/1?passkey=hush", closed_port().await);
    for (url, expected) in [
        (
            at("500"),
            IndexerError::search_failed_status("Server error: HTTP 500", 500),
        ),
        (
            at("404"),
            IndexerError::search_failed_status("HTTP 404", 404),
        ),
        (
            at("limited"),
            IndexerError::rate_limited("Rate limit exceeded", Some(60_000), None, None),
        ),
        (
            at("page"),
            IndexerError::search_failed("The tracker did not answer with a torrent"),
        ),
        (
            at("text"),
            IndexerError::ParseError("The tracker's answer could not be read".to_owned()),
        ),
        (
            closed,
            IndexerError::ConnectionFailed("No answer from the tracker".to_owned()),
        ),
    ] {
        match bench.download(&model, &url).await {
            Err(GrabFailure::Tracker(error)) => assert_eq!(error, expected, "{url}"),
            other => panic!("{url}: {other:?}"),
        }
    }
    // Not a URL the engine can take: the built-in code gets a try.
    let relative = bench.download(&model, "/dl/1.torrent").await;
    match relative {
        Err(GrabFailure::Engine(reason)) => assert!(!reason.contains("/dl/"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

/// Prowlarr's download sends the session it is given and never logs in or
/// takes over the answer's cookies, so there is nothing new to store.
#[tokio::test]
async fn a_download_uses_the_session_and_leaves_it() {
    let Some(guest) = guest() else { return };
    let server = serve(|seen| {
        let cookie = seen.headers.get("cookie").map_or("", String::as_str);
        if cookie != "sid=abc123" {
            return FakeServer::text(403, "log in");
        }
        let headers = [
            ("content-type", "application/x-bittorrent"),
            ("set-cookie", "visits=2; Path=/"),
        ];
        let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
        (200, headers.to_vec(), TORRENT.to_vec())
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&server.base]);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
    let url = format!("{}/dl/201.torrent", server.base);
    let got = bench.download(&model, &url).await.unwrap();
    assert_eq!(got, ResolvedDownload::Torrent(TORRENT.to_vec()));
    assert_eq!(bench.cookies().await, ["sid=abc123"]);
}

#[tokio::test]
async fn an_engine_failure_is_told_apart_from_a_tracker_failure() {
    let Some(guest) = guest() else { return };
    let server = always(200, LANTERN_ROWS).await;
    // Too little for the engine to even start.
    let starved = guest.with_memory_limit(1024 * 1024);
    let bench = Bench::new(&starved, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&server.base]);
    let model = bench.insert(&yaml, json!({})).await;
    let run = bench.search(&model).await;
    assert_eq!(
        run.result,
        Err(IndexerError::search_failed("The Prowlarr engine failed"))
    );
    let url = format!("{}/dl/1.torrent", server.base);
    let grab = bench.download(&model, &url).await;
    assert!(matches!(grab, Err(GrabFailure::Engine(_))), "{grab:?}");
    assert_eq!(count(&server), 0);
}

#[tokio::test]
async fn a_third_search_waits_for_a_slot() {
    let Some(guest) = guest() else { return };
    let server = always(200, LANTERN_ROWS).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&server.base]);
    let model = bench.insert(&yaml, json!({})).await;
    let far = Instant::now() + Duration::from_mins(1);
    let first = bench.slots.search(far).await.unwrap();
    let _second = bench.slots.search(far).await.unwrap();

    let short = Duration::from_millis(300);
    let began = Instant::now();
    let run = bench
        .search_with(&model, &SearchOptions::default(), short)
        .await;
    assert_eq!(run.result, Err(IndexerError::Timeout("Timed out".into())));
    assert!(run.never_started);
    assert!(began.elapsed() >= short, "it waited for a slot");
    assert_eq!(run.http_requests, Some(0));
    assert_eq!(count(&server), 0);

    let release = async {
        tokio::time::sleep(short).await;
        drop(first);
    };
    let (run, ()) = tokio::join!(bench.search(&model), release);
    assert_eq!(titles(&run).len(), 2);
    assert!(!run.never_started);
}

/// One search over many indexers fills both search slots and a long queue.
#[tokio::test]
async fn a_grab_does_not_wait_behind_searches() {
    let Some(guest) = guest() else { return };
    let server = serve(|_| (200, Vec::new(), TORRENT.to_vec())).await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(LANTERN, &[&server.base]);
    let model = bench.insert(&yaml, json!({})).await;
    let far = Instant::now() + Duration::from_mins(1);
    let first = bench.slots.search(far).await.unwrap();
    let second = bench.slots.search(far).await.unwrap();
    let mut queued = tokio::task::JoinSet::new();
    for _ in 0..14 {
        let slots = bench.slots.clone();
        queued.spawn(async move { slots.search(far).await.is_some() });
    }
    tokio::task::yield_now().await;

    let parsed = parse_definition(&model.definition).unwrap();
    let url = format!("{}/dl/1.torrent", server.base);
    let soon = request(&model, &parsed, Duration::from_secs(20));
    let grab = bench.adapter.download(soon, &url).await;
    assert!(matches!(grab, Ok(ResolvedDownload::Torrent(_))), "{grab:?}");
    assert!(queued.try_join_next().is_none(), "the searches still wait");

    // The slots stay apart: the searches get theirs in turn.
    drop((first, second));
    while let Some(got) = queued.join_next().await {
        assert!(got.unwrap());
    }
}

/// The tests that load the real engine through the server's own source take
/// these slots too.
#[tokio::test]
async fn the_servers_slots_are_shared_by_the_whole_process() {
    let _alone = crate::common::alone().await;
    let soon = Instant::now() + Duration::from_millis(50);
    let _first = Slots::process_wide().search(soon).await.unwrap();
    let _second = Slots::process_wide().search(soon).await.unwrap();
    assert!(Slots::process_wide().search(soon).await.is_none());
    let _grab = Slots::process_wide().grab(soon).await.unwrap();
    assert!(Slots::process_wide().grab(soon).await.is_none());
}

/// Searched with a session the tracker accepts, or accepted until now.
async fn person_login_bench(
    guest: &Guest,
    backend: Backend,
    links: &[&str],
    login_path: &str,
) -> (Bench, cardigann_definitions::Model) {
    let bench = Bench::new(guest, backend, &[]).await;
    let yaml = linked(QUILL_CAPTCHA, links).replace("path: login.php", login_path);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
    (bench, model)
}

/// Prowlarr tries to log in after any answer of 400 or more, so an outage ends
/// at the captcha of a login page that works.
#[tokio::test]
async fn an_outage_or_rate_limit_does_not_park() {
    let Some(guest) = guest() else { return };
    let challenge = "<html><head><title>Just a moment...</title></head><body></body></html>";
    for backend in backends() {
        for (status, body, expected) in [
            (
                429,
                "no",
                IndexerError::rate_limited("Rate limit exceeded", None, None, None),
            ),
            (
                500,
                "no",
                IndexerError::search_failed_status("Server error: HTTP 500", 500),
            ),
            (
                503,
                "no",
                IndexerError::search_failed_status("Server error: HTTP 503", 503),
            ),
            (
                404,
                "no",
                IndexerError::search_failed_status("HTTP 404", 404),
            ),
            (
                403,
                challenge,
                IndexerError::search_failed_status("HTTP 403", 403),
            ),
        ] {
            let server = serve(move |seen| match seen.path.as_str() {
                "/search" => FakeServer::text(status, body),
                path => quill_page(path, "", fixture!("quill-captcha-page.html")),
            })
            .await;
            let healthy = always(200, fixture!("quill-search.html")).await;
            let links = [server.base.as_str(), healthy.base.as_str()];
            for links in [&links[..1], &links[..]] {
                let (bench, model) =
                    person_login_bench(&guest, backend, links, "path: login.php").await;
                let run = bench.search(&model).await;
                if links.len() == 1 {
                    assert_eq!(run.result, Err(expected.clone()));
                } else {
                    assert_eq!(titles(&run).len(), 1, "{status}");
                    assert_eq!(run.promoted_link.as_ref(), Some(&healthy.base));
                }
                assert!(!paths(&server, "GET").is_empty());
                let health = bench.reload(&model).await.health_status;
                assert_eq!(health.as_deref(), Some("unknown"), "{status}");
                assert_eq!(bench.cookies().await, ["sid=valid"]);
            }
        }
    }
}

#[tokio::test]
async fn a_dropped_connection_does_not_park() {
    let Some(guest) = guest() else { return };
    // The first connection a search makes, and the one for the captcha image.
    for dropped in ["/search", "/captcha.png"] {
        let base = serve_dropping(dropped, |path| {
            quill_page(path, "", fixture!("quill-captcha-page.html"))
        })
        .await;
        let (bench, model) =
            person_login_bench(&guest, Backend::Sqlite, &[&base], "path: login.php").await;
        let run = bench.search(&model).await;
        let expected = IndexerError::ConnectionFailed("No answer from the tracker".to_owned());
        assert_eq!(run.result, Err(expected), "{dropped}");
        let health = bench.reload(&model).await.health_status;
        assert_eq!(health.as_deref(), Some("unknown"), "{dropped}");
        assert_eq!(bench.cookies().await, ["sid=valid"]);
    }
}

/// Closes the connection of a request for `dropped` without an answer.
async fn serve_dropping(dropped: &'static str, answer: fn(&str) -> Answer) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if stream.read(&mut byte).await.unwrap_or(0) == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            let request = String::from_utf8_lossy(&request).into_owned();
            let target = request.split(' ').nth(1).unwrap_or_default();
            let path = target.split('?').next().unwrap_or_default();
            if path == dropped {
                continue;
            }
            let (status, _, body) = answer(path);
            let head = format!(
                "HTTP/1.1 {status} OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await.unwrap();
            stream.write_all(&body).await.unwrap();
        }
    });
    base
}

/// Trackers serve the login and the search from one path, told apart by the
/// query. The first request never counts as a login, so the search page is
/// reached by a redirect here.
#[tokio::test]
async fn a_login_page_with_a_query_is_not_the_search_page() {
    let Some(guest) = guest() else { return };
    for valid in [true, false] {
        let server = serve(move |seen| match seen.path.as_str() {
            "/search" => redirect("/index.php?q=a"),
            "/index.php" if seen.query_value("page") == Some("login") => {
                FakeServer::text(200, fixture!("quill-captcha-page.html"))
            }
            "/index.php" if valid => FakeServer::text(200, NO_ROWS),
            _ => FakeServer::text(200, LOGGED_OUT),
        })
        .await;
        let links = [server.base.as_str()];
        let login = "path: index.php?page=login";
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(QUILL_CAPTCHA, &links).replace("path: login.php", login);
        let path = "- path: search\n";
        let yaml = yaml.replace(path, &format!("{path}      followredirect: true\n"));
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
        let run = bench.search(&model).await;
        let health = bench.reload(&model).await.health_status;
        let seen = server.requests.lock().unwrap()[1].clone();
        assert_eq!(
            (seen.path.as_str(), seen.query_value("q")),
            ("/index.php", Some("a"))
        );
        if valid {
            assert_eq!(run.result, Ok(Vec::new()));
            assert_eq!(health.as_deref(), Some("unknown"));
            assert_eq!(bench.cookies().await, ["sid=valid"]);
        } else {
            assert!(matches!(run.result, Err(IndexerError::LoginRequired(_))));
            assert_eq!(health.as_deref(), Some("needs_login"));
        }
    }
}

#[tokio::test]
async fn a_captcha_image_that_fails_still_asks_for_a_person() {
    let Some(guest) = guest() else { return };
    for status in [404, 500] {
        let server = serve(move |seen| match seen.path.as_str() {
            "/captcha.png" => FakeServer::text(status, "no"),
            path => quill_page(path, "", fixture!("quill-captcha-page.html")),
        })
        .await;
        let (bench, model) =
            person_login_bench(&guest, Backend::Sqlite, &[&server.base], "path: login.php").await;
        let run = bench.search(&model).await;
        assert!(
            matches!(run.result, Err(IndexerError::LoginRequired(_))),
            "{run:?}"
        );
        let health = bench.reload(&model).await.health_status;
        assert_eq!(health.as_deref(), Some("needs_login"));
    }
}

/// A tracker that accepts logins while its search page is down.
async fn search_down() -> FakeServer {
    serve(|seen| match seen.path.as_str() {
        "/search" if seen.headers.contains_key("cookie") => FakeServer::text(404, "down"),
        path => quill_page(path, "", fixture!("quill-login-page.html")),
    })
    .await
}

#[tokio::test]
async fn a_login_is_kept_when_the_search_after_it_fails() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        let server = search_down().await;
        let bench = Bench::new(&guest, backend, &[]).await;
        let yaml = linked(QUILL, &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        let run = bench.search(&model).await;
        assert_eq!(
            run.result,
            Err(IndexerError::search_failed_status("HTTP 404", 404))
        );
        assert_eq!(paths(&server, "POST").len(), 1);
        assert_eq!(bench.cookies().await, ["sid=abc123"]);
    }
}

/// The one stored session goes to the link the next search starts with.
#[tokio::test]
async fn a_login_on_another_mirror_is_kept_only_when_that_mirror_takes_over() {
    let Some(guest) = guest() else { return };
    let named = |sid: &'static str, works: bool| {
        serve(move |seen| {
            let ours = seen
                .headers
                .get("cookie")
                .is_some_and(|cookie| cookie.contains(sid));
            match seen.path.as_str() {
                "/takelogin.php" => (
                    200,
                    vec![("set-cookie".to_owned(), format!("sid={sid}; Path=/"))],
                    NO_ROWS.as_bytes().to_vec(),
                ),
                "/search" if ours && works => FakeServer::text(200, fixture!("quill-search.html")),
                "/search" if ours => FakeServer::text(404, "down"),
                path => quill_page(path, "", fixture!("quill-login-page.html")),
            }
        })
    };
    let first = named("first", false).await;
    let second = named("second", false).await;
    let third = named("third", true).await;

    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&first.base, &second.base]);
    let model = bench.insert(&yaml, credentials()).await;
    assert!(bench.search(&model).await.result.is_err());
    assert_eq!(paths(&second, "POST").len(), 1);
    assert_eq!(bench.cookies().await, ["sid=first"]);

    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&first.base, &second.base, &third.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let run = bench.search(&model).await;
    assert_eq!(run.promoted_link.as_ref(), Some(&third.base));
    assert_eq!(bench.cookies().await, ["sid=third"]);
}

/// The engine swallows a failure inside a `download:` block, and only says
/// that no selector matched.
#[tokio::test]
async fn a_failure_inside_a_download_block_names_the_cause() {
    let Some(guest) = guest() else { return };
    let block = "download:\n  selectors:\n    - selector: a.torrent\n      attribute: href\n";
    let forbidden = always(403, "no").await;
    let limited = always(429, "no").await;
    let closed = format!("http://{}", closed_port().await);
    let proxy = closed_port().await;
    let proxy_url = format!("http://{proxy}");
    let cases = [
        (
            forbidden.base.as_str(),
            &[][..],
            Some(IndexerError::search_failed_status("HTTP 403", 403)),
        ),
        (
            limited.base.as_str(),
            &[],
            Some(IndexerError::rate_limited(
                "Rate limit exceeded",
                None,
                None,
                None,
            )),
        ),
        (
            closed.as_str(),
            &[],
            Some(IndexerError::ConnectionFailed(
                "No answer from the tracker".to_owned(),
            )),
        ),
        (
            "http://8.8.8.8:8080",
            &[("MYDIA_PROXY_URL", proxy_url.as_str())],
            None,
        ),
    ];
    for (base, vars, expected) in cases {
        let bench = Bench::new(&guest, Backend::Sqlite, vars).await;
        let yaml = format!("{}\n{block}", linked(LANTERN, &[base]));
        let model = bench.insert(&yaml, json!({})).await;
        let grab = bench.download(&model, &format!("{base}/t/101")).await;
        let Err(GrabFailure::Tracker(error)) = grab else {
            panic!("{base}: {grab:?}");
        };
        if let Some(expected) = expected {
            assert_eq!(error, expected);
        } else {
            let named = format!("connection through proxy {proxy} failed: ");
            assert!(
                matches!(&error, IndexerError::ConnectionFailed(text) if text.starts_with(&named)),
                "{error:?}"
            );
        }
    }
}

/// An empty result page of a tracker that leaves its menu out of it, which the
/// engine takes for a logged-out page.
const NO_MENU: &str = "<html><body>nothing found</body></html>";
const REFUSED: &str = "<html><body><div class=\"error\">bad password</div></body></html>";

/// A form login with a one-time code, which needs a person.
fn quill_2fa() -> String {
    let password = "    password: \"{{ .Config.password }}\"\n";
    let setting = "  - {name: password, type: password, label: Password}\n";
    let code = "    code: \"{{ .Config.2facode }}\"\n";
    let code_setting = "  - {name: 2facode, type: text, label: Code}\n";
    QUILL
        .replace(password, &format!("{password}{code}"))
        .replace(setting, &format!("{setting}{code_setting}"))
}

/// Logs in with one POST, without fetching the form first.
fn quill_post() -> String {
    QUILL
        .replace("path: login.php", "path: takelogin.php")
        .replace("method: form\n  form: form#login", "method: post")
}

fn redirect(to: &str) -> Answer {
    let location = ("location".to_owned(), to.to_owned());
    (302, vec![location], Vec::new())
}

/// The engine swallows a refused login into an empty page.
#[tokio::test]
async fn a_wrong_password_is_reported() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        for (yaml, submit) in [
            (QUILL.to_owned(), "refused"),
            (QUILL.to_owned(), "redirect"),
            (QUILL.to_owned(), "refresh"),
            (quill_post(), "refused"),
            (quill_post(), "redirect"),
        ] {
            let server = serve(move |seen| match seen.path.as_str() {
                "/login.php" if seen.query_value("bad").is_some() => FakeServer::text(200, REFUSED),
                "/login.php" => FakeServer::text(200, fixture!("quill-login-page.html")),
                "/takelogin.php" if submit == "refused" => FakeServer::text(200, REFUSED),
                "/takelogin.php" if submit == "redirect" => redirect("/login.php?bad=1"),
                "/takelogin.php" => {
                    let refresh = ("refresh".to_owned(), "0;url=/login.php?bad=1".to_owned());
                    (200, vec![refresh], Vec::new())
                }
                _ => FakeServer::text(200, LOGGED_OUT),
            })
            .await;
            let bench = Bench::new(&guest, backend, &[]).await;
            let yaml = linked(&yaml, &[&server.base]);
            let model = bench.insert(&yaml, credentials()).await;
            store_session(bench.env.db.db(), &model, &["sid=old"], start()).await;
            let run = bench.search(&model).await;
            assert_eq!(
                run.result,
                Err(IndexerError::AuthenticationFailed(
                    "Login failed".to_owned()
                )),
                "{submit}"
            );
            // The engine sends the POST again when it follows a `Refresh`.
            assert_eq!(paths(&server, "POST")[0], "/takelogin.php");
            let health = bench.reload(&model).await.health_status;
            assert_eq!(health.as_deref(), Some("unknown"));
            assert_eq!(bench.cookies().await, ["sid=old"]);
        }
    }
}

/// Logs in by asking for `path` with the credentials, as definitions with an
/// API key do.
fn quill_get(path: &str) -> String {
    QUILL.replace(
        "path: login.php\n  method: form\n  form: form#login",
        &format!("path: \"{path}\"\n  method: get"),
    )
}

/// The engine swallows this one too, and no request failed: without the login
/// it reads like a tracker that has nothing.
#[tokio::test]
async fn a_refused_get_login_is_reported() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        for (search, login) in [
            ("page", "page"),
            ("redirect", "page"),
            ("page", "redirect"),
            ("redirect", "redirect"),
        ] {
            // The engine does not follow this redirect, it reads its body.
            let server = serve(move |seen| match seen.path.as_str() {
                "/account" => {
                    let (_, headers, _) = redirect("/login.php");
                    let answer = match login {
                        "redirect" => (302, headers, REFUSED.into()),
                        _ => FakeServer::text(200, REFUSED),
                    };
                    with_cookie(answer, "sid=anon")
                }
                _ if search == "redirect" => redirect("/login.php"),
                _ => FakeServer::text(200, LOGGED_OUT),
            })
            .await;
            let bench = Bench::new(&guest, backend, &[]).await;
            let yaml = linked(&quill_get("account"), &[&server.base]);
            let model = bench.insert(&yaml, credentials()).await;
            store_session(bench.env.db.db(), &model, &["sid=old"], start()).await;
            let run = bench.search(&model).await;
            let failed = IndexerError::AuthenticationFailed("Login failed".to_owned());
            assert_eq!(run.result, Err(failed), "{search} {login}");
            let health = bench.reload(&model).await.health_status;
            assert_eq!(health.as_deref(), Some("unknown"));
            assert_eq!(bench.cookies().await, ["sid=old"]);
        }
    }
}

#[tokio::test]
async fn an_empty_search_after_an_accepted_get_login_is_no_failure() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        for redirects in [false, true] {
            let server = serve(move |seen| match seen.path.as_str() {
                "/account" if redirects => with_cookie(redirect("/index.php"), "uid=5"),
                "/account" => with_cookie(FakeServer::text(200, NO_ROWS), "uid=5"),
                _ => FakeServer::text(200, NO_MENU),
            })
            .await;
            let bench = Bench::new(&guest, backend, &[]).await;
            let yaml = linked(&quill_get("account"), &[&server.base]);
            let model = bench.insert(&yaml, credentials()).await;
            assert_eq!(bench.search(&model).await.result, Ok(Vec::new()));
            assert_eq!(paths(&server, "GET"), ["/search", "/account", "/search"]);
            assert_eq!(bench.cookies().await, ["uid=5"]);
        }
    }
}

/// On a path that is a search path too, a request says nothing about which of
/// the two it was, so no answer there may count as a refused login.
#[tokio::test]
async fn a_get_login_on_a_search_path_never_fails_a_search() {
    let Some(guest) = guest() else { return };
    let server = serve(|_| FakeServer::text(200, REFUSED)).await;
    for login in [
        "search".to_owned(),
        "/search".to_owned(),
        "search?view=html".to_owned(),
        format!("{}/search", server.base),
    ] {
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(&quill_get(&login), &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        assert_eq!(bench.search(&model).await.result, Ok(Vec::new()), "{login}");
    }

    // One of several search paths is enough, whichever this search uses.
    let branch = "    - path: \"{{ if .Keywords }}search{{ else }}account{{ end }}\"";
    for paths in [
        "    - path: search\n    - path: account\n      categories: [99]",
        branch,
    ] {
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(&quill_get("account"), &[&server.base]);
        let yaml = yaml.replace("    - path: search", paths);
        let model = bench.insert(&yaml, credentials()).await;
        assert_eq!(bench.search(&model).await.result, Ok(Vec::new()), "{paths}");
    }
}

/// A login that met an outage says nothing about the credentials.
#[tokio::test]
async fn an_outage_during_a_get_login_is_reported_as_one() {
    let Some(guest) = guest() else { return };
    for (status, expected) in [
        (
            503,
            IndexerError::search_failed_status("Server error: HTTP 503", 503),
        ),
        (
            429,
            IndexerError::rate_limited("Rate limit exceeded", None, None, None),
        ),
    ] {
        let server = serve(move |seen| match seen.path.as_str() {
            "/account" => with_cookie(FakeServer::text(status, REFUSED), "sid=anon"),
            _ => FakeServer::text(200, LOGGED_OUT),
        })
        .await;
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(&quill_get("account"), &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=old"], start()).await;
        assert_eq!(bench.search(&model).await.result, Err(expected));
        assert_eq!(bench.cookies().await, ["sid=old"]);
    }
}

/// The engine logs in again on every search of such a tracker, and only the
/// repeated search tells the accepted login from a refused one.
#[tokio::test]
async fn an_empty_search_after_an_accepted_login_is_no_failure() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        for yaml in [QUILL.to_owned(), quill_post(), quill_2fa()] {
            for (stored, redirects) in [
                ("uid=5", false),
                ("uid=5", true),
                ("uid=4", false),
                ("uid=4", true),
            ] {
                let server = serve(move |seen| match seen.path.as_str() {
                    "/login.php" => FakeServer::text(200, fixture!("quill-login-page.html")),
                    "/takelogin.php" => {
                        let (status, mut headers, body) = if redirects {
                            redirect("/index.php")
                        } else {
                            FakeServer::text(200, NO_ROWS)
                        };
                        headers.push(("set-cookie".to_owned(), "uid=5; Path=/".to_owned()));
                        (status, headers, body)
                    }
                    "/index.php" => FakeServer::text(200, NO_ROWS),
                    _ => FakeServer::text(200, NO_MENU),
                })
                .await;
                let bench = Bench::new(&guest, backend, &[]).await;
                let mut settings = credentials();
                settings["2facode"] = json!("123456");
                let model = bench
                    .insert(&linked(&yaml, &[&server.base]), settings)
                    .await;
                store_session(bench.env.db.db(), &model, &[stored], start()).await;
                let run = bench.search(&model).await;
                assert_eq!(run.result, Ok(Vec::new()), "{stored} {redirects}");
                assert_eq!(paths(&server, "POST"), ["/takelogin.php"]);
                let health = bench.reload(&model).await.health_status;
                assert_ne!(health.as_deref(), Some("needs_login"));
                assert_eq!(bench.cookies().await, ["uid=5"]);
            }
        }
    }
}

#[tokio::test]
async fn an_empty_search_with_a_valid_session_is_no_failure() {
    let Some(guest) = guest() else { return };
    for yaml in [
        QUILL.to_owned(),
        quill_post(),
        quill_2fa(),
        quill_get("account"),
    ] {
        let server = always(200, NO_ROWS).await;
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(&yaml, &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
        assert_eq!(bench.search(&model).await.result, Ok(Vec::new()));
        assert_eq!(paths(&server, "GET"), ["/search"]);
        let health = bench.reload(&model).await.health_status;
        assert_eq!(health.as_deref(), Some("unknown"));
        assert_eq!(bench.cookies().await, ["sid=valid"]);
    }
}

#[tokio::test]
async fn a_refused_one_time_code_asks_for_a_person() {
    let Some(guest) = guest() else { return };
    let server = serve(|seen| match seen.path.as_str() {
        "/login.php" => FakeServer::text(200, fixture!("quill-login-page.html")),
        "/takelogin.php" => FakeServer::text(200, REFUSED),
        _ => FakeServer::text(200, LOGGED_OUT),
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(&quill_2fa(), &[&server.base]);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=old"], start()).await;
    let run = bench.search(&model).await;
    assert!(
        matches!(run.result, Err(IndexerError::LoginRequired(_))),
        "{run:?}"
    );
    let health = bench.reload(&model).await.health_status;
    assert_eq!(health.as_deref(), Some("needs_login"));
}

fn with_cookie((status, mut headers, body): Answer, cookie: &str) -> Answer {
    headers.push(("set-cookie".to_owned(), format!("{cookie}; Path=/")));
    (status, headers, body)
}

/// The engine logs in after an outage too, and calls any answer to that but a
/// 401 or a known error message a success, with whatever cookie came along.
#[tokio::test]
async fn a_login_during_an_outage_does_not_replace_the_session() {
    let Some(guest) = guest() else { return };
    for backend in backends() {
        for yaml in [quill_2fa(), QUILL.to_owned(), quill_post()] {
            for (search, submit) in [(429, 429), (500, 500), (403, 403), (200, 403)] {
                let down = Arc::new(Mutex::new(true));
                let state = Arc::clone(&down);
                let server = serve(move |seen| {
                    let down = *state.lock().unwrap();
                    let cookie = seen.headers.get("cookie").map_or("", String::as_str);
                    match seen.path.as_str() {
                        "/search" if down => FakeServer::text(search, LOGGED_OUT),
                        "/search" if cookie.contains("sid=valid") => {
                            FakeServer::text(200, fixture!("quill-search.html"))
                        }
                        "/takelogin.php" if down => {
                            with_cookie(FakeServer::text(submit, "no"), "sid=anon")
                        }
                        path => quill_page(path, "", fixture!("quill-login-page.html")),
                    }
                })
                .await;
                let bench = Bench::new(&guest, backend, &[]).await;
                let yaml = linked(&yaml, &[&server.base]);
                let model = bench.insert(&yaml, credentials()).await;
                store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
                assert!(bench.search(&model).await.result.is_err());
                assert_eq!(paths(&server, "POST").len(), 1);
                assert_eq!(bench.cookies().await, ["sid=valid"], "{search} {submit}");
                let model = bench.reload(&model).await;
                assert_eq!(model.health_status.as_deref(), Some("unknown"));

                *down.lock().unwrap() = false;
                assert_eq!(titles(&bench.search(&model).await).len(), 1);
                assert_eq!(paths(&server, "POST").len(), 1);
            }
        }
    }
}

/// The outage can end while the engine is logging in.
#[tokio::test]
async fn a_successful_search_keeps_only_a_login_that_worked() {
    let Some(guest) = guest() else { return };
    for (submit, kept) in [(500, "sid=valid"), (200, "sid=new")] {
        let asked = Arc::new(Mutex::new(false));
        let server = serve(move |seen| match seen.path.as_str() {
            "/search" if std::mem::replace(&mut *asked.lock().unwrap(), true) => {
                FakeServer::text(200, fixture!("quill-search.html"))
            }
            // Some trackers answer a visitor who is not logged in like this.
            "/search" => FakeServer::text(404, "no"),
            "/takelogin.php" => with_cookie(FakeServer::text(submit, NO_ROWS), "sid=new"),
            path => quill_page(path, "", fixture!("quill-login-page.html")),
        })
        .await;
        let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
        let yaml = linked(QUILL, &[&server.base]);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
        assert_eq!(titles(&bench.search(&model).await).len(), 1);
        assert_eq!(bench.cookies().await, [kept], "{submit}");
    }
}

/// A login by hand goes to the active link, so another link that asks for one
/// says nothing the user could act on.
#[tokio::test]
async fn only_the_first_link_asks_for_a_login() {
    let Some(guest) = guest() else { return };
    let captcha_page = fixture!("quill-captcha-page.html");
    let form_page = fixture!("quill-login-page.html");
    // Together, since Prowlarr waits seconds between its tries of a server that
    // fails.
    let mut cases = tokio::task::JoinSet::new();
    for backend in backends() {
        for (yaml, login_page) in [
            (QUILL_CAPTCHA.to_owned(), captcha_page),
            (quill_2fa(), form_page),
            (QUILL.to_owned(), form_page),
            (quill_post(), form_page),
        ] {
            for healthy_third in [false, true] {
                let case = second_link_wants_a_login(
                    guest.clone(),
                    backend,
                    yaml.clone(),
                    login_page,
                    healthy_third,
                );
                cases.spawn(case);
            }
        }
    }
    cases.join_all().await;
}

async fn second_link_wants_a_login(
    guest: Guest,
    backend: Backend,
    yaml: String,
    login_page: &'static str,
    healthy_third: bool,
) {
    let first = serve(move |seen| match seen.path.as_str() {
        "/search" | "/takelogin.php" => FakeServer::text(503, "down"),
        path => quill_page(path, "", login_page),
    })
    .await;
    let second = serve(move |seen| match seen.path.as_str() {
        "/takelogin.php" => FakeServer::text(200, REFUSED),
        path => quill_page(path, "", login_page),
    })
    .await;
    let third = always(200, fixture!("quill-search.html")).await;
    let links = [&first.base, &second.base, &third.base].map(String::as_str);
    let links = if healthy_third {
        &links[..]
    } else {
        &links[..2]
    };
    let bench = Bench::new(&guest, backend, &[]).await;
    let model = bench.insert(&linked(&yaml, links), credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=valid"], start()).await;
    let run = bench.search(&model).await;
    if healthy_third {
        assert_eq!(titles(&run).len(), 1);
        assert_eq!(run.promoted_link.as_ref(), Some(&third.base));
    } else {
        let error = IndexerError::search_failed_status("Server error: HTTP 503", 503);
        assert_eq!(run.result, Err(error));
    }
    for server in [&first, &second] {
        let mut pages = paths(server, "GET");
        pages.retain(|path| path == "/login.php");
        assert_eq!(pages.len().max(paths(server, "POST").len()), 1);
    }
    let health = bench.reload(&model).await.health_status;
    assert_eq!(health.as_deref(), Some("unknown"));
    assert_eq!(bench.cookies().await, ["sid=valid"]);
}

/// The login the first link accepted is not one a person made meanwhile.
#[tokio::test]
async fn a_login_on_the_first_link_does_not_start_another_round() {
    let Some(guest) = guest() else { return };
    let first = search_down().await;
    let second = serve(|seen| match seen.path.as_str() {
        "/takelogin.php" => FakeServer::text(200, REFUSED),
        path => quill_page(path, "", fixture!("quill-login-page.html")),
    })
    .await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(&quill_2fa(), &[&first.base, &second.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let run = bench.search(&model).await;
    let error = IndexerError::search_failed_status("HTTP 404", 404);
    assert_eq!(run.result, Err(error));
    assert_eq!(paths(&first, "POST").len(), 1);
    assert_eq!(paths(&second, "POST").len(), 1);
    assert_eq!(bench.cookies().await, ["sid=abc123"]);
    let health = bench.reload(&model).await.health_status;
    assert_ne!(health.as_deref(), Some("needs_login"));
}

/// A site under another name than the trackers here: the guest scopes cookies
/// by host and not by port.
struct Elsewhere {
    base: String,
    seen: Arc<Mutex<Vec<axum::http::HeaderMap>>>,
}

impl Elsewhere {
    async fn start(body: &'static [u8]) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = seen.clone();
        let router = Router::new().fallback(move |req: Request| {
            requests.lock().unwrap().push(req.headers().clone());
            async move { body }
        });
        let listener = TcpListener::bind("localhost:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let base = format!("http://localhost:{port}");
        Self { base, seen }
    }

    /// The cookie and key headers of each request.
    fn credentials(&self) -> Vec<[Option<String>; 3]> {
        let seen = self.seen.lock().unwrap();
        let read = |headers: &axum::http::HeaderMap| {
            ["cookie", "x-download-key", "x-search-key"].map(|name| {
                let value = headers.get(name)?;
                Some(value.to_str().unwrap().to_owned())
            })
        };
        seen.iter().map(read).collect()
    }
}

/// Quill with a key in the headers of its searches and downloads, and
/// `download` added to its `download:` block.
fn quill_with_keys(links: &[&str], download: &str) -> String {
    let headers =
        |name: &str| format!("  headers:\n    {name}: [\"{{{{ .Config.password }}}}\"]\n");
    linked(QUILL, links).replace(
        "search:\n  paths:\n    - path: search\n",
        &format!(
            "download:\n{download}{}search:\n{}  paths:\n    - path: search\n      \
             followredirect: true\n",
            headers("X-Download-Key"),
            headers("X-Search-Key")
        ),
    )
}

/// [`quill_with_keys`], logged in.
async fn keyed_bench(guest: &Guest, yaml: &str) -> (Bench, cardigann_definitions::Model) {
    let bench = Bench::new(guest, Backend::Sqlite, &[]).await;
    let model = bench.insert(yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
    (bench, model)
}

fn requested(server: &FakeServer) -> RequestRecord {
    server.requests.lock().unwrap()[0].clone()
}

/// Trackers hand downloads to file hosts. What proves who is asking stays with
/// the tracker.
#[tokio::test]
async fn a_download_from_another_host_takes_no_credentials_there() {
    let Some(guest) = guest() else { return };
    let picks = "  selectors:\n    - {selector: a.torrent, attribute: href}\n";
    for (download, redirected) in [("", true), (picks, false)] {
        let files = Elsewhere::start(TORRENT).await;
        let target = format!("{}/file.torrent", files.base);
        let tracker = serve(move |_| {
            if redirected {
                redirect(&target)
            } else {
                let page = format!("<html><a class=\"torrent\" href=\"{target}\">x</a></html>");
                FakeServer::text(200, page)
            }
        })
        .await;
        let yaml = quill_with_keys(&[&tracker.base], download);
        let (bench, model) = keyed_bench(&guest, &yaml).await;
        let got = bench
            .download(&model, &format!("{}/dl/201", tracker.base))
            .await;
        assert_eq!(got.unwrap(), ResolvedDownload::Torrent(TORRENT.to_vec()));
        let asked = requested(&tracker).headers;
        assert_eq!(asked["cookie"], "sid=abc123");
        assert_eq!(asked["x-download-key"], "pw");
        let given = files.credentials();
        assert!(!given.is_empty());
        assert!(
            given.iter().all(|given| *given == [None, None, None]),
            "{given:?}"
        );
    }
}

#[tokio::test]
async fn a_search_redirected_to_another_host_takes_no_credentials_there() {
    let Some(guest) = guest() else { return };
    let other = Elsewhere::start(fixture!("quill-search.html").as_bytes()).await;
    let target = format!("{}/results", other.base);
    let tracker = serve(move |_| redirect(&target)).await;
    let yaml = quill_with_keys(&[&tracker.base], "");
    let (bench, model) = keyed_bench(&guest, &yaml).await;
    let run = bench.search(&model).await;
    assert!(!titles(&run).is_empty());
    let asked = requested(&tracker).headers;
    assert_eq!(asked["cookie"], "sid=abc123");
    assert_eq!(asked["x-search-key"], "pw");
    assert_eq!(other.credentials(), [[None, None, None]]);
}

/// What a person sees when the host refused to send a form to `site`.
fn not_sent_to(site: &Elsewhere) -> IndexerError {
    let site = site.base.trim_start_matches("http://");
    IndexerError::ConnectionFailed(format!(
        "Refused to send a form to {site}, which is not one of this indexer's hosts"
    ))
}

/// A 307 or 308 has the guest send the same body again, wherever it leads.
#[tokio::test]
async fn a_body_is_not_sent_on_to_another_host() {
    let Some(guest) = guest() else { return };
    let search = "    - path: search\n";
    let post = format!("{search}      method: post\n      followredirect: true\n");
    for status in [307, 308] {
        for login in [true, false] {
            let other = Elsewhere::start(NO_ROWS.as_bytes()).await;
            let target = format!("{}/taken", other.base);
            let from = if login { "/takelogin.php" } else { "/search" };
            let tracker = serve(move |seen| {
                if seen.path == from {
                    let (_, headers, body) = redirect(&target);
                    (status, headers, body)
                } else {
                    quill(seen)
                }
            })
            .await;
            let yaml = linked(QUILL, &[&tracker.base]);
            let yaml = if login {
                yaml
            } else {
                yaml.replace(search, &post)
            };
            let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
            let model = bench.insert(&yaml, credentials()).await;
            if !login {
                store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
            }
            let run = bench.search(&model).await;
            assert_eq!(run.result, Err(not_sent_to(&other)), "{status} {login}");
            let health = bench.reload(&model).await.health_status;
            assert_eq!(health.as_deref(), Some("unknown"));
            assert_eq!(paths(&tracker, "POST"), [from]);
            assert_eq!(other.seen.lock().unwrap().len(), 0, "{status} {login}");
        }
    }
}

#[tokio::test]
async fn a_refused_form_names_the_site_in_a_grab_and_a_logged_out_search() {
    let Some(guest) = guest() else { return };
    let other = Elsewhere::start(TORRENT).await;
    let target = format!("{}/taken?passkey=p4sskey", other.base);
    let tracker = serve(move |seen| {
        if seen.method == "POST" {
            let (_, headers, body) = redirect(&target);
            return (307, headers, body);
        }
        match seen.path.as_str() {
            "/login.php" => FakeServer::text(200, fixture!("quill-login-page.html")),
            _ => FakeServer::text(403, LOGGED_OUT),
        }
    })
    .await;
    // Its searches answer 403 to a visitor, which is not what went wrong.
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&tracker.base]);
    let model = bench.insert(&yaml, credentials()).await;
    assert_eq!(bench.search(&model).await.result, Err(not_sent_to(&other)));

    // A download that has to say thanks first.
    let thanks = format!(
        "  before:\n    path: {}/thanks?passkey=p4sskey\n    method: post\n    \
         inputs: {{id: \"201\"}}\n",
        other.base
    );
    let yaml = quill_with_keys(&[&tracker.base], &thanks);
    let (bench, model) = keyed_bench(&guest, &yaml).await;
    let url = format!("{}/dl/201?token=1", tracker.base);
    let got = bench.download(&model, &url).await;
    let Err(GrabFailure::Tracker(error)) = got else {
        panic!("{got:?}");
    };
    assert_eq!(error, not_sent_to(&other));
    assert_eq!(other.seen.lock().unwrap().len(), 0);
}

/// Seen from a proxy, since the ports are the default ones: a form that may go
/// to the https site is on its way there once the proxy is asked for it.
#[tokio::test]
async fn a_listed_http_site_gets_its_form_over_https_only() {
    let Some(guest) = guest() else { return };
    for (listed, target, refusal) in [
        ("http://8.8.8.8", "https://8.8.8.8/takelogin.php", None),
        (
            "http://8.8.8.8",
            "https://8.8.4.4/takelogin.php",
            Some("8.8.4.4, which is not one of this indexer's hosts"),
        ),
        (
            "http://8.8.8.8",
            "https://8.8.8.8:8443/takelogin.php",
            Some("8.8.8.8:8443, which is not one of this indexer's hosts"),
        ),
        (
            "http://8.8.8.8:8080",
            "https://8.8.8.8/takelogin.php",
            Some("8.8.8.8, which is not one of this indexer's hosts"),
        ),
        (
            "http://8.8.8.8",
            "http://8.8.8.8/takelogin.php",
            Some("8.8.8.8, which is not reached over https"),
        ),
    ] {
        let form = fixture!("quill-login-page.html").replace("takelogin.php", target);
        let proxy = serve(move |seen| match seen.method.as_str() {
            "CONNECT" => FakeServer::text(502, "no"),
            _ => quill_page(&seen.path, "", &form),
        })
        .await;
        let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
        let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
        let model = bench.insert(&linked(QUILL, &[listed]), credentials()).await;
        let run = bench.search(&model).await;
        let Err(IndexerError::ConnectionFailed(text)) = &run.result else {
            panic!("{listed} {target}: {run:?}");
        };
        match refusal {
            Some(refusal) => assert!(text.ends_with(refusal), "{listed} {target}: {text}"),
            None => assert!(text.ends_with(" refused the tunnel"), "{text}"),
        }
        let tunnels = paths(&proxy, "CONNECT").len();
        assert_eq!(tunnels > 0, refusal.is_none(), "{listed} {target}");
        assert!(paths(&proxy, "POST").is_empty());
    }
}

/// What a person sees when nothing secret could be sent to `http://8.8.8.8`.
fn not_over_https() -> IndexerError {
    IndexerError::ConnectionFailed(
        "Refused to send a login or form to 8.8.8.8, which is not reached over https".to_owned(),
    )
}

/// A person could not log in there either, so this never asks for one.
#[tokio::test]
async fn a_login_over_plain_http_is_refused_and_says_so() {
    let Some(guest) = guest() else { return };
    let method = "path: login.php\n  method: form\n  form: form#login";
    let by_cookie = QUILL.replace(method, "method: cookie").replace(
        "    username: \"{{ .Config.username }}\"\n    password: \"{{ .Config.password }}\"\n",
        "    cookie: \"{{ .Config.cookie }}\"\n",
    );
    for (case, yaml, page) in [
        ("form", QUILL.to_owned(), fixture!("quill-login-page.html")),
        (
            "captcha",
            QUILL_CAPTCHA.to_owned(),
            fixture!("quill-captcha-page.html"),
        ),
        ("2fa", quill_2fa(), fixture!("quill-login-page.html")),
        ("post", quill_post(), ""),
        ("get", quill_get("account"), ""),
        ("get", quill_get("search"), ""),
        ("cookie", by_cookie, ""),
    ] {
        for backend in backends() {
            let proxy = serve(move |seen| match seen.path.as_str() {
                "/search" => FakeServer::text(200, LOGGED_OUT),
                path => quill_page(path, "", page),
            })
            .await;
            let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
            let bench = Bench::new(&guest, backend, &vars).await;
            let yaml = linked(&yaml, &["http://8.8.8.8"]);
            let mut config = credentials();
            config["cookie"] = json!("sid=abc123");
            let model = bench.insert(&yaml, config).await;
            for stored in [false, true] {
                if stored {
                    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
                }
                let run = bench.search(&model).await;
                assert_eq!(run.result, Err(not_over_https()), "{case} {stored}");
                let after = bench.reload(&model).await;
                assert_ne!(after.health_status.as_deref(), Some("needs_login"));
                assert_eq!(bench.sessions().await.len(), usize::from(stored), "{case}");
            }
            for seen in proxy.requests.lock().unwrap().iter() {
                assert_eq!(seen.method, "GET", "{case}");
                assert_eq!(seen.headers.get("cookie"), None, "{case}");
                let query = seen.raw_query.as_deref().unwrap_or_default();
                assert!(!query.contains("password"), "{case}: {query}");
            }
        }
    }
}

/// A failure of the tracker itself is the better reason, and another link that
/// is reached safely takes over.
#[tokio::test]
async fn a_link_over_plain_http_does_not_hide_an_outage_or_a_better_link() {
    let Some(guest) = guest() else { return };
    let limited = || IndexerError::rate_limited("Rate limit exceeded", None, None, None);
    let down = || IndexerError::search_failed_status("Server error: HTTP 503", 503);
    for (status, expected) in [(429, limited()), (503, down())] {
        let proxy = always(status, "no").await;
        let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
        let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
        let yaml = linked(QUILL, &["http://8.8.8.8"]);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
        assert_eq!(bench.search(&model).await.result, Err(expected));
    }

    // Nobody was there to refuse a login to.
    let proxy_url = format!("http://{}", closed_port().await);
    let vars = [("MYDIA_PROXY_URL", proxy_url.as_str())];
    let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
    let yaml = linked(QUILL, &["http://8.8.8.8"]);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
    let run = bench.search(&model).await;
    let Err(IndexerError::ConnectionFailed(text)) = &run.result else {
        panic!("{run:?}");
    };
    assert!(text.starts_with("connection through proxy"), "{text}");

    let proxy = serve(quill).await;
    let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
    let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
    let safe = serve(quill).await;
    let yaml = linked(QUILL, &["http://8.8.8.8", &safe.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let run = bench.search(&model).await;
    assert!(!titles(&run).is_empty());
    assert_eq!(run.promoted_link.as_ref(), Some(&safe.base));
    assert_eq!(bench.cookies().await, ["sid=abc123"]);
}

/// A tracker without a login has nothing to miss.
#[tokio::test]
async fn a_public_tracker_over_plain_http_is_searched() {
    let Some(guest) = guest() else { return };
    let with_cookie = |body| (200, vec![("set-cookie".to_owned(), "v=1".to_owned())], body);
    for (page, found) in [(LANTERN_ROWS, true), (NO_MENU, false)] {
        let proxy = serve(move |_| with_cookie(page.as_bytes().to_vec())).await;
        let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
        let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
        let yaml = linked(LANTERN, &["http://8.8.8.8"]);
        let run = bench.search(&bench.insert(&yaml, json!({})).await).await;
        assert_eq!(!titles(&run).is_empty(), found);
    }
}

/// The tracker answers a grab without its cookies with a page to log in on.
#[tokio::test]
async fn a_grab_over_plain_http_says_what_was_missing() {
    let Some(guest) = guest() else { return };
    let picks = "  selectors:\n    - {selector: a.torrent, attribute: href}\n";
    let thanks = "  before:\n    path: thanks.php\n    method: post\n    inputs: {id: \"201\"}\n";
    for (case, status) in [("", 200), ("", 403), (picks, 200), (thanks, 200)] {
        let proxy = always(status, LOGGED_OUT).await;
        let vars = [("MYDIA_PROXY_URL", proxy.base.as_str())];
        let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
        let yaml = quill_with_keys(&["http://8.8.8.8"], case);
        let model = bench.insert(&yaml, credentials()).await;
        store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;
        let got = bench.download(&model, "http://8.8.8.8/dl/201").await;
        let Err(GrabFailure::Tracker(error)) = got else {
            panic!("{case:?} {status}: {got:?}");
        };
        assert_eq!(error, not_over_https(), "{case:?} {status}");
        for seen in proxy.requests.lock().unwrap().iter() {
            assert_eq!(seen.method, "GET");
            assert_eq!(seen.headers.get("cookie"), None);
            assert_eq!(seen.headers.get("x-download-key"), None);
        }
    }
}

/// `links:` and an absolute search path name the sites a definition trusts.
#[tokio::test]
async fn a_definitions_own_hosts_get_its_credentials() {
    let Some(guest) = guest() else { return };
    let rows = fixture!("quill-search.html").as_bytes();
    let api = Elsewhere::start(rows).await;
    let tracker = always(200, LOGGED_OUT).await;
    let yaml = quill_with_keys(&[&tracker.base], "")
        .replace("- path: search\n", &format!("- path: {}/api\n", api.base));
    let (bench, model) = keyed_bench(&guest, &yaml).await;
    assert!(!titles(&bench.search(&model).await).is_empty());
    let [cookie, _, key] = api.credentials().remove(0);
    assert_eq!(cookie.as_deref(), Some("sid=abc123"));
    assert_eq!(key.as_deref(), Some("pw"));

    let mirror = Elsewhere::start(rows).await;
    let down = always(503, "no").await;
    let yaml = quill_with_keys(&[&down.base, &mirror.base], "");
    let (bench, model) = keyed_bench(&guest, &yaml).await;
    let run = bench.search(&model).await;
    assert_eq!(run.promoted_link.as_ref(), Some(&mirror.base));
    let [cookie, _, key] = mirror.credentials().remove(0);
    assert_eq!(cookie.as_deref(), Some("sid=abc123"));
    assert_eq!(key.as_deref(), Some("pw"));
}

/// Hands out an adapter that is ready.
struct Ready(Arc<ProwlarrAdapter>);

#[async_trait]
impl EngineSource for Ready {
    async fn deliver(
        &self,
        _progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
    ) -> Result<PathBuf, DeliveryError> {
        Ok(PathBuf::from("engine"))
    }

    async fn load(&self, _path: &Path) -> Result<Arc<dyn LoadedEngine>, DeliveryError> {
        Ok(self.0.clone())
    }

    fn cache_bytes(&self) -> io::Result<Option<u64>> {
        Ok(None)
    }

    fn cache_changes(&self) -> tokio::sync::watch::Receiver<()> {
        tokio::sync::watch::channel(()).1
    }

    fn delete_cache(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Anyone who can name an indexer picks the link: a feed, or a request to grab.
#[tokio::test]
async fn only_links_on_the_definitions_own_sites_are_grabbed_by_the_engine() {
    let Some(guest) = guest() else { return };
    let vars = [("CARDIGANN_ENGINE", "prowlarr")];
    let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
    let tracker = serve(|_| (200, Vec::new(), TORRENT.to_vec())).await;
    let mirror = Elsewhere::start(TORRENT).await;
    let foreign = serve(|_| (200, Vec::new(), TORRENT.to_vec())).await;
    let yaml = linked(QUILL, &[&tracker.base, &mirror.base]);
    let model = bench.insert(&yaml, credentials()).await;
    store_session(bench.env.db.db(), &model, &["sid=abc123"], start()).await;

    // The adapter itself, were it ever asked.
    let link = format!("{}/dl/1", foreign.base);
    bench.download(&model, &link).await.unwrap();
    assert!(!requested(&foreign).headers.contains_key("cookie"));

    let (_env, engines) = engines_of(bench).await;
    let resolved = engines.resolve_download(&model.name, &link).await;
    assert_eq!(
        resolved.unwrap(),
        CardigannDownloadResolution::NotApplicable
    );
    assert_eq!(count(&foreign), 1);

    for base in [&tracker.base, &mirror.base] {
        let link = format!("{base}/dl/1");
        let resolved = engines.resolve_download(&model.name, &link).await;
        let torrent = ResolvedDownload::Torrent(TORRENT.to_vec());
        assert_eq!(
            resolved.unwrap(),
            CardigannDownloadResolution::Resolved(torrent)
        );
    }
    assert_eq!(requested(&tracker).headers["cookie"], "sid=abc123");
    assert_eq!(mirror.credentials()[0][0].as_deref(), Some("sid=abc123"));
}

/// `bench` with its adapter loaded and active.
async fn engines_of(bench: Bench) -> (Env, CardigannEngines) {
    let env = bench.env;
    let engines = CardigannEngines::new(
        Arc::new(Ready(Arc::new(bench.adapter))),
        BuiltinEngine::new(env.db.db().clone(), env.config.clone()),
        env.config.clone(),
        EventBus::new(16),
        env.clock.clone(),
    );
    engines.reconcile();
    while engines.active() != EngineKind::Prowlarr {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    (env, engines)
}

/// Nothing was sent to the tracker, so the built-in code's request is the first
/// one and not a second attempt.
#[tokio::test]
async fn a_grab_without_a_slot_is_left_to_the_builtin_code() {
    let Some(guest) = guest() else { return };
    let page = "<html><body><a class=\"torrent\" href=\"/dl/1\">get</a></body></html>";
    let tracker = always(200, page).await;
    let vars = [("CARDIGANN_ENGINE", "prowlarr")];
    let bench = Bench::new(&guest, Backend::Sqlite, &vars).await;
    let block = "download:\n  selectors:\n    - selector: a.torrent\n      attribute: href\n";
    let yaml = format!("{}\n{block}", linked(LANTERN, &[&tracker.base]));
    let model = bench.insert(&yaml, json!({})).await;
    let parsed = parse_definition(&model.definition).unwrap();
    let url = format!("{}/t/101", tracker.base);
    let far = Instant::now() + Duration::from_mins(10);
    let slots = bench.slots.clone();
    let _grabbing = slots.grab(far).await.unwrap();

    let short = request(&model, &parsed, Duration::from_millis(50));
    let waited = bench.adapter.download(short, &url).await;
    assert!(matches!(waited, Err(GrabFailure::Engine(_))), "{waited:?}");
    assert_eq!(count(&tracker), 0);

    let (_env, engines) = engines_of(bench).await;
    let grab = tokio::spawn({
        let (name, url) = (model.name.clone(), url.clone());
        async move { engines.resolve_download(&name, &url).await }
    });
    // Long enough to reach the wait for a slot, whose two minutes then pass.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!grab.is_finished());
    tokio::time::pause();
    tokio::time::advance(Duration::from_mins(2)).await;
    tokio::time::resume();
    let resolved = grab.await.unwrap().unwrap();
    let link = ResolvedDownload::Link(format!("{}/dl/1", tracker.base));
    assert_eq!(resolved, CardigannDownloadResolution::Resolved(link));
    assert_eq!(paths(&tracker, "GET"), ["/t/101"]);
}

/// It sends the tracker nothing, and the text says so.
#[tokio::test]
async fn a_grab_without_its_session_says_why() {
    let Some(guest) = guest() else { return };
    let server = always(200, "no").await;
    let bench = Bench::new(&guest, Backend::Sqlite, &[]).await;
    let yaml = linked(QUILL, &[&server.base]);
    let model = bench.insert(&yaml, credentials()).await;
    let url = format!("{}/dl/1", server.base);
    let conn = bench.env.db.db().conn();
    sea_orm::ConnectionTrait::execute_unprepared(conn, "DROP TABLE cardigann_search_sessions")
        .await
        .unwrap();
    let unread = bench.download(&model, &url).await;
    let Err(GrabFailure::Tracker(IndexerError::Internal(text))) = &unread else {
        panic!("{unread:?}");
    };
    assert_eq!(
        text,
        "Could not read the stored login session. The tracker was not asked"
    );
    assert_eq!(count(&server), 0);
}
