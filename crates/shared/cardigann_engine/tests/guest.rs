//! Runs the real guest against an in-memory host. The expected values are the
//! ones the guest's own fixture tests get from the same definitions and pages
//! on plain .NET.

#![allow(clippy::unwrap_used, reason = "test helpers")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use mydia_cardigann_engine::{
    Call, CallError, DownloadPayload, EngineError, Guest, Host, HttpError, HttpReq, HttpResp,
    LoadError, LogLevel, Query, QueryKind, Session, Setting,
};
use tokio::time::{Instant, MissedTickBehavior};

use crate::support;

const LANTERN: &str = include_str!("fixtures/lantern-public.yml");
const LANTERN_PAGE: &str = include_str!("fixtures/lantern-search.html");
const LANTERN_SEARCH: &str = "https://lantern.invalid/search?q=harbor";
const MOSS: &str = include_str!("fixtures/moss-download-before.yml");
const TORRENT: &[u8] =
    b"d4:infod6:lengthi5e4:name1:a12:piece lengthi16384e6:pieces20:AAAAAAAAAAAAAAAAAAAAee";

/// Answers from a map of URLs; anything else is a 404.
#[derive(Default)]
struct CannedHost {
    responses: HashMap<String, (u16, Vec<u8>)>,
    requested: Mutex<Vec<String>>,
}

impl CannedHost {
    fn new<B: Into<Vec<u8>>>(
        responses: impl IntoIterator<Item = (&'static str, u16, B)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            responses: responses
                .into_iter()
                .map(|(url, status, body)| (url.to_owned(), (status, body.into())))
                .collect(),
            requested: Mutex::default(),
        })
    }

    fn lantern() -> Arc<Self> {
        Self::new([(LANTERN_SEARCH, 200, LANTERN_PAGE)])
    }
}

#[async_trait]
impl Host for CannedHost {
    async fn http_request(&self, req: HttpReq) -> Result<HttpResp, HttpError> {
        let (status, body) = self
            .responses
            .get(&req.url)
            .cloned()
            .unwrap_or((404, Vec::new()));
        self.requested.lock().unwrap().push(req.url);
        Ok(HttpResp {
            status,
            headers: Vec::new(),
            body,
        })
    }

    fn log(&self, _level: LogLevel, _message: &str) {}
}

/// Never answers a request.
struct SilentHost;

#[async_trait]
impl Host for SilentHost {
    async fn http_request(&self, _req: HttpReq) -> Result<HttpResp, HttpError> {
        std::future::pending().await
    }

    fn log(&self, _level: LogLevel, _message: &str) {}
}

fn call(host: Arc<dyn Host>, definition: &str) -> Call<'_> {
    Call {
        host,
        definition,
        settings: Vec::new(),
        session: Session {
            cookies: Vec::new(),
            expires_unix: None,
        },
        deadline: Instant::now() + Duration::from_mins(1),
    }
}

fn query(term: &str) -> Query {
    Query {
        kind: QueryKind::Search,
        term: term.to_owned(),
        categories: Vec::new(),
        imdb_id: None,
        tmdb_id: None,
        tvdb_id: None,
        season: None,
        episode: None,
        limit: None,
        offset: None,
    }
}

async fn assert_searches(guest: &Guest) {
    let out = guest
        .search(call(CannedHost::lantern(), LANTERN), query("harbor"))
        .await
        .unwrap();
    assert_eq!(out.releases.len(), 2);
}

#[tokio::test]
async fn search_returns_releases() {
    let Some(guest) = support::guest() else {
        return;
    };
    let out = guest
        .search(call(CannedHost::lantern(), LANTERN), query("harbor"))
        .await
        .unwrap();

    let [first, second] = out.releases.as_slice() else {
        panic!("expected two releases, got {:?}", out.releases);
    };
    assert_eq!(first.title, "Paper Harbor 2031 1080p WEB-DL x264");
    assert_eq!(first.size, Some(1_610_612_736));
    assert_eq!(first.seeders, Some(42));
    assert_eq!(
        first.download_url.as_deref(),
        Some("https://lantern.invalid/dl/101.torrent")
    );
    assert_eq!(second.title, "Glass Orchard S02E05 720p HDTV x264");
    assert_eq!(second.seeders, Some(7));
    assert!(!out.request_failed);
    assert_eq!(out.failed_status, None);
}

#[tokio::test]
async fn a_check_tells_whether_the_guest_starts() {
    let Some(guest) = support::guest() else {
        return;
    };
    let deadline = || Instant::now() + Duration::from_mins(1);
    guest.check(deadline()).await.unwrap();

    let starved = guest.clone().with_memory_limit(1024 * 1024);
    let result = starved.check(deadline()).await;
    assert!(matches!(result, Err(CallError::MemoryLimit)), "{result:?}");
    let result = guest.check(Instant::now()).await;
    assert!(matches!(result, Err(CallError::Deadline)), "{result:?}");
}

#[tokio::test]
async fn download_returns_torrent_bytes() {
    let Some(guest) = support::guest() else {
        return;
    };
    let host = CannedHost::new([
        ("https://moss.invalid/before", 200, b"ok".as_slice()),
        ("https://moss.invalid/dl/1.torrent", 200, TORRENT),
    ]);
    let out = guest
        .download(
            call(host.clone(), MOSS),
            "https://moss.invalid/dl/1.torrent",
        )
        .await
        .unwrap();

    let DownloadPayload::Bytes(bytes) = out.payload else {
        panic!("expected bytes, got {:?}", out.payload);
    };
    assert_eq!(bytes, TORRENT);
    assert_eq!(
        *host.requested.lock().unwrap(),
        [
            "https://moss.invalid/before",
            "https://moss.invalid/dl/1.torrent"
        ]
    );
}

#[tokio::test]
async fn a_failed_host_request_is_reported() {
    let Some(guest) = support::guest() else {
        return;
    };
    let host = CannedHost::new([(LANTERN_SEARCH, 503, "")]);
    let out = guest
        .search(call(host, LANTERN), query("harbor"))
        .await
        .unwrap();

    assert!(out.releases.is_empty());
    assert!(out.request_failed);
    assert_eq!(out.failed_status, Some(503));
}

#[tokio::test]
async fn a_guest_error_is_typed() {
    let Some(guest) = support::guest() else {
        return;
    };
    let result = guest
        .search(call(CannedHost::lantern(), "not: [valid"), query("harbor"))
        .await;

    assert!(matches!(result, Err(CallError::Guest(_))), "{result:?}");
    assert_searches(&guest).await;
}

#[tokio::test]
async fn deadline_stops_a_call() {
    let Some(guest) = support::guest() else {
        return;
    };
    let started = Instant::now();
    let mut stuck = call(Arc::new(SilentHost), LANTERN);
    stuck.deadline = started + Duration::from_millis(200);
    let result = guest.search(stuck, query("harbor")).await;

    assert!(matches!(result, Err(CallError::Deadline)), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_searches(&guest).await;
}

#[tokio::test]
async fn memory_limit_is_reported() {
    let Some(guest) = support::guest() else {
        return;
    };
    let small = guest.clone().with_memory_limit(16 * 1024 * 1024);
    let result = small
        .search(call(CannedHost::lantern(), LANTERN), query("harbor"))
        .await;

    assert!(matches!(result, Err(CallError::MemoryLimit)), "{result:?}");
    assert_searches(&guest).await;
}

/// The guest catches .NET's out-of-memory exception while it parses, and would
/// report a search that found nothing.
#[tokio::test]
async fn running_out_of_memory_while_parsing_is_not_an_empty_result() {
    let Some(guest) = support::guest() else {
        return;
    };
    let small = guest.with_memory_limit(112 * 1024 * 1024);
    let result = small
        .search(call(large_page_host(8), LANTERN), query("harbor"))
        .await;

    assert!(matches!(result, Err(CallError::MemoryLimit)), "{result:?}");
}

/// Here the guest reports the exception as an internal error of its own.
#[tokio::test]
async fn running_out_of_memory_in_a_download_is_reported() {
    let Some(guest) = support::guest() else {
        return;
    };
    let url = "https://lantern.invalid/dl/101.torrent";
    let host = CannedHost::new([(url, 200, vec![b'A'; 32 * 1024 * 1024])]);
    let result = guest
        .with_memory_limit(112 * 1024 * 1024)
        .download(call(host, LANTERN), url)
        .await;

    assert!(matches!(result, Err(CallError::MemoryLimit)), "{result:?}");
}

#[test]
fn debug_output_hides_what_the_guest_said() {
    let error = CallError::Guest(EngineError::Http(
        "https://lantern.invalid/private?key=hidden".to_owned(),
    ));
    assert_eq!(format!("{error:?}"), "Guest(..)");
    assert_eq!(
        format!("{:?}", CallError::Trap("unreachable".to_owned())),
        "Trap(\"unreachable\")"
    );
}

#[tokio::test]
async fn concurrent_calls_do_not_share_state() {
    let Some(guest) = support::guest() else {
        return;
    };
    // The same definition, asking for the shelf named by a setting.
    let definition = LANTERN
        .replace(
            "settings: []",
            "settings:\n  - {name: shelf, type: text, label: Shelf}",
        )
        .replace(
            "    q: \"{{ .Keywords }}\"",
            "    q: \"{{ .Config.shelf }}\"",
        );
    let host = CannedHost::new([
        (
            "https://lantern.invalid/search?q=paper",
            200,
            LANTERN_PAGE.to_owned(),
        ),
        (
            "https://lantern.invalid/search?q=copper",
            200,
            LANTERN_PAGE.replace("Paper Harbor", "Copper Harbor"),
        ),
    ]);
    let search = |shelf: &str| {
        let mut call = call(host.clone(), &definition);
        call.settings = vec![Setting {
            name: "shelf".to_owned(),
            value: shelf.to_owned(),
        }];
        guest.search(call, query("harbor"))
    };
    let (paper, copper) = tokio::join!(search("paper"), search("copper"));

    assert_eq!(
        paper.unwrap().releases[0].title,
        "Paper Harbor 2031 1080p WEB-DL x264"
    );
    assert_eq!(
        copper.unwrap().releases[0].title,
        "Copper Harbor 2031 1080p WEB-DL x264"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_long_parse_yields() {
    let Some(guest) = support::guest() else {
        return;
    };
    // As a task of its own: a woken task goes to the runtime's queue, which is
    // checked many times before timers and sockets are.
    let search = tokio::spawn(async move {
        let out = guest
            .search(call(large_page_host(1), LANTERN), query("harbor"))
            .await;
        (out, Instant::now())
    });

    let started = Instant::now();
    let mut interval = tokio::time::interval(Duration::from_millis(10));
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ticks = 0;
    while !search.is_finished() {
        interval.tick().await;
        ticks += 1;
    }
    let (out, finished) = search.await.unwrap();
    assert!(out.unwrap().releases.len() > 1000);
    // Far below one tick per 10 ms, for slow machines, and far above the one
    // per 610 ms of a guest that is polled again before the timers are.
    let elapsed = finished - started;
    assert!(
        elapsed / ticks < Duration::from_millis(100),
        "{ticks} ticks in {elapsed:?}"
    );
}

/// Panics on its first request.
struct PanickingHost;

#[async_trait]
#[expect(clippy::panic, reason = "the panic is what it is for")]
impl Host for PanickingHost {
    async fn http_request(&self, _req: HttpReq) -> Result<HttpResp, HttpError> {
        panic!("on purpose")
    }

    fn log(&self, _level: LogLevel, _message: &str) {}
}

/// Nothing but the epoch interrupts a guest that parses, and the only thread of
/// this runtime cannot look at the deadline before that. The clock sleeps
/// between calls, so it has to be back whatever the call before came to.
#[tokio::test(flavor = "current_thread")]
async fn a_busy_guest_stops_at_its_deadline_whatever_came_before() {
    let Some(guest) = support::guest() else {
        return;
    };
    let host = large_page_host(8);
    let assert_stops = async |after: &str| {
        // Long enough for the clock to fall asleep.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let started = Instant::now();
        let mut busy = call(host.clone(), LANTERN);
        busy.deadline = started + Duration::from_millis(700);
        let result = guest.search(busy, query("harbor")).await;
        let took = started.elapsed();
        assert!(
            matches!(result, Err(CallError::Deadline)),
            "after {after}: {result:?}"
        );
        assert!(took < Duration::from_secs(3), "after {after}: {took:?}");
    };
    assert_stops("loading").await;

    let cancelled = guest.search(call(Arc::new(SilentHost), LANTERN), query("harbor"));
    let cancelled = tokio::time::timeout(Duration::from_millis(300), cancelled);
    assert!(cancelled.await.is_err());
    assert_stops("a cancelled call").await;

    let panicking = guest.clone();
    let died = tokio::spawn(async move {
        let call = call(Arc::new(PanickingHost), LANTERN);
        panicking.search(call, query("harbor")).await.is_ok()
    });
    assert!(died.await.unwrap_err().is_panic());
    assert_stops("a panic").await;
}

/// The search page with this many megabytes of rows, each a release of its own.
fn large_page_host(megabytes: usize) -> Arc<CannedHost> {
    let (head, rest) = LANTERN_PAGE.split_once("<tr>").unwrap();
    let (rows, tail) = rest.split_once("</tbody>").unwrap();
    let mut page = head.to_owned();
    for id in 0.. {
        if page.len() > megabytes * 1024 * 1024 {
            break;
        }
        page.push_str("<tr>");
        page.push_str(&rows.replace("/10", &format!("/{id}-")));
    }
    page.push_str("</tbody>");
    page.push_str(tail);
    CannedHost::new([(LANTERN_SEARCH, 200, page)])
}

#[test]
fn load_rejects_a_wrong_checksum() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.cwasm");
    std::fs::write(&path, [0; 4096]).unwrap();

    let result = Guest::load(&path, &"0".repeat(64));
    assert!(matches!(result, Err(LoadError::ChecksumMismatch)));
}

#[test]
fn load_rejects_a_foreign_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("guest.cwasm");
    std::fs::write(&path, [0; 4096]).unwrap();

    let result = Guest::load(&path, &support::sha256_of(&path));
    let Err(LoadError::Incompatible(reason)) = result else {
        panic!("a foreign file loaded");
    };
    assert!(!reason.is_empty());
    assert!(!reason.contains(&*dir.path().to_string_lossy()), "{reason}");
}
