//! Upstream clients: URLs, headers, timeouts and retries as the Elixir
//! clients, Req 0.7.5 and Finch 0.25.0 configure them.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use crate::support;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use mydia_relay::config::Config;
use mydia_relay::upstream::{
    CONNECT_TIMEOUT, MAX_RETRIES, REQ_RECEIVE_TIMEOUT, REQ_USER_AGENT, UpstreamError, Upstreams,
    backoff_ms, parse_retry_after,
};
use support::{TestRelay, UpstreamStub};

fn q(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn config(vars: &[(&str, &str)]) -> Config {
    let map: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Config::from_env(|n| map.get(n).cloned()).unwrap()
}

fn zero(up: Upstreams) -> Upstreams {
    up.with_retry_unit(Duration::ZERO)
}

#[tokio::test]
async fn override_urls_are_used() {
    let relay = TestRelay::new().await;
    relay.upstream.on("GET", "/movie/1?a=b", 200, "{}");
    let reply = relay
        .state
        .upstreams
        .tmdb
        .get("/movie/1", &q(&[("a", "b")]), HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(reply.status, 200);
    let reqs = relay.upstream.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].path_and_query, "/movie/1?a=b");
}

#[tokio::test]
async fn default_urls_are_production() {
    let c = config(&[("MYDIA_RELAY_ENV", "test")]);
    let up = Upstreams::new(&c.upstream);
    assert_eq!(up.tmdb.base_url(), "https://api.themoviedb.org/3");
    assert_eq!(up.tvdb.base_url(), "https://api4.thetvdb.com/v4");
    assert_eq!(up.musicbrainz.base_url(), "https://musicbrainz.org/ws/2");
    assert_eq!(up.coverart.base_url(), "https://coverartarchive.org");
    assert_eq!(up.openlibrary.base_url(), "https://openlibrary.org");
    assert_eq!(up.subdl_api.base_url(), "https://api.subdl.com");
    assert_eq!(up.subdl_dl.base_url(), "https://dl.subdl.com");
    assert_eq!(
        up.github.base_url(),
        "https://api.github.com/repos/getmydia/mydia/releases"
    );
}

#[tokio::test]
async fn retries_match_req_defaults() {
    // tmdb: Req's default :safe_transient, 3 retries (4 attempts in all).
    let relay = TestRelay::new().await;
    let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n2 = n.clone();
    relay.upstream.on_fn("GET", "/flaky", move |_| {
        if n2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            (503, vec![], "no".into())
        } else {
            (200, vec![], "ok".into())
        }
    });
    let reply = relay
        .state
        .upstreams
        .tmdb
        .get("/flaky", &[], HeaderMap::new())
        .await
        .unwrap();
    assert_eq!((reply.status, reply.body.as_ref()), (200, &b"ok"[..]));
    assert_eq!(relay.upstream.requests().len(), 2);

    // Always failing: 1 + 3 retries, then the last response is returned.
    relay.upstream.on("GET", "/down", 500, "boom");
    let reply = relay
        .state
        .upstreams
        .tmdb
        .get("/down", &[], HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(reply.status, 500);
    let downs = relay
        .upstream
        .requests()
        .iter()
        .filter(|r| r.path_and_query == "/down")
        .count();
    assert_eq!(downs, 4);

    // 404 is not transient.
    relay
        .state
        .upstreams
        .tmdb
        .get("/nope", &[], HeaderMap::new())
        .await
        .unwrap();
    assert_eq!(
        relay
            .upstream
            .requests()
            .iter()
            .filter(|r| r.path_and_query == "/nope")
            .count(),
        1
    );

    // POST is never retried.
    relay.upstream.on("POST", "/login", 503, "x");
    let reply = relay
        .state
        .upstreams
        .tvdb
        .post_json(
            "/login",
            &serde_json::json!({"apikey": "k"}),
            HeaderMap::new(),
        )
        .await
        .unwrap();
    assert_eq!(reply.status, 503);
    let posts: Vec<_> = relay
        .upstream
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST")
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].body.as_ref(), br#"{"apikey":"k"}"#);
}

#[tokio::test]
async fn subdl_and_github_do_not_retry() {
    let relay = TestRelay::new().await;
    relay.upstream.on("GET", "/s", 503, "x");
    for up in [
        &relay.state.upstreams.subdl_api,
        &relay.state.upstreams.github,
    ] {
        let r = up.get("/s", &[], HeaderMap::new()).await.unwrap();
        assert_eq!(r.status, 503);
    }
    assert_eq!(relay.upstream.requests().len(), 2);
}

#[tokio::test]
async fn retry_after_is_honoured_for_429_and_503() {
    let stub = UpstreamStub::start().await;
    stub.on_fn("GET", "/r", |_| {
        (429, vec![("retry-after".into(), "1".into())], "".into())
    });
    let c = config(&[
        ("MYDIA_RELAY_ENV", "test"),
        ("RELAY_UPSTREAM_TMDB_URL", &stub.url()),
    ]);
    // Unit of 100 ms: retry-after "1" sleeps 100 ms each, three times.
    let up = Upstreams::new(&c.upstream).with_retry_unit(Duration::from_millis(100));
    let start = Instant::now();
    let r = up.tmdb.get("/r", &[], HeaderMap::new()).await.unwrap();
    assert_eq!(r.status, 429);
    assert!(start.elapsed() >= Duration::from_millis(300));
    assert_eq!(stub.requests().len(), 4);
}

#[tokio::test]
async fn connection_refused_is_retried_then_reported() {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let c = config(&[
        ("MYDIA_RELAY_ENV", "test"),
        (
            "RELAY_UPSTREAM_TMDB_URL",
            &format!("http://127.0.0.1:{port}"),
        ),
    ]);
    let up = zero(Upstreams::new(&c.upstream));
    let err = up.tmdb.get("/x", &[], HeaderMap::new()).await.unwrap_err();
    assert!(matches!(err, UpstreamError::Connection(_)), "{err:?}");
}

#[tokio::test]
async fn user_agent_and_headers_per_client() {
    let relay = TestRelay::new().await;
    let u = &relay.state.upstreams;
    for up in [
        &u.tmdb,
        &u.musicbrainz,
        &u.coverart,
        &u.openlibrary,
        &u.subdl_api,
        &u.github,
    ] {
        up.get("/h", &[], HeaderMap::new()).await.ok();
    }
    let reqs = relay.upstream.requests();
    let ua = |i: usize| reqs[i].headers["user-agent"].to_str().unwrap().to_owned();
    assert_eq!(ua(0), "req/0.7.5");
    assert_eq!(reqs[0].headers["accept"], "application/json");
    assert_eq!(reqs[0].headers["content-type"], "application/json");
    assert_eq!(
        ua(1),
        "MetadataRelay/1.0 ( https://github.com/mydia-org/mydia )"
    );
    assert_eq!(reqs[1].headers["accept"], "application/json");
    assert_eq!(
        ua(2),
        "MetadataRelay/1.0 ( https://github.com/mydia-org/mydia )"
    );
    assert_eq!(
        ua(3),
        "MetadataRelay/1.0 (https://github.com/my-org/metadata-relay)"
    );
    assert!(ua(4).starts_with("metadata-relay v"));
    assert_eq!(ua(5), "req/0.7.5");
    assert_eq!(reqs[5].headers["accept"], "application/vnd.github+json");
}

#[tokio::test]
async fn caller_headers_override_defaults() {
    let relay = TestRelay::new().await;
    let mut h = HeaderMap::new();
    h.insert("authorization", "Bearer t".parse().unwrap());
    relay
        .state
        .upstreams
        .tvdb
        .get("/series/1", &[], h)
        .await
        .unwrap();
    assert_eq!(
        relay.upstream.requests()[0].headers["authorization"],
        "Bearer t"
    );
}

#[tokio::test]
async fn unregistered_stub_route_is_404_and_recorded() {
    let relay = TestRelay::new().await;
    let r = relay
        .state
        .upstreams
        .tmdb
        .get("/zz", &[], HeaderMap::new())
        .await
        .unwrap();
    assert_eq!((r.status, r.body.as_ref()), (404, &b"stub: no route"[..]));
    assert_eq!(relay.upstream.requests().len(), 1);
}

#[tokio::test]
async fn test_relay_serves_404_fallback() {
    let relay = TestRelay::new().await;
    let r = relay.get("/anything").await;
    assert_eq!(r.status, 404);
    assert!(relay.dir.path().join("relay.db").exists());
}

#[test]
fn req_and_finch_defaults_at_the_pin() {
    // req 0.7.5 steps.ex:298 and req.ex:445, steps.ex:1830; finch 0.25.0
    // finch.ex:16 (Req's default pool sets no connect timeout of its own).
    assert_eq!(REQ_USER_AGENT, "req/0.7.5");
    assert_eq!(REQ_RECEIVE_TIMEOUT, Duration::from_secs(15));
    assert_eq!(MAX_RETRIES, 3);
    assert_eq!(CONNECT_TIMEOUT, Duration::from_secs(5));
}

#[test]
fn backoff_is_exponential_with_up_to_ten_percent_jitter() {
    // steps.ex:1880: trunc(2^n * 1000 * (1 - 0.1 * :rand.uniform())).
    assert_eq!(backoff_ms(0, 0.0), 1000.0);
    assert_eq!(backoff_ms(0, 0.5), 950.0);
    assert_eq!(backoff_ms(1, 0.25), 1950.0);
    assert_eq!(backoff_ms(2, 0.999_9), 3600.0);
    assert_eq!(backoff_ms(3, 0.333), 7733.0);
}

#[test]
fn retry_after_is_read_as_req_reads_it() {
    // response.ex:241-268: one header, a non-negative integer or a future
    // HTTP date; anything else leaves the backoff in charge.
    let h = |values: &[&str]| {
        let mut map = HeaderMap::new();
        for v in values {
            map.append("retry-after", v.parse().unwrap());
        }
        map
    };
    assert_eq!(parse_retry_after(&h(&["5"])), Some(5.0));
    assert_eq!(parse_retry_after(&h(&["0"])), Some(0.0));
    assert_eq!(parse_retry_after(&h(&["+2"])), Some(2.0));
    assert_eq!(parse_retry_after(&h(&["-1"])), None);
    assert_eq!(
        parse_retry_after(&h(&["Wed, 21 Oct 2015 07:28:00 GMT"])),
        None
    );
    let soon = (chrono::Utc::now() + chrono::Duration::seconds(30)).to_rfc2822();
    let secs = parse_retry_after(&h(&[&soon])).unwrap();
    assert!((28.0..=30.0).contains(&secs), "{secs}");
    assert_eq!(parse_retry_after(&h(&[])), None);
    assert_eq!(parse_retry_after(&h(&["1", "2"])), None);
    assert_eq!(parse_retry_after(&h(&["soon"])), None);
}

#[tokio::test]
async fn a_retry_after_over_10_seconds_answers_at_once() {
    let stub = UpstreamStub::start().await;
    stub.on_fn("GET", "/r", |_| {
        (
            503,
            vec![("retry-after".into(), "11".into())],
            "busy".into(),
        )
    });
    stub.on_fn("GET", "/ten", |_| {
        (429, vec![("retry-after".into(), "10".into())], "".into())
    });
    let c = config(&[
        ("MYDIA_RELAY_ENV", "test"),
        ("RELAY_UPSTREAM_TMDB_URL", &stub.url()),
    ]);
    // Real seconds: a wait would show.
    let up = Upstreams::new(&c.upstream);
    let start = Instant::now();
    let r = up.tmdb.get("/r", &[], HeaderMap::new()).await.unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(r.status, 503);
    assert_eq!(r.body.as_ref(), b"busy");
    assert_eq!(stub.requests().len(), 1);
    // Ten seconds is still waited for (here on a 1 ms unit).
    let up = Upstreams::new(&c.upstream).with_retry_unit(Duration::from_millis(1));
    let r = up.tmdb.get("/ten", &[], HeaderMap::new()).await.unwrap();
    assert_eq!(r.status, 429);
    assert_eq!(stub.requests().len(), 1 + 4);
}

#[tokio::test]
async fn a_negative_retry_after_falls_back_to_the_backoff() {
    let stub = UpstreamStub::start().await;
    stub.on_fn("GET", "/r", |_| {
        (503, vec![("retry-after".into(), "-1".into())], "".into())
    });
    let c = config(&[
        ("MYDIA_RELAY_ENV", "test"),
        ("RELAY_UPSTREAM_TMDB_URL", &stub.url()),
    ]);
    // Unit of 10 ms: the backoff sleeps at least 9 + 18 + 36 ms.
    let up = Upstreams::new(&c.upstream).with_retry_unit(Duration::from_millis(10));
    let start = Instant::now();
    let r = up.tmdb.get("/r", &[], HeaderMap::new()).await.unwrap();
    assert_eq!(r.status, 503);
    assert!(
        start.elapsed() >= Duration::from_millis(63),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(stub.requests().len(), 4);
}

#[tokio::test]
async fn no_accept_encoding_is_sent() {
    // Req 0.7 only asks for compression with `compressed: true`
    // (steps.ex:384-392), which no relay client sets.
    let relay = TestRelay::new().await;
    let u = &relay.state.upstreams;
    for up in [
        &u.tmdb,
        &u.musicbrainz,
        &u.openlibrary,
        &u.subdl_api,
        &u.github,
    ] {
        up.get("/h", &[], HeaderMap::new()).await.ok();
    }
    for r in relay.upstream.requests() {
        assert!(
            r.headers.get("accept-encoding").is_none(),
            "{:?}",
            r.headers
        );
    }
}
