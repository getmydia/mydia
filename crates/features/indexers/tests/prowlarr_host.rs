//! The HTTP requests the Cardigann guest makes through its host, against local
//! servers only.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashSet;
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::HeaderMap;
use axum::response::Response;
use flate2::Compression;
use flate2::write::GzEncoder;
use mydia_cardigann_engine::{Header, Host as _, HttpError, HttpReq, HttpResp, LogLevel};
use mydia_indexers::adapters::cardigann::FlareSolverrOptions;
use mydia_indexers::cardigann::flaresolverr::{
    FlareSolverrSettings, SolvedCookie, clearance_lookup, clearance_put,
};
use mydia_indexers::cardigann::prowlarr::{GuestHost, HostOptions, LoginStage};
use mydia_net::gate::AddressPolicy;
use mydia_net::{Client, Egress, vpn};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::Instant;
use url::Url;

use crate::common::{self, capture_logs};

const BODY_CAP: usize = 32 * 1024 * 1024;
const CHALLENGE: &str =
    "<html><head><title>Just a moment...</title></head><body>challenge-platform</body></html>";

/// A request as it arrived.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    uri: String,
    headers: HeaderMap,
    body: Bytes,
    at: Instant,
}

impl Seen {
    fn all(&self, name: &str) -> Vec<&str> {
        let values = self.headers.get_all(name);
        values.iter().map(|value| value.to_str().unwrap()).collect()
    }
}

struct Server {
    base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    async fn start(answer: impl Fn(&Seen) -> Response + Send + Sync + 'static) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::clone(&seen);
        let answer = Arc::new(answer);
        let router = Router::new().fallback(move |req: Request| {
            let requests = Arc::clone(&requests);
            let answer = Arc::clone(&answer);
            async move {
                let (parts, body) = req.into_parts();
                let request = Seen {
                    method: parts.method.to_string(),
                    uri: parts.uri.to_string(),
                    headers: parts.headers,
                    body: axum::body::to_bytes(body, usize::MAX).await.unwrap(),
                    at: Instant::now(),
                };
                requests.lock().unwrap().push(request.clone());
                answer(&request)
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self { base, seen }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn respond(status: u16, headers: &[(&str, &str)], body: impl Into<Body>) -> Response {
    let mut response = Response::builder().status(status);
    for (name, value) in headers {
        response = response.header(*name, *value);
    }
    response.body(body.into()).unwrap()
}

/// Reaches local servers, none of which is the definition's own. The id keeps
/// the process-wide `requestDelay` slots of the tests apart.
fn options(definition_id: &str) -> HostOptions {
    HostOptions {
        net: Client::direct(),
        policy: AddressPolicy::Approved,
        definition_id: definition_id.to_owned(),
        request_delay_ms: None,
        flaresolverr: FlareSolverrOptions {
            definition_enabled: false,
            settings: FlareSolverrSettings::default(),
        },
        trusted_origins: HashSet::new(),
        login_urls: Vec::new(),
        login_by_get: false,
        has_login: false,
    }
}

/// The definition's own sites.
fn trusting(bases: &[&str]) -> HashSet<String> {
    let bases = bases.iter();
    let origins = bases.map(|base| base.split_once("://").unwrap().1.to_owned());
    origins.collect()
}

fn request(method: &str, url: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> HttpReq {
    HttpReq {
        method: method.to_owned(),
        url: url.to_owned(),
        headers: headers
            .iter()
            .map(|(name, value)| Header {
                name: (*name).to_owned(),
                value: (*value).to_owned(),
            })
            .collect(),
        body: body.map(<[u8]>::to_vec),
    }
}

fn get(url: &str) -> HttpReq {
    request("GET", url, &[], None)
}

fn header<'a>(response: &'a HttpResp, name: &str) -> Vec<&'a str> {
    response
        .headers
        .iter()
        .filter(|header| header.name == name)
        .map(|header| header.value.as_str())
        .collect()
}

fn gzip(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(body).unwrap();
    encoder.finish().unwrap()
}

/// A local address nothing listens on.
async fn closed_port() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

async fn proxied_client(env: &[(&str, &str)]) -> Client {
    let env = common::test_env(mydia_db::Backend::Sqlite, env, "").await;
    Client::for_category(Egress::Indexers, &env.config.current())
}

#[tokio::test]
async fn a_private_address_is_refused() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        policy: AddressPolicy::PublicOnly,
        ..options("lantern-private")
    });
    let result = host.http_request(get(&server.url("/"))).await;
    assert!(matches!(result, Err(HttpError::Blocked(_))), "{result:?}");
    assert_eq!(host.report().requests, 0);
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn a_request_refused_before_sending_is_not_counted() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        trusted_origins: trusting(&[&server.base]),
        ..options("lantern-refused")
    });
    let url = server.url("/");
    for (req, blocked) in [
        (get("file:///etc/passwd"), true),
        (get("http://2130706433/"), true),
        (request("CONNECT", &url, &[], None), false),
        (request("GET", &url, &[("X Bad", "1")], None), false),
        (request("GET", &url, &[("X-Bad", "a\r\nb: c")], None), false),
    ] {
        let result = host.http_request(req.clone()).await;
        match result {
            Err(HttpError::Blocked(_)) if blocked => {}
            Err(HttpError::Other(_)) if !blocked => {}
            other => panic!("{req:?}: {other:?}"),
        }
    }
    assert_eq!(host.report().requests, 0);
    assert!(server.seen().is_empty());
}

#[tokio::test]
async fn a_redirect_is_returned_not_followed() {
    let server = Server::start(|_| respond(302, &[("location", "/elsewhere")], "")).await;
    let host = GuestHost::new(options("lantern-redirect"));
    let response = host.http_request(get(&server.url("/start"))).await.unwrap();
    assert_eq!(response.status, 302);
    assert_eq!(header(&response, "location"), ["/elsewhere"]);
    assert_eq!(server.seen().len(), 1);
    assert_eq!(host.report().requests, 1);
}

#[tokio::test]
async fn headers_and_bodies_pass_through() {
    // "Поиск" in windows-1251.
    const PAGE: &[u8] = &[0xCF, 0xEE, 0xE8, 0xF1, 0xEA];
    const FORM: &[u8] = &[0x00, 0xFF, b'a', b'=', 0xCF, b'\r', b'\n'];
    let server = Server::start(|_| {
        respond(
            200,
            &[
                ("set-cookie", "a=1; path=/"),
                ("set-cookie", "b=2; path=/"),
                ("content-type", "text/html; charset=windows-1251"),
            ],
            PAGE,
        )
    })
    .await;
    let host = GuestHost::new(HostOptions {
        trusted_origins: trusting(&[&server.base]),
        ..options("lantern-headers")
    });
    let response = host
        .http_request(request(
            "post",
            &server.url("/search?q=%CF"),
            &[
                ("Content-Type", "application/x-www-form-urlencoded"),
                ("User-Agent", "Lantern/1"),
                ("Host", "elsewhere.test"),
                ("Content-Length", "2"),
            ],
            Some(FORM),
        ))
        .await
        .unwrap();
    assert_eq!(
        header(&response, "set-cookie"),
        ["a=1; path=/", "b=2; path=/"]
    );
    assert_eq!(
        header(&response, "content-type"),
        ["text/html; charset=windows-1251"]
    );
    assert_eq!(response.body, PAGE);

    let seen = server.seen();
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].uri, "/search?q=%CF");
    assert_eq!(&seen[0].body[..], FORM);
    assert_eq!(seen[0].all("user-agent"), ["Lantern/1"]);
    assert_eq!(
        seen[0].all("content-type"),
        ["application/x-www-form-urlencoded"]
    );
    let authority = server.base.trim_start_matches("http://");
    assert_eq!(seen[0].all("host"), [authority]);
    assert_eq!(seen[0].all("content-length"), ["7"]);
}

#[tokio::test]
async fn a_post_without_a_body_says_so() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(options("lantern-empty-post"));
    host.http_request(request("POST", &server.url("/"), &[], None))
        .await
        .unwrap();
    assert_eq!(server.seen()[0].all("content-length"), ["0"]);
}

#[tokio::test]
async fn duplicate_request_headers_fold() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        trusted_origins: trusting(&[&server.base]),
        ..options("lantern-fold")
    });
    host.http_request(request(
        "GET",
        &server.url("/"),
        &[
            ("Cookie", "a=1"),
            ("Accept", "text/html"),
            ("cookie", "b=2"),
            ("ACCEPT", "text/plain"),
        ],
        None,
    ))
    .await
    .unwrap();
    let seen = server.seen();
    assert_eq!(seen[0].all("cookie"), ["a=1; b=2"]);
    assert_eq!(seen[0].all("accept"), ["text/html, text/plain"]);
}

#[tokio::test]
async fn gzip_is_inflated_and_a_corrupt_one_passes_through() {
    let packed = gzip(b"<html>rows</html>");
    let mut corrupt = packed.clone();
    corrupt.truncate(packed.len() - 9);
    let (good, bad) = (packed.clone(), corrupt.clone());
    let server = Server::start(move |seen| match seen.uri.as_str() {
        "/gzip" => respond(200, &[("content-encoding", "GZIP")], good.clone()),
        "/corrupt" => respond(200, &[("content-encoding", "gzip")], bad.clone()),
        _ => respond(200, &[("content-encoding", "br")], good.clone()),
    })
    .await;
    let host = GuestHost::new(options("lantern-gzip"));

    let response = host.http_request(get(&server.url("/gzip"))).await.unwrap();
    assert_eq!(response.body, b"<html>rows</html>");
    assert!(header(&response, "content-encoding").is_empty());
    assert!(header(&response, "content-length").is_empty());

    for (path, body, encoding) in [("/corrupt", &corrupt, "gzip"), ("/other", &packed, "br")] {
        let response = host.http_request(get(&server.url(path))).await.unwrap();
        assert_eq!(&response.body, body, "{path}");
        assert_eq!(header(&response, "content-encoding"), [encoding]);
    }
}

#[tokio::test]
async fn a_body_over_the_cap_fails() {
    let bomb = gzip(&vec![0; BODY_CAP + 1]);
    assert!(bomb.len() < 1024 * 1024);
    let server = Server::start(move |seen| match seen.uri.as_str() {
        "/fits" => respond(200, &[], vec![0; BODY_CAP]),
        "/plain" => respond(200, &[], vec![0; BODY_CAP + 1]),
        _ => respond(200, &[("content-encoding", "gzip")], bomb.clone()),
    })
    .await;
    let host = GuestHost::new(options("lantern-large"));
    let response = host.http_request(get(&server.url("/fits"))).await.unwrap();
    assert_eq!(response.body.len(), BODY_CAP);
    for path in ["/plain", "/gzip"] {
        let result = host.http_request(get(&server.url(path))).await;
        assert!(matches!(result, Err(HttpError::Other(_))), "{path}");
    }
    assert_eq!(host.report().requests, 3);
}

/// Sends two requests, moving the clock over the second one's wait. Only that
/// wait runs on a paused clock: with one, tokio may skip to the next timer
/// while a socket is still busy.
async fn send_two(delay: Duration, id: &str) -> (Server, Arc<GuestHost>, Instant) {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        request_delay_ms: Some(u64::try_from(delay.as_millis()).unwrap()),
        ..options(id)
    });
    let started = Instant::now();
    host.http_request(get(&server.url("/1"))).await.unwrap();
    let (second, ()) = tokio::join!(host.http_request(get(&server.url("/2"))), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(server.seen().len(), 1, "the second request did not wait");
        tokio::time::pause();
        tokio::time::advance(delay).await;
        tokio::time::resume();
    });
    second.unwrap();
    (server, host, started)
}

#[tokio::test]
async fn request_delay_spaces_requests() {
    let delay = Duration::from_secs(2);
    let (server, host, started) = send_two(delay, "lantern-delay").await;
    assert!(server.seen()[1].at - started >= delay);
    // The wait is not time spent on the network.
    assert!(host.report().network < delay);
}

#[tokio::test]
async fn the_time_limit_starts_after_the_request_delay() {
    let delay = Duration::from_secs(150);
    let (server, ..) = send_two(delay, "lantern-long-delay").await;
    assert_eq!(server.seen().len(), 2);
}

/// A server that accepts connections and never answers. The notification
/// comes with the first request's bytes.
async fn silent_server() -> (String, Arc<tokio::sync::Notify>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let reached = Arc::new(tokio::sync::Notify::new());
    let notify = Arc::clone(&reached);
    tokio::spawn(async move {
        let (connection, _) = listener.accept().await.unwrap();
        connection.readable().await.unwrap();
        notify.notify_one();
        std::future::pending::<()>().await;
        drop(connection);
    });
    (url, reached)
}

#[tokio::test]
async fn transport_failures_are_typed() {
    let host = GuestHost::new(options("lantern-transport"));
    let refused = format!("http://{}/", closed_port().await);
    let result = host.http_request(get(&refused)).await;
    assert!(matches!(result, Err(HttpError::Connect(_))), "{result:?}");
    assert_eq!(host.report().requests, 1);

    let (url, reached) = silent_server().await;
    let started = Instant::now();
    let (result, ()) = tokio::join!(host.http_request(get(&url)), async {
        reached.notified().await;
        tokio::time::pause();
    });
    assert!(matches!(result, Err(HttpError::Timeout(_))), "{result:?}");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(100) && elapsed < Duration::from_secs(102),
        "{elapsed:?}"
    );
    let report = host.report();
    assert_eq!(report.requests, 2);
    assert!(report.network >= Duration::from_secs(100));
}

#[tokio::test]
async fn a_dropped_request_is_still_counted() {
    let host = GuestHost::new(options("lantern-dropped"));
    let (url, reached) = silent_server().await;
    tokio::select! {
        result = host.http_request(get(&url)) => panic!("{result:?}"),
        () = async {
            reached.notified().await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(5)).await;
        } => {}
    }
    let report = host.report();
    assert_eq!(report.requests, 1);
    assert!(report.network >= Duration::from_secs(5), "{report:?}");
}

#[tokio::test]
async fn a_429_reports_its_retry_after() {
    let server = Server::start(|seen| match seen.uri.as_str() {
        "/limited" => respond(429, &[("retry-after", "120")], ""),
        "/absurd" => respond(429, &[("retry-after", "18446744073709551615")], ""),
        _ => respond(503, &[("retry-after", "7")], ""),
    })
    .await;
    let host = GuestHost::new(options("lantern-429"));
    host.http_request(get(&server.url("/down"))).await.unwrap();
    assert_eq!(host.report().retry_after_ms, None);
    let response = host
        .http_request(get(&server.url("/limited")))
        .await
        .unwrap();
    assert_eq!(response.status, 429);
    assert_eq!(host.report().retry_after_ms, Some(120_000));
    host.http_request(get(&server.url("/absurd")))
        .await
        .unwrap();
    assert_eq!(host.report().retry_after_ms, Some(i64::MAX));
}

#[tokio::test]
async fn a_dead_proxy_is_named() {
    let proxy = closed_port().await;
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[("MYDIA_PROXY_URL", &format!("http://user:hush@{proxy}"))]).await,
        ..options("lantern-proxy")
    });
    // A public address, so the request belongs to the proxy, which is local.
    let result = host.http_request(get("http://8.8.8.8:8080/")).await;
    assert!(matches!(result, Err(HttpError::Connect(_))), "{result:?}");
    let message = host.report().proxy_error.unwrap();
    assert!(
        message.starts_with(&format!("connection through proxy {proxy} failed: ")),
        "{message}"
    );
    assert!(!message.contains("hush"));

    // A private address goes direct.
    host.http_request(get(&server.url("/"))).await.unwrap();
    assert_eq!(host.report().proxy_error, None);
}

#[tokio::test]
async fn a_live_proxy_carries_the_request_and_can_refuse_it() {
    let proxy = Server::start(|seen| {
        if seen.uri.ends_with("/refused") {
            respond(407, &[], "")
        } else {
            respond(200, &[], "via proxy")
        }
    })
    .await;
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[("MYDIA_PROXY_URL", &proxy.base)]).await,
        ..options("lantern-live-proxy")
    });
    let response = host
        .http_request(get("http://8.8.8.8:8080/a"))
        .await
        .unwrap();
    assert_eq!(response.body, b"via proxy");
    assert_eq!(proxy.seen()[0].uri, "http://8.8.8.8:8080/a");
    assert_eq!(host.report().proxy_error, None);

    let result = host.http_request(get("http://8.8.8.8:8080/refused")).await;
    assert!(matches!(result, Err(HttpError::Other(_))), "{result:?}");
    let message = host.report().proxy_error.unwrap();
    assert!(message.ends_with(" requires authentication"), "{message}");
}

/// Caches the clearance a `FlareSolverr` would have earned on `url` just now.
fn cleared(url: &str) {
    let cookie = SolvedCookie {
        name: "cf_clearance".to_owned(),
        value: "earned".to_owned(),
        domain: Url::parse(url).unwrap().host_str().unwrap().to_owned(),
        expires: None,
    };
    let now = chrono::Utc::now().timestamp();
    clearance_put(url, &[cookie], Some("Chrome/Solver"), now);
    // One the cache dropped or takes for expired would prove nothing.
    let kept = clearance_lookup(url, now).unwrap();
    let earned = ("cf_clearance".to_owned(), "earned".to_owned());
    assert_eq!(kept.cookies, [earned]);
}

/// The definition's own site, but anyone on the way can read along. A public
/// address, so a local stand-in for a proxy can play the tracker.
#[tokio::test]
async fn credentials_do_not_travel_over_plain_http() {
    let proxy = Server::start(|_| respond(200, &[], "rows")).await;
    let site = "http://8.8.8.8:8080";
    let solver = flaresolverr("earned", "rendered").await;
    let net = proxied_client(&[("MYDIA_PROXY_URL", &proxy.base)]).await;
    let host = |has_login| {
        GuestHost::new(HostOptions {
            net: net.clone(),
            flaresolverr: solving(&solver),
            trusted_origins: trusting(&[site]),
            has_login,
            ..options("lantern-plain-http")
        })
    };
    let headers = [
        ("Cookie", "sid=c00kie"),
        ("X-Api-Key", "p4sskey"),
        ("Referer", "https://8.8.8.8/browse?passkey=p4sskey"),
        ("User-Agent", "Lantern/1"),
    ];
    let search = format!("{site}/search");
    cleared(&search);
    for has_login in [true, false] {
        let host = host(has_login);
        let page = host.http_request(request("GET", &search, &headers, None));
        assert_eq!(page.await.unwrap().body, b"rows");
        let seen = proxy.seen().pop().unwrap();
        for name in ["cookie", "x-api-key", "referer"] {
            assert!(seen.all(name).is_empty(), "{name}");
        }
        assert_eq!(seen.all("user-agent"), ["Lantern/1"]);
        // Without a login there was nothing to miss.
        let missed = has_login.then(|| "8.8.8.8:8080".to_owned());
        assert_eq!(host.report().insecure_site, missed);
    }

    let asked = proxy.seen().len();
    for has_login in [true, false] {
        let host = host(has_login);
        let form = request("POST", &search, &headers, Some(b"password=hunter2"));
        let result = host.http_request(form).await;
        assert!(matches!(result, Err(HttpError::Blocked(_))), "{result:?}");
        let report = host.report();
        assert_eq!(report.insecure_site.as_deref(), Some("8.8.8.8:8080"));
        assert_eq!(report.refused_site, None);
        assert_eq!(report.requests, 0);
        let empty = request("POST", &search, &headers, Some(b""));
        host.http_request(empty).await.unwrap();
    }
    assert_eq!(proxy.seen().len(), asked + 2);
}

/// A site that sends its visitors on to https is asked over http first.
#[tokio::test]
async fn a_request_over_https_clears_what_http_was_not_sent() {
    let proxy = Server::start(|_| respond(200, &[], "login")).await;
    // Loopback counts as reached safely.
    let safe = Server::start(|_| respond(200, &[], "rows")).await;
    let other = Server::start(|_| respond(200, &[], "ad")).await;
    let closed = format!("http://{}", closed_port().await);
    let site = "http://8.8.8.8:8080";
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[("MYDIA_PROXY_URL", &proxy.base)]).await,
        trusted_origins: trusting(&[site, &safe.base, &closed]),
        login_urls: vec![Url::parse(&format!("{site}/login.php")).unwrap()],
        has_login: true,
        ..options("lantern-upgrade")
    });
    // The page with the form is a login over http, whatever it was sent.
    let login = format!("{site}/login.php");
    host.http_request(get(&login)).await.unwrap();
    assert!(host.report().insecure_site.is_some());
    host.http_request(get(&other.base)).await.unwrap();
    assert!(host.report().insecure_site.is_some());
    let cookie = [("Cookie", "sid=c00kie")];
    host.http_request(request("GET", &safe.base, &cookie, None))
        .await
        .unwrap();
    assert_eq!(host.report().insecure_site, None);

    // It was sent them, even if nothing comes back.
    host.http_request(get(&login)).await.unwrap();
    assert!(host.report().insecure_site.is_some());
    host.http_request(get(&closed)).await.unwrap_err();
    assert_eq!(host.report().insecure_site, None);
    assert_eq!(safe.seen()[0].all("cookie"), ["sid=c00kie"]);
}

/// Its credentials are in the address.
#[tokio::test]
async fn a_get_login_is_not_asked_for_over_plain_http() {
    let proxy = Server::start(|_| respond(200, &[], "rows")).await;
    let site = "http://8.8.8.8:8080";
    let login = Url::parse(&format!("{site}/login")).unwrap();
    // When the login shares its page with a search, either could be one.
    for (login_urls, asked) in [(vec![login], 1), (Vec::new(), 0)] {
        let host = GuestHost::new(HostOptions {
            net: proxied_client(&[("MYDIA_PROXY_URL", &proxy.base)]).await,
            trusted_origins: trusting(&[site]),
            login_urls,
            login_by_get: true,
            has_login: true,
            ..options("lantern-plain-get-login")
        });
        let before = proxy.seen().len();
        let _ = host.http_request(get(&format!("{site}/search"))).await;
        let result = host
            .http_request(get(&format!("{site}/login?key=p4sskey")))
            .await;
        assert!(matches!(result, Err(HttpError::Blocked(_))), "{result:?}");
        assert_eq!(proxy.seen().len(), before + asked);
        let report = host.report();
        assert_eq!(report.insecure_site.as_deref(), Some("8.8.8.8:8080"));
    }
}

/// The clearance is a cookie too, so the page Chrome rendered has to do.
#[tokio::test]
async fn a_clearance_is_neither_used_nor_kept_over_plain_http() {
    let proxy = Server::start(|_| respond(403, &[], CHALLENGE)).await;
    let solver = flaresolverr("earned", "rendered").await;
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[("MYDIA_PROXY_URL", &proxy.base)]).await,
        flaresolverr: solving(&solver),
        ..options("lantern-plain-clearance")
    });
    let url = "http://8.8.4.4:8080/search";
    cleared(url);
    for _ in 0..2 {
        let response = host.http_request(get(url)).await.unwrap();
        assert_eq!(response.body, b"rendered");
        assert!(clearance_lookup(url, 0).is_none());
    }
    let seen = proxy.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen.iter().all(|seen| seen.all("cookie").is_empty()));
    assert!(!host.report().challenged);
}

#[tokio::test]
async fn a_request_the_vpn_cannot_carry_is_refused_before_dns() {
    let _alone = common::alone().await;
    vpn::reset();
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[
            ("MYDIA_PROXY_TARGET", "vpn"),
            ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
        ])
        .await,
        ..options("lantern-vpn")
    });
    // The name does not resolve, which would be the error if it was looked up.
    let result = host.http_request(get("http://lantern.invalid/")).await;
    assert!(matches!(result, Err(HttpError::Other(_))), "{result:?}");
    let report = host.report();
    assert_eq!(report.requests, 0);
    assert_eq!(
        report.proxy_error.as_deref(),
        Some("the outbound proxy is unavailable")
    );
}

#[tokio::test]
async fn a_request_the_vpn_carries_has_its_name_looked_up_there() {
    let _alone = common::alone().await;
    // gluetun's proxy with its resolver down, which must not send the lookup
    // to the system resolver.
    let proxy = Server::start(|_| respond(503, &[], "")).await;
    let port = Url::parse(&proxy.base).unwrap().port().unwrap();
    let authorization = "Basic bGFudGVybjpodXNo";
    let headers = vec![("proxy-authorization".to_owned(), authorization.to_owned())];
    vpn::put_state(true, headers, None);
    let host = GuestHost::new(HostOptions {
        net: proxied_client(&[
            ("MYDIA_PROXY_TARGET", "vpn"),
            ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
            ("MYDIA_VPN_PROXY_PORT", &port.to_string()),
        ])
        .await,
        policy: AddressPolicy::PublicOnly,
        ..options("lantern-vpn-dns")
    });
    let result = host.http_request(get("http://lantern.invalid/")).await;
    let Err(HttpError::Connect(message)) = &result else {
        panic!("{result:?}");
    };
    assert!(message.contains("the VPN's resolver"), "{message}");
    let seen = proxy.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        (seen[0].method.as_str(), seen[0].uri.as_str()),
        ("CONNECT", "127.0.0.1:53")
    );
    assert_eq!(seen[0].all("proxy-authorization"), [authorization]);
    assert_eq!(host.report().requests, 0);
}

#[tokio::test]
async fn the_login_form_is_noticed() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let other = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        login_urls: vec![Url::parse(&server.url("/login.php")).unwrap()],
        ..options("lantern-login")
    });
    for url in [
        other.url("/login.php"),
        server.url("/browse.php"),
        server.url("/login.php/more"),
    ] {
        host.http_request(get(&url)).await.unwrap();
        assert_eq!(host.report().login, LoginStage::NotReached, "{url}");
    }
    host.http_request(get(&server.url("/login.php?returnto=x")))
        .await
        .unwrap();
    assert_eq!(host.report().login, LoginStage::Shown);
}

#[tokio::test]
async fn a_login_url_with_a_query_needs_that_query() {
    let server = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        login_urls: vec![Url::parse(&server.url("/index.php?page=login")).unwrap()],
        ..options("lantern-login-query")
    });
    for path in ["/index.php", "/index.php?q=a", "/index.php?page=torrents"] {
        host.http_request(get(&server.url(path))).await.unwrap();
        assert_eq!(host.report().login, LoginStage::NotReached, "{path}");
    }
    let login = server.url("/index.php?returnto=x&page=login");
    host.http_request(get(&login)).await.unwrap();
    assert_eq!(host.report().login, LoginStage::Shown);
}

/// Each step is a request whose path ends in the status it is answered with:
/// `l` is a login URL, `P` a POST, `-` a request nothing answers.
#[tokio::test]
async fn a_login_is_followed_through_its_requests() {
    let server = Server::start(|seen| {
        let path = seen.uri.trim_start_matches(['/', 'a', 'l']);
        respond(path.parse().unwrap(), &[], "")
    })
    .await;
    let closed = format!("http://{}/l", closed_port().await);
    for (requests, expected) in [
        (&["l200"][..], LoginStage::NotReached),
        (&["a200", "l200"], LoginStage::Shown),
        (&["a403", "l200", "a404"], LoginStage::Shown),
        (&["a401", "l302", "a200"], LoginStage::Shown),
        (&["a200", "l200", "Pa200"], LoginStage::Answered),
        (&["a200", "l302", "Pa200"], LoginStage::Answered),
        (&["a200", "l200", "Pa403"], LoginStage::Answered),
        (&["a200", "Pl200"], LoginStage::Answered),
        (&["Pl200"], LoginStage::NotReached),
        (&["a200", "l200", "Pa302"], LoginStage::Submitted),
        (&["a200", "l200", "Pa302", "a307"], LoginStage::Submitted),
        (&["a302", "l200", "Pa302", "l200"], LoginStage::Answered),
        (&["a200", "l200", "Pa200", "a200"], LoginStage::Accepted),
        (&["a200", "l200", "Pa304", "a200"], LoginStage::Accepted),
        (
            &["a200", "l200", "Pa302", "a200", "a200"],
            LoginStage::Accepted,
        ),
        (
            &["a200", "l200", "Pa200", "a429", "l200"],
            LoginStage::Accepted,
        ),
        (&["a200", "l200", "Pa302", "a503"], LoginStage::Broken),
        (&["a429", "Pl200"], LoginStage::Broken),
        (&["a200", "l200", "Pa403", "a200"], LoginStage::Broken),
        (&["a503", "a200", "l200"], LoginStage::Shown),
        (&["a429", "l200", "a200"], LoginStage::Broken),
        (&["a500", "l200"], LoginStage::Broken),
        (&["a200", "l403"], LoginStage::Broken),
        (&["a200", "-"], LoginStage::Broken),
        (&["a200", "l302", "a503"], LoginStage::Broken),
        (&["a200", "l200", "-"], LoginStage::Broken),
        (&["a200", "l200", "Pa503"], LoginStage::Broken),
    ] {
        let login = |status| Url::parse(&server.url(&format!("/l{status}"))).unwrap();
        let host = GuestHost::new(HostOptions {
            login_urls: vec![
                login(200),
                login(302),
                login(403),
                Url::parse(&closed).unwrap(),
            ],
            ..options("lantern-login-stages")
        });
        for step in requests {
            let method = if step.starts_with('P') { "POST" } else { "GET" };
            let url = match step.trim_start_matches('P') {
                "-" => closed.clone(),
                path => server.url(&format!("/{path}")),
            };
            let _ = host.http_request(request(method, &url, &[], None)).await;
        }
        assert_eq!(host.report().login, expected, "{requests:?}");
    }
}

/// With a `get` login the request for the login URL is the login, and the guest
/// goes back to the search whatever it is answered.
#[tokio::test]
async fn a_get_login_is_followed_through_its_requests() {
    let server = Server::start(|seen| {
        let path = seen.uri.trim_start_matches(['/', 'a', 'l']);
        respond(path.parse().unwrap(), &[], "")
    })
    .await;
    for (requests, expected) in [
        (&["l200"][..], LoginStage::NotReached),
        (&["a200", "a200"], LoginStage::NotReached),
        (&["a302", "l200"], LoginStage::Answered),
        (&["a401", "l401"], LoginStage::Answered),
        (&["a200", "l302"], LoginStage::Answered),
        (&["a200", "l302", "a200"], LoginStage::Accepted),
        (&["a200", "l200", "a200"], LoginStage::Accepted),
        (&["a200", "l503"], LoginStage::Broken),
        (&["a200", "l429"], LoginStage::Broken),
        (&["a503", "l200"], LoginStage::Broken),
        (&["a200", "l403", "a200"], LoginStage::Broken),
    ] {
        let login = |status| Url::parse(&server.url(&format!("/l{status}"))).unwrap();
        let host = GuestHost::new(HostOptions {
            login_urls: [200, 302, 401, 403, 429, 503].map(login).to_vec(),
            login_by_get: true,
            ..options("lantern-get-login-stages")
        });
        for path in requests {
            let url = server.url(&format!("/{path}"));
            host.http_request(get(&url)).await.unwrap();
        }
        assert_eq!(host.report().login, expected, "{requests:?}");
    }
}

/// A tracker behind Cloudflare: only the clearance cookie gets past it.
async fn guarded_tracker() -> Server {
    Server::start(|seen| {
        let cookies = seen.all("cookie").join("; ");
        if cookies.contains("cf_clearance=earned") {
            respond(200, &[], "rows")
        } else {
            respond(403, &[], CHALLENGE)
        }
    })
    .await
}

/// A `FlareSolverr` whose Chrome earns `cookie` and renders `page`.
async fn flaresolverr(cookie: &'static str, page: &'static str) -> Server {
    flaresolverr_ending_at(cookie, page, Value::clone).await
}

/// As [`flaresolverr`], with the address its Chrome ended on, given the one it
/// was asked for.
async fn flaresolverr_ending_at(
    cookie: &'static str,
    page: &'static str,
    end: impl Fn(&Value) -> Value + Send + Sync + 'static,
) -> Server {
    Server::start(move |seen| {
        let asked: Value = serde_json::from_slice(&seen.body).unwrap();
        let reply = json!({
            "status": "ok",
            "solution": {
                "url": end(&asked["url"]),
                "status": 200,
                "response": page,
                "headers": {"Content-Type": "text/html", "Content-Encoding": "gzip"},
                "cookies": [{"name": "cf_clearance", "value": cookie, "domain": "127.0.0.1"}],
                "userAgent": "Chrome/Solver",
            }
        });
        respond(
            200,
            &[("content-type", "application/json")],
            reply.to_string(),
        )
    })
    .await
}

fn solving(solver: &Server) -> FlareSolverrOptions {
    FlareSolverrOptions {
        definition_enabled: true,
        settings: FlareSolverrSettings {
            enabled: true,
            url: Some(solver.base.clone()),
            ..FlareSolverrSettings::default()
        },
    }
}

#[tokio::test]
async fn flaresolverr_solves_a_challenge_when_enabled() {
    let tracker = guarded_tracker().await;
    let solver = flaresolverr("earned", "rendered").await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        trusted_origins: trusting(&[&tracker.base]),
        ..options("lantern-solve")
    });
    let url = tracker.url("/search");
    let form = request(
        "POST",
        &url,
        &[("Cookie", "session=mine"), ("User-Agent", "Lantern/1")],
        Some(b"q=lantern"),
    );
    let response = host.http_request(form).await.unwrap();
    assert_eq!(
        (response.status, response.body.as_slice()),
        (200, &b"rows"[..])
    );

    let asked: Value = serde_json::from_slice(&solver.seen()[0].body).unwrap();
    assert_eq!(asked["cmd"], "request.post");
    assert_eq!(asked["url"], url);
    assert_eq!(asked["postData"], "q=lantern");
    assert_eq!(asked["cookies"], Value::Null);
    let seen = tracker.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].all("cookie"), ["session=mine; cf_clearance=earned"]);
    assert_eq!(seen[1].all("user-agent"), ["Chrome/Solver"]);
    assert_eq!(&seen[1].body[..], b"q=lantern");
    let report = host.report();
    assert!(!report.challenged);
    // The tracker's two and the one FlareSolverr made.
    assert_eq!(report.requests, 3);

    // The cached clearance rides the next request.
    host.http_request(get(&url)).await.unwrap();
    assert_eq!(tracker.seen().len(), 3);
    assert_eq!(solver.seen().len(), 1);

    // Off for the definition: no clearance, no solve, the page as it came.
    let mut off = solving(&solver);
    off.definition_enabled = false;
    let host = GuestHost::new(HostOptions {
        flaresolverr: off,
        ..options("lantern-solve")
    });
    let response = host.http_request(get(&url)).await.unwrap();
    assert_eq!(response.status, 403);
    assert_eq!(response.body, CHALLENGE.as_bytes());
    assert!(host.report().challenged);
    assert_eq!(solver.seen().len(), 1);
}

#[tokio::test]
async fn the_rendered_page_stands_in_when_the_clearance_does_not_carry_over() {
    let tracker = guarded_tracker().await;
    let solver = flaresolverr("useless", "rendered").await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        ..options("lantern-rendered")
    });
    let url = tracker.url("/search");
    let response = host.http_request(get(&url)).await.unwrap();
    assert_eq!(
        (response.status, response.body.as_slice()),
        (200, &b"rendered"[..])
    );
    assert_eq!(header(&response, "content-type"), ["text/html"]);
    assert!(header(&response, "content-encoding").is_empty());
    assert_eq!(tracker.seen().len(), 2);
    assert_eq!(solver.seen().len(), 1);
    assert!(clearance_lookup(&url, 0).is_none());
    assert!(!host.report().challenged);
}

#[tokio::test]
async fn a_page_flaresolverr_was_redirected_to_is_checked_like_a_request() {
    // Link-local stands for the operator's network: the tracker is on
    // loopback, which the policy has to allow here.
    let router = json!("http://169.254.169.254/latest/meta-data");
    // With a clearance that does not carry over the page itself would be the
    // answer, with one that does it would be cached.
    for (case, (cookie, end)) in [
        ("useless", router.clone()),
        ("earned", router),
        ("earned", json!("http://2852039166/")),
        ("earned", json!("chrome-error://chromewebdata/")),
        ("earned", json!(null)),
    ]
    .into_iter()
    .enumerate()
    {
        let tracker = guarded_tracker().await;
        let answer = end.clone();
        let solver = flaresolverr_ending_at(cookie, "router admin", move |_| answer.clone()).await;
        let host = GuestHost::new(HostOptions {
            flaresolverr: solving(&solver),
            ..options(&format!("lantern-redirected-{case}"))
        });
        let url = tracker.url("/search");
        let result = host.http_request(get(&url)).await;
        assert!(
            matches!(result, Err(HttpError::Blocked(_))),
            "{end}: {result:?}"
        );
        assert_eq!(solver.seen().len(), 1);
        assert_eq!(tracker.seen().len(), 1, "{end}");
        assert!(clearance_lookup(&url, 0).is_none(), "{end}");
        assert!(host.report().challenged, "{end}");
    }
}

#[tokio::test]
async fn a_challenge_that_cannot_be_solved_is_reported() {
    let tracker = guarded_tracker().await;
    let solver = Server::start(|_| {
        let message = "Error: net::ERR_FAILED at https://lantern.test/rss?passkey=hush";
        respond(
            500,
            &[],
            json!({"status": "error", "message": message}).to_string(),
        )
    })
    .await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        ..options("lantern-unsolved")
    });
    let url = tracker.url("/search");
    // FlareSolverr has no way to make a PUT.
    let response = host
        .http_request(request("PUT", &url, &[], None))
        .await
        .unwrap();
    assert_eq!(response.status, 403);
    assert!(solver.seen().is_empty());
    assert!(host.report().challenged);

    let result = host.http_request(get(&url)).await;
    let Err(HttpError::Other(message)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(
        message,
        "FlareSolverr: Error: net::ERR_FAILED at [redacted]"
    );
    assert!(host.report().challenged);
}

/// `FlareSolverr` fetches the page all the same when the search runs out of time
/// first. One that is still busy with others, or not there, fetches nothing.
#[tokio::test]
async fn a_solve_cut_off_is_counted_once_flaresolverr_has_it() {
    let tracker = guarded_tracker().await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (accepted, mut solves) = tokio::sync::watch::channel(0);
    tokio::spawn(async move {
        let mut open = Vec::new();
        loop {
            let (connection, _) = listener.accept().await.unwrap();
            connection.readable().await.unwrap();
            open.push(connection);
            accepted.send_modify(|count| *count += 1);
        }
    });
    let host = |id: &str, url: &str| {
        let settings = FlareSolverrSettings {
            enabled: true,
            url: Some(url.to_owned()),
            // The limit is process-wide, and no other test uses this one.
            max_concurrent: 2,
            ..FlareSolverrSettings::default()
        };
        GuestHost::new(HostOptions {
            flaresolverr: FlareSolverrOptions {
                definition_enabled: true,
                settings,
            },
            ..options(id)
        })
    };
    let hosts = ["a", "b", "c"].map(|id| host(&format!("lantern-cut-off-{id}"), &base));
    let url = tracker.url("/search");
    let searches = hosts.each_ref().map(|host| {
        let (host, req) = (Arc::clone(host), get(&url));
        tokio::spawn(async move { host.http_request(req).await })
    });
    solves.wait_for(|count| *count == 2).await.unwrap();
    let challenged = || hosts.iter().filter(|host| host.report().challenged).count();
    while challenged() < 3 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    for search in &searches {
        search.abort();
    }
    for search in searches {
        assert!(search.await.unwrap_err().is_cancelled());
    }
    let mut counts = hosts.map(|host| host.report().requests);
    counts.sort_unstable();
    assert_eq!(counts, [1, 2, 2]);

    let gone = host(
        "lantern-no-solver",
        &format!("http://{}", closed_port().await),
    );
    gone.http_request(get(&url)).await.unwrap_err();
    assert_eq!(gone.report().requests, 1);
}

#[tokio::test]
async fn nothing_secret_is_logged() {
    let tracker = Server::start(|_| respond(200, &[("set-cookie", "s=fresh-cookie")], "ok")).await;
    let guarded = guarded_tracker().await;
    let solver = Server::start(|_| {
        let message = "Error: net::ERR_FAILED at https://lantern.test/rss?passkey=p4sskey";
        respond(
            500,
            &[],
            json!({"status": "error", "message": message}).to_string(),
        )
    })
    .await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        trusted_origins: trusting(&[&tracker.base, &guarded.base]),
        ..options("lantern-logs")
    });
    let refused = format!("http://{}/p4sskey", closed_port().await);
    let headers = [("Cookie", "session=c00kie")];
    let ((), logs) = capture_logs(async {
        let url = tracker.url("/p4sskey/login?passkey=p4sskey");
        let login = request("POST", &url, &headers, Some(b"password=hunter2"));
        host.http_request(login).await.unwrap();
        for url in [guarded.url("/p4sskey"), refused] {
            host.http_request(request("GET", &url, &headers, None))
                .await
                .unwrap_err();
        }
        host.log(
            LogLevel::Error,
            "Downloading failed (https://user:hunter2@lantern.test/dl?passkey=p4sskey)",
        );
    })
    .await;
    for secret in ["p4sskey", "c00kie", "hunter2", "fresh-cookie"] {
        assert!(!logs.contains(secret), "{secret} in {logs}");
    }
    assert!(
        logs.contains("method=\"POST\" host=\"127.0.0.1\" status=200"),
        "{logs}"
    );
    assert!(logs.contains("Downloading failed [redacted]"), "{logs}");
    assert!(!logs.contains("ERROR"), "guest lines go out at debug");
}

#[tokio::test]
async fn guest_log_lines_lose_every_form_of_a_url() {
    let host = GuestHost::new(options("lantern-redaction"));
    let mut wrong = Vec::new();
    for (message, kept) in [
        (
            "Fetching https://h.test/p4sskey?key=p4sskey now",
            "Fetching [redacted] now",
        ),
        // An unescaped @ in the password.
        ("At https://u:p@p4sskey@h.test/x", "At [redacted]"),
        ("At HTTPS://h.test?p4sskey", "At [redacted]"),
        ("At //h.test/p4sskey", "At [redacted]"),
        (
            "Magnet magnet:?xt=urn:btih:abc&tr=https%3A%2F%2Fh.test%2Fp4sskey%2Fannounce",
            "Magnet [redacted]",
        ),
        (
            "Tracker https%3A%2F%2Fh.test%2Fp4sskey",
            "Tracker [redacted]",
        ),
        (
            r#"Reply {"link":"https:\/\/h.test\/p4sskey"} parsed"#,
            "Reply [redacted] parsed",
        ),
        (
            r"Reply https:\u002F\u002Fh.test\u002Fp4sskey",
            "Reply [redacted]",
        ),
        ("Link /dl.php?passkey=p4sskey", "Link [redacted]"),
        ("Link dl.php?p4sskey", "Link [redacted]"),
        ("Link dl/p4sskey", "Link [redacted]"),
        // A raw space splits the URL in two.
        (
            "Search https://h.test/?q=lantern festival&passkey=p4sskey",
            "Search [redacted] [redacted]",
        ),
        ("One  /p4sskey  two", "One  [redacted]  two"),
        (
            "Found 12 rows on lantern.test:8080, 3 skipped (no title).",
            "Found 12 rows on lantern.test:8080, 3 skipped (no title).",
        ),
    ] {
        let ((), logs) = capture_logs(async { host.log(LogLevel::Info, message) }).await;
        if logs.contains("p4sskey") || !logs.contains(&format!("guest: {kept} definition=")) {
            wrong.push(logs);
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.concat());
}

/// Another port is another site here, as it is for a tracker behind a proxy.
#[tokio::test]
async fn credentials_stay_on_the_definitions_own_sites() {
    const SECRETS: [&str; 6] = [
        "cookie",
        "authorization",
        "proxy-authorization",
        "x-api-key",
        "referer",
        "range",
    ];
    const PLAIN: [&str; 5] = [
        "user-agent",
        "accept",
        "accept-language",
        "accept-encoding",
        "content-type",
    ];
    let own = Server::start(|_| respond(200, &[], "ok")).await;
    let other = Server::start(|_| respond(200, &[], "ok")).await;
    let host = GuestHost::new(HostOptions {
        trusted_origins: trusting(&[&own.base]),
        ..options("lantern-sites")
    });
    let names: Vec<_> = SECRETS
        .iter()
        .chain(&PLAIN)
        .map(|name| name.to_ascii_uppercase())
        .collect();
    let headers: Vec<_> = names.iter().map(|name| (name.as_str(), "s3cret")).collect();
    let ((), logs) = capture_logs(async {
        for server in [&own, &other] {
            let url = server.url("/dl?passkey=p4sskey");
            let answer = host.http_request(request("GET", &url, &headers, None));
            assert_eq!(answer.await.unwrap().status, 200);
        }
    })
    .await;
    let (own_seen, other_seen) = (own.seen(), other.seen());
    for name in SECRETS {
        assert_eq!(own_seen[0].all(name), ["s3cret"], "{name}");
        assert!(other_seen[0].all(name).is_empty(), "{name}");
    }
    for name in PLAIN {
        assert_eq!(own_seen[0].all(name), ["s3cret"], "{name}");
        assert_eq!(other_seen[0].all(name), ["s3cret"], "{name}");
    }
    let origin = other.base.trim_start_matches("http://");
    let line = logs.lines().find(|line| line.contains("withheld")).unwrap();
    assert!(line.contains("DEBUG") && line.contains(origin), "{line}");
    assert_eq!(logs.matches("withheld").count(), 1, "{logs}");
    assert!(
        !logs.contains("s3cret") && !logs.contains("p4sskey"),
        "{logs}"
    );
}

#[tokio::test]
async fn a_body_for_another_site_is_not_sent() {
    let other = Server::start(|_| respond(200, &[], "ok")).await;
    let solver = flaresolverr("earned", "rendered").await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        ..options("lantern-body")
    });
    for method in ["POST", "PUT", "GET"] {
        let url = other.url("/taken?passkey=p4sskey");
        let req = request(method, &url, &[], Some(b"password=hunter2"));
        let result = host.http_request(req).await;
        let Err(HttpError::Blocked(text)) = result else {
            panic!("{method}: {result:?}");
        };
        assert!(!text.contains("127.0.0.1"), "{text}");
        // The host alone, without what else the URL holds.
        let site = other.base.trim_start_matches("http://");
        assert_eq!(host.report().refused_site.as_deref(), Some(site));
    }
    assert_eq!(host.report().requests, 0);
    assert!(other.seen().is_empty() && solver.seen().is_empty());

    // An address refused later is what stopped the call then, whichever check
    // refuses it.
    for refused in ["http://169.254.169.254/", "ftp://lantern.invalid/"] {
        let form = request("POST", &other.url("/"), &[], Some(b"password=hunter2"));
        host.http_request(form).await.unwrap_err();
        assert!(host.report().refused_site.is_some());
        let result = host.http_request(request("GET", refused, &[], None)).await;
        assert!(matches!(result, Err(HttpError::Blocked(_))), "{result:?}");
        assert_eq!(host.report().refused_site, None, "{refused}");
    }

    // Without one there is nothing to keep, and the length is still needed.
    let empty = request("POST", &other.url("/"), &[], Some(b""));
    host.http_request(empty).await.unwrap();
    assert_eq!(other.seen()[0].all("content-length"), ["0"]);
}

/// The clearance was earned from the other site, and the repeat after the
/// solve is filtered like the first try.
#[tokio::test]
async fn another_sites_clearance_is_all_it_gets() {
    let other = guarded_tracker().await;
    let solver = flaresolverr("earned", "rendered").await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        ..options("lantern-other-clearance")
    });
    let headers = [("Cookie", "sid=abc123"), ("X-Api-Key", "abc123")];
    let req = request("GET", &other.url("/dl"), &headers, None);
    assert_eq!(host.http_request(req).await.unwrap().body, b"rows");
    let seen = other.seen();
    assert_eq!(seen.len(), 2);
    assert!(seen[0].all("cookie").is_empty());
    assert_eq!(seen[1].all("cookie"), ["cf_clearance=earned"]);
    assert!(seen.iter().all(|seen| seen.all("x-api-key").is_empty()));
    let asked = String::from_utf8(solver.seen()[0].body.to_vec()).unwrap();
    assert!(!asked.contains("abc123"), "{asked}");
}

/// Clearances are kept by host name, so a site under another name never gets
/// the tracker's.
#[tokio::test]
async fn the_trackers_clearance_stays_with_it() {
    let tracker = guarded_tracker().await;
    let solver = flaresolverr("earned", "rendered").await;
    let host = GuestHost::new(HostOptions {
        flaresolverr: solving(&solver),
        trusted_origins: trusting(&[&tracker.base]),
        ..options("lantern-own-clearance")
    });
    host.http_request(get(&tracker.url("/dl"))).await.unwrap();
    assert!(clearance_lookup(&tracker.base, chrono::Utc::now().timestamp()).is_some());

    let (seen, heard) = tokio::sync::oneshot::channel();
    let listener = TcpListener::bind("localhost:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Some(seen)));
    let router = Router::new().fallback(move |req: Request| {
        let seen = seen.lock().unwrap().take().unwrap();
        seen.send(req.headers().clone()).unwrap();
        async { "ok" }
    });
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    // As the guest would after a redirect, with the cookies the tracker set.
    let headers = [("Cookie", "cf_clearance=earned")];
    let url = format!("http://localhost:{port}/file");
    host.http_request(request("GET", &url, &headers, None))
        .await
        .unwrap();
    assert!(heard.await.unwrap().get("cookie").is_none());
}
