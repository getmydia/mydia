//! The HTTP skeleton (endpoint middleware, the API router's parser and 404)
//! and the operational routes: `/health`, `/stats`, `/metrics`,
//! `/client-config`, `/ip`, plus `ClientIp`, `TrustedProxy`, `RateLimiter`,
//! `Metrics`, `ClientConfig` and the job runner.
//!
//! Literal expectations for the endpoint stack (Corsica, Plug.RequestId,
//! Plug.Parsers errors, Plug.Head) come from a probe of the Elixir endpoint at
//! the pin through `Phoenix.ConnTest`; see the Task 7 report.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::Response;
use axum::routing::get;
use ipnet::IpNet;
use mydia_relay::client_config::{self, Parsed};
use mydia_relay::config::Config;
use mydia_relay::jobs::Jobs;
use mydia_relay::ops::client_ip;
use mydia_relay::ops::metrics::Metrics;
use mydia_relay::ops::rate_limit::{RateLimiter, RetryAfter};
use mydia_relay::ops::trusted_proxy::{parse_cidr, trusted};
use mydia_relay::ops::{middleware, public_cache_control};
use support::{TestRelay, TestResponse};
use tower::ServiceExt;

const CAE1_1: &str = "https://cae1-1.relay.mydia.dev";
const CAE1_2: &str = "https://cae1-2.relay.mydia.dev";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn config(vars: &[(&str, &str)]) -> Config {
    let mut map: HashMap<String, String> = HashMap::new();
    map.insert("MYDIA_RELAY_ENV".into(), "test".into());
    for (k, v) in vars {
        map.insert((*k).into(), (*v).into());
    }
    Config::from_env(|name| map.get(name).cloned()).unwrap()
}

fn default_cidrs() -> Vec<IpNet> {
    config(&[]).trusted_proxy_cidrs
}

fn ip(s: &str) -> IpAddr {
    IpAddr::from_str(s).unwrap()
}

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        h.append(
            axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    h
}

/// `ClientIp.resolve/1` on a conn from `peer` carrying `pairs`.
fn resolve(peer: &str, pairs: &[(&str, &str)]) -> String {
    client_ip::resolve(ip(peer), &headers(pairs), &default_cidrs()).to_string()
}

/// A request as if from TCP peer `peer`.
fn from_peer(peer: &str, req: Request<Body>) -> Request<Body> {
    let mut req = req;
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::new(ip(peer), 40_000)));
    req
}

fn header<'a>(resp: &'a TestResponse, name: &str) -> Option<&'a str> {
    resp.headers.get(name).map(|v| v.to_str().unwrap())
}

/// Response header names, sorted, without `content-length` (which axum adds
/// as Bandit does; Phoenix.ConnTest, which the probe used, never shows it).
fn header_names(resp: &TestResponse) -> Vec<String> {
    let mut names: Vec<String> = resp
        .headers
        .keys()
        .map(|k| k.as_str().to_owned())
        .filter(|k| k != "content-length")
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// client_ip_test.exs

#[test]
fn client_ip_test__an_untrusted_peer_a_spoofed_x_forwarded_for_is_ignored_the_real_tcp_peer_is_used_instead()
 {
    assert_eq!(
        resolve("8.8.8.8", &[("x-forwarded-for", "203.0.113.99")]),
        "8.8.8.8"
    );
}

#[test]
fn client_ip_test__an_untrusted_peer_an_attacker_rotating_x_forwarded_for_on_every_request_still_resolves_to_the_same_identity()
 {
    let ips: Vec<String> = ["1.1.1.1", "2.2.2.2", "3.3.3.3"]
        .iter()
        .map(|spoofed| resolve("8.8.8.8", &[("x-forwarded-for", spoofed)]))
        .collect();
    assert!(ips.iter().all(|ip| ip == "8.8.8.8"), "{ips:?}");
}

#[test]
fn client_ip_test__an_untrusted_peer_falls_back_to_remote_ip_when_no_header_is_present_at_all() {
    assert_eq!(resolve("8.8.8.8", &[]), "8.8.8.8");
}

#[test]
fn client_ip_test__a_trusted_proxy_peer_honours_x_forwarded_for_taking_the_rightmost_entry() {
    assert_eq!(
        resolve("10.0.0.5", &[("x-forwarded-for", "203.0.113.7, 10.0.0.5")]),
        "10.0.0.5"
    );
}

#[test]
fn client_ip_test__a_trusted_proxy_peer_a_genuine_single_entry_forwarded_value_is_honoured() {
    assert_eq!(
        resolve("127.0.0.1", &[("x-forwarded-for", "203.0.113.7")]),
        "203.0.113.7"
    );
}

#[test]
fn client_ip_test__a_trusted_proxy_peer_falls_back_to_remote_ip_when_the_header_is_present_but_blank()
 {
    assert_eq!(
        resolve("127.0.0.1", &[("x-forwarded-for", "")]),
        "127.0.0.1"
    );
}

#[test]
fn client_ip_test__cloudflare_fronts_this_relay_but_cf_connecting_ip_is_not_yet_trusted_a_caller_supplied_cf_connecting_ip_does_not_influence_resolution_trusted_peer_or_not()
 {
    assert_eq!(
        resolve("10.0.0.5", &[("cf-connecting-ip", "198.51.100.9")]),
        "10.0.0.5"
    );
    assert_eq!(
        resolve("8.8.8.8", &[("cf-connecting-ip", "198.51.100.9")]),
        "8.8.8.8"
    );
}

#[test]
fn client_ip_test__cloudflare_fronts_this_relay_but_cf_connecting_ip_is_not_yet_trusted_an_attacker_who_reaches_traefik_directly_still_cannot_pick_their_own_identity_via_cf_connecting_ip()
 {
    let ips: Vec<String> = ["1.1.1.1", "2.2.2.2", "3.3.3.3"]
        .iter()
        .map(|spoofed| resolve("10.0.0.5", &[("cf-connecting-ip", spoofed)]))
        .collect();
    assert!(ips.iter().all(|ip| ip == "10.0.0.5"), "{ips:?}");
}

/// Deviation: Elixir returns the rightmost hop as an unparsed string; the
/// Rust identity is an `IpAddr`, so a hop that is not an address falls back
/// to the peer.
#[test]
fn client_ip_rightmost_hop_that_is_not_an_address_falls_back_to_the_peer() {
    assert_eq!(
        resolve("10.0.0.5", &[("x-forwarded-for", "203.0.113.7, garbage")]),
        "10.0.0.5"
    );
}

#[tokio::test]
async fn client_ip_extractor_defaults_to_loopback_without_a_socket_peer() {
    // Plug.Test's remote_ip default, so harness requests resolve as Elixir's.
    let relay = TestRelay::new().await;
    let resp = relay.get("/ip").await;
    assert_eq!(resp.text(), r#"{"ip":"127.0.0.1"}"#);
}

// ---------------------------------------------------------------------------
// trusted_proxy_test.exs

#[test]
fn trusted_proxy_test__trusted_1_defaults_loopback_is_trusted() {
    let cidrs = default_cidrs();
    assert!(trusted(ip("127.0.0.1"), &cidrs));
    assert!(trusted(ip("127.255.255.254"), &cidrs));
    assert!(trusted(ip("::1"), &cidrs));
}

#[test]
fn trusted_proxy_test__trusted_1_defaults_rfc1918_private_ranges_are_trusted() {
    let cidrs = default_cidrs();
    for addr in [
        "10.0.0.1",
        "10.255.255.255",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.0.1",
        "192.168.255.255",
    ] {
        assert!(trusted(ip(addr), &cidrs), "{addr}");
    }
}

#[test]
fn trusted_proxy_test__trusted_1_defaults_a_public_internet_address_is_not_trusted() {
    let cidrs = default_cidrs();
    assert!(!trusted(ip("8.8.8.8"), &cidrs));
    assert!(!trusted(ip("203.0.113.5"), &cidrs));
    assert!(!trusted(ip("172.32.0.1"), &cidrs));
}

#[test]
fn trusted_proxy_test__trusted_1_defaults_requires_no_operator_configuration_for_the_default_in_cluster_deployment()
 {
    let cidrs = default_cidrs();
    assert!(trusted(ip("10.42.0.7"), &cidrs));
    assert!(!trusted(ip("198.51.100.9"), &cidrs));
}

#[test]
fn trusted_proxy_test__trusted_1_with_relay_trusted_proxy_cidrs_override_replaces_rather_than_extends_the_default_trusted_set()
 {
    let cidrs = config(&[("RELAY_TRUSTED_PROXY_CIDRS", "203.0.113.0/24")]).trusted_proxy_cidrs;
    assert!(trusted(ip("203.0.113.5"), &cidrs));
    assert!(!trusted(ip("127.0.0.1"), &cidrs));
    assert!(!trusted(ip("10.0.0.1"), &cidrs));
    assert!(!trusted(ip("198.51.100.9"), &cidrs));
}

#[test]
fn trusted_proxy_test__trusted_1_with_relay_trusted_proxy_cidrs_override_an_unset_or_blank_override_falls_back_to_the_defaults()
 {
    for value in ["", "   "] {
        let cidrs = config(&[("RELAY_TRUSTED_PROXY_CIDRS", value)]).trusted_proxy_cidrs;
        assert!(trusted(ip("127.0.0.1"), &cidrs));
        assert!(trusted(ip("10.0.0.1"), &cidrs));
    }
}

#[test]
fn trusted_proxy_test__trusted_1_with_relay_trusted_proxy_cidrs_override_accepts_multiple_comma_separated_cidrs()
 {
    let cidrs = config(&[(
        "RELAY_TRUSTED_PROXY_CIDRS",
        "203.0.113.0/24, 198.51.100.0/24",
    )])
    .trusted_proxy_cidrs;
    assert!(trusted(ip("203.0.113.5"), &cidrs));
    assert!(trusted(ip("198.51.100.9"), &cidrs));
}

#[test]
fn trusted_proxy_test__trusted_1_with_relay_trusted_proxy_cidrs_override_ignores_a_malformed_entry_rather_than_crashing()
 {
    let cidrs =
        config(&[("RELAY_TRUSTED_PROXY_CIDRS", "not-a-cidr,203.0.113.0/24")]).trusted_proxy_cidrs;
    assert!(trusted(ip("203.0.113.5"), &cidrs));
    assert!(!trusted(ip("198.51.100.9"), &cidrs));
}

#[test]
fn trusted_proxy_test__parse_cidr_1_parses_an_ipv4_cidr() {
    assert_eq!(
        parse_cidr("10.0.0.0/8"),
        Some(IpNet::new(ip("10.0.0.0"), 8).unwrap())
    );
}

#[test]
fn trusted_proxy_test__parse_cidr_1_parses_an_ipv6_cidr() {
    assert_eq!(
        parse_cidr("::1/128"),
        Some(IpNet::new(ip("::1"), 128).unwrap())
    );
}

#[test]
fn trusted_proxy_test__parse_cidr_1_rejects_garbage() {
    assert_eq!(parse_cidr("garbage"), None);
    assert_eq!(parse_cidr("10.0.0.0/999"), None);
    assert_eq!(parse_cidr("10.0.0.0"), None);
}

#[test]
fn trusted_proxy_an_ipv4_peer_never_matches_an_ipv6_cidr() {
    let cidrs = vec![parse_cidr("::/0").unwrap()];
    assert!(!trusted(ip("8.8.8.8"), &cidrs));
}

// ---------------------------------------------------------------------------
// private_by_default_test.exs ("a maintainer dashboard ... even on a 401" is
// in tests/dashboard.rs.)

#[tokio::test]
async fn private_by_default_test__through_the_endpoint_an_api_route_with_no_policy_of_its_own_is_private_no_store()
 {
    let relay = TestRelay::new().await;
    let resp = relay.get("/health").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
}

#[tokio::test]
async fn private_by_default_test__through_the_endpoint_an_unknown_path_is_private_no_store() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/no-such-route").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
}

async fn through_private_by_default(status: StatusCode, cache_control: &'static str) -> Response {
    let app: Router = Router::new()
        .route(
            "/",
            get(move || async move {
                let mut resp = Response::new(Body::empty());
                *resp.status_mut() = status;
                resp.headers_mut()
                    .insert("cache-control", HeaderValue::from_static(cache_control));
                resp
            }),
        )
        .layer(axum::middleware::from_fn(middleware::private_by_default));
    app.oneshot(Request::get("/").body(Body::empty()).unwrap())
        .await
        .unwrap()
}

#[tokio::test]
async fn private_by_default_test__call_2_a_public_header_set_downstream_is_left_alone() {
    let resp = through_private_by_default(StatusCode::OK, "public, max-age=5").await;
    assert_eq!(resp.headers()["cache-control"], "public, max-age=5");
}

#[tokio::test]
async fn private_by_default_test__call_2_a_non_public_header_set_downstream_is_replaced() {
    let resp = through_private_by_default(StatusCode::INTERNAL_SERVER_ERROR, "no-cache").await;
    assert_eq!(resp.headers()["cache-control"], "private, no-store");
}

// ---------------------------------------------------------------------------
// ip_route_test.exs (Elixir calls the router directly and sees the route's
// own `no-store`; through the endpoint PrivateByDefault turns it into
// `private, no-store`, which is what a client receives.)

async fn ip_from(relay: &TestRelay, peer: &str, pairs: &[(&str, &str)]) -> TestResponse {
    let mut builder = Request::get("/ip");
    for (k, v) in pairs {
        builder = builder.header(*k, *v);
    }
    relay
        .request(from_peer(peer, builder.body(Body::empty()).unwrap()))
        .await
}

#[tokio::test]
async fn ip_route_test__get_ip_returns_the_caller_s_address_and_is_never_cached() {
    let relay = TestRelay::new().await;
    let resp = ip_from(&relay, "198.51.100.7", &[]).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), serde_json::json!({"ip": "198.51.100.7"}));
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert_eq!(
        header(&resp, "content-type"),
        Some("application/json; charset=utf-8")
    );
}

#[tokio::test]
async fn ip_route_test__each_caller_gets_its_own_address_not_a_cached_copy_of_the_first() {
    let relay = TestRelay::new().await;
    let first = ip_from(&relay, "198.51.100.7", &[]).await;
    let second = ip_from(&relay, "203.0.113.9", &[]).await;
    assert_eq!(first.json(), serde_json::json!({"ip": "198.51.100.7"}));
    assert_eq!(second.json(), serde_json::json!({"ip": "203.0.113.9"}));
}

#[tokio::test]
async fn ip_route_test__prefers_cf_connecting_ip_over_the_traefik_peer_behind_cloudflare() {
    let relay = TestRelay::new().await;
    let resp = ip_from(&relay, "10.42.0.7", &[("cf-connecting-ip", "203.0.113.50")]).await;
    assert_eq!(resp.json(), serde_json::json!({"ip": "203.0.113.50"}));
}

#[tokio::test]
async fn ip_route_test__a_blank_cf_connecting_ip_falls_back_to_the_resolved_peer_address() {
    let relay = TestRelay::new().await;
    let resp = ip_from(&relay, "198.51.100.7", &[("cf-connecting-ip", "   ")]).await;
    assert_eq!(resp.json(), serde_json::json!({"ip": "198.51.100.7"}));
}

#[tokio::test]
async fn ip_route_test__a_cf_connecting_ip_that_is_not_an_ip_falls_back_to_the_resolved_peer_address()
 {
    let relay = TestRelay::new().await;
    let resp = ip_from(&relay, "198.51.100.7", &[("cf-connecting-ip", "not-an-ip")]).await;
    assert_eq!(resp.json(), serde_json::json!({"ip": "198.51.100.7"}));
}

#[tokio::test]
async fn ip_route_uses_the_forwarded_hop_from_a_trusted_peer() {
    let relay = TestRelay::new().await;
    let resp = ip_from(&relay, "10.0.0.5", &[("x-forwarded-for", "203.0.113.7")]).await;
    assert_eq!(resp.json(), serde_json::json!({"ip": "203.0.113.7"}));
}

// ---------------------------------------------------------------------------
// client_config_test.exs

#[test]
fn client_config_test__parse_1_nil_and_blank_are_unset() {
    assert_eq!(client_config::parse(None), Parsed::Unset);
    assert_eq!(client_config::parse(Some("")), Parsed::Unset);
    assert_eq!(client_config::parse(Some("   ")), Parsed::Unset);
}

#[test]
fn client_config_test__parse_1_accepts_one_relay() {
    assert_eq!(
        client_config::parse(Some(CAE1_1)),
        Parsed::Ok(vec![CAE1_1.to_owned()])
    );
}

#[test]
fn client_config_test__parse_1_accepts_several_in_order_ignoring_spaces_and_a_trailing_comma() {
    assert_eq!(
        client_config::parse(Some(&format!(" {CAE1_2} , {CAE1_1},"))),
        Parsed::Ok(vec![CAE1_2.to_owned(), CAE1_1.to_owned()])
    );
}

#[test]
fn client_config_test__parse_1_rejects_a_value_that_lists_no_relays() {
    assert_eq!(
        client_config::parse(Some(",,")),
        Parsed::Error("no relays listed".to_owned())
    );
}

fn assert_rejects_beside_a_good_relay(bad: &str) {
    match client_config::parse(Some(&format!("{CAE1_1},{bad}"))) {
        Parsed::Error(reason) => {
            assert!(reason.contains("not an https URL with a host"), "{reason}");
            assert!(reason.contains(&format!("\"{bad}\"")), "{reason}");
        }
        other => panic!("{bad}: {other:?}"),
    }
}

#[test]
fn client_config_test__parse_1_rejects_an_http_url_even_beside_a_good_relay() {
    assert_rejects_beside_a_good_relay("http://relay.example.test");
}

#[test]
fn client_config_test__parse_1_rejects_a_bare_hostname_even_beside_a_good_relay() {
    assert_rejects_beside_a_good_relay("relay.example.test");
}

#[test]
fn client_config_test__parse_1_rejects_an_empty_host_even_beside_a_good_relay() {
    assert_rejects_beside_a_good_relay("https:///path");
}

#[test]
fn client_config_test__parse_1_rejects_a_bare_scheme_even_beside_a_good_relay() {
    assert_rejects_beside_a_good_relay("https://");
}

#[test]
fn client_config_test__parse_1_rejects_a_duplicate() {
    match client_config::parse(Some(&format!("{CAE1_1},{CAE1_1}"))) {
        Parsed::Error(reason) => {
            assert_eq!(reason, format!("\"{CAE1_1}\" is listed twice"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn client_config_test__default_relay_urls_0_passes_its_own_rules() {
    let defaults: Vec<String> = client_config::DEFAULT_RELAY_URLS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(
        client_config::parse(Some(&defaults.join(","))),
        Parsed::Ok(defaults)
    );
}

#[test]
fn client_config_test__default_relay_urls_0_the_built_in_list_carries_both_mydia_relays() {
    assert_eq!(client_config::DEFAULT_RELAY_URLS, [CAE1_1, CAE1_2]);
}

// client_config_env_test.exs

#[test]
fn client_config_env_test__relay_urls_0_serves_the_built_in_list_when_unset() {
    assert_eq!(
        client_config::relay_urls(&config(&[])),
        client_config::DEFAULT_RELAY_URLS
    );
}

#[test]
fn client_config_env_test__relay_urls_0_serves_the_configured_list() {
    let cfg = config(&[("CLIENT_CONFIG_RELAYS", &format!("{CAE1_1},{CAE1_2}"))]);
    assert_eq!(client_config::relay_urls(&cfg), [CAE1_1, CAE1_2]);
}

#[test]
fn client_config_env_test__relay_urls_0_serves_the_built_in_list_when_the_value_is_rejected() {
    let cfg = config(&[("CLIENT_CONFIG_RELAYS", "http://relay.example.test")]);
    assert_eq!(
        client_config::relay_urls(&cfg),
        client_config::DEFAULT_RELAY_URLS
    );
}

#[test]
fn client_config_env_test__log_config_0_says_why_a_configured_value_was_ignored() {
    let cfg = config(&[("CLIENT_CONFIG_RELAYS", "http://relay.example.test")]);
    let (level, line) = client_config::log_line(&cfg);
    assert_eq!(level, tracing::Level::WARN);
    assert!(line.contains("CLIENT_CONFIG_RELAYS ignored"), "{line}");
    assert!(line.contains("http://relay.example.test"), "{line}");
}

#[test]
fn client_config_log_lines_for_set_and_unset() {
    let set = config(&[("CLIENT_CONFIG_RELAYS", CAE1_1)]);
    assert_eq!(
        client_config::log_line(&set),
        (
            tracing::Level::INFO,
            format!("CLIENT_CONFIG_RELAYS set, serving {CAE1_1}")
        )
    );
    assert_eq!(
        client_config::log_line(&config(&[])),
        (
            tracing::Level::INFO,
            "CLIENT_CONFIG_RELAYS not set, serving the built-in relay list".to_owned()
        )
    );
}

#[tokio::test]
async fn client_config_env_test__get_client_config_returns_the_configured_list_as_json() {
    let relay =
        TestRelay::with_env(&[("CLIENT_CONFIG_RELAYS", &format!("{CAE1_1},{CAE1_2}"))]).await;
    let resp = relay.get("/client-config").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(
        header(&resp, "content-type")
            .unwrap()
            .starts_with("application/json")
    );
    assert_eq!(
        resp.text(),
        format!(r#"{{"p2p":{{"relays":["{CAE1_1}","{CAE1_2}"]}}}}"#)
    );
}

#[tokio::test]
async fn client_config_env_test__get_client_config_returns_the_built_in_list_when_unset() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/client-config").await;
    assert_eq!(
        resp.json(),
        serde_json::json!({"p2p": {"relays": client_config::DEFAULT_RELAY_URLS}})
    );
}

#[tokio::test]
async fn client_config_env_test__get_client_config_is_public_for_an_hour() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/client-config").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        header(&resp, "cache-control"),
        Some("public, max-age=3600, stale-while-revalidate=86400, stale-if-error=604800")
    );
    assert_eq!(
        public_cache_control(3600),
        header(&resp, "cache-control").unwrap()
    );
}

// ---------------------------------------------------------------------------
// /health, /stats, /metrics (subdl/configuration_test.exs's GET /health and
// boot logging cases; the endpoint probe for exact bodies)

#[tokio::test]
async fn configuration_test__get_health_reports_subtitle_support_as_configured_when_the_key_is_set()
{
    let relay = TestRelay::with_env(&[("SUBDL_API_KEY", "test_key")]).await;
    let body = relay.get("/health").await.json();
    assert_eq!(body["subtitles_configured"], true);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["service"], "metadata-relay");
    assert_eq!(body["version"], VERSION);
}

#[tokio::test]
async fn configuration_test__get_health_reports_subtitle_support_as_unconfigured_when_the_key_is_missing()
 {
    let relay = TestRelay::new().await;
    let body = relay.get("/health").await.json();
    assert_eq!(body["subtitles_configured"], false);
    assert_eq!(body["status"], "ok");
}

#[test]
fn configuration_test__boot_logging_warns_when_the_key_is_missing() {
    let (level, line) = mydia_relay::boot::subtitle_support_line(&config(&[]));
    assert_eq!(level, tracing::Level::WARN);
    assert!(line.contains("SUBDL_API_KEY"));
    assert!(line.contains("subtitle support disabled"));
}

#[test]
fn configuration_test__boot_logging_warns_when_the_key_is_blank() {
    let (level, line) =
        mydia_relay::boot::subtitle_support_line(&config(&[("SUBDL_API_KEY", "   ")]));
    assert_eq!(level, tracing::Level::WARN);
    assert!(line.contains("subtitle support disabled"));
}

#[test]
fn configuration_test__boot_logging_confirms_the_key_at_info_level_when_it_is_set() {
    let (level, line) =
        mydia_relay::boot::subtitle_support_line(&config(&[("SUBDL_API_KEY", "test_key")]));
    assert_eq!(level, tracing::Level::INFO);
    assert!(line.contains("subtitle support enabled"));
    assert!(!line.contains("test_key"));
}

#[test]
fn boot_tvdb_line_matches_maybe_tvdb_auth() {
    use mydia_relay::boot::tvdb_line;
    assert_eq!(
        tvdb_line(&config(&[("TVDB_API_KEY", "k")])),
        (
            tracing::Level::INFO,
            "TVDB API key detected, enabling TVDB support"
        )
    );
    for cfg in [
        config(&[]),
        config(&[("TVDB_API_KEY", "")]),
        config(&[("TVDB_API_KEY", "test_key")]),
    ] {
        assert_eq!(
            tvdb_line(&cfg),
            (
                tracing::Level::WARN,
                "TVDB API key not configured or invalid, TVDB support disabled"
            )
        );
    }
}

#[tokio::test]
async fn health_body_matches_elixir_bytes() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/health").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        header(&resp, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(
        resp.text(),
        format!(
            r#"{{"status":"ok","version":"{VERSION}","service":"metadata-relay","subtitles_configured":false}}"#
        )
    );
}

#[tokio::test]
async fn stats_reports_service_version_and_cache_stats() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/stats").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert!(
        resp.text()
            .starts_with(&format!(r#"{{"version":"{VERSION}","cache":{{"#))
    );
    assert!(resp.text().ends_with(r#"},"service":"metadata-relay"}"#));
    let body = resp.json();
    assert_eq!(body["cache"], relay.state.cache.stats().await);
    assert_eq!(body["cache"]["adapter"], "in_memory");
}

#[tokio::test]
async fn metrics_route_serves_the_counters_as_text() {
    let relay = TestRelay::new().await;
    let empty = relay.get("/metrics").await;
    assert_eq!(empty.status, StatusCode::OK);
    assert_eq!(
        header(&empty, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(empty.text(), "");

    relay
        .state
        .metrics
        .inc("metadata_relay_cache_hits_total", &[]);
    assert_eq!(
        relay.get("/metrics").await.text(),
        "# TYPE metadata_relay_cache_hits_total counter\nmetadata_relay_cache_hits_total 1"
    );
}

#[test]
fn metrics_text_order() {
    let m = Metrics::new();
    m.inc(
        "metadata_relay_requests_total",
        &[("status", "ok"), ("service", "tmdb")],
    );
    m.inc(
        "metadata_relay_ingest_rejected_total",
        &[("reason", "not_json"), ("endpoint", "other")],
    );
    m.inc(
        "metadata_relay_ingest_rejected_total",
        &[("endpoint", "feedback"), ("reason", "not_json")],
    );
    m.inc(
        "metadata_relay_ingest_rejected_total",
        &[("reason", "not_json"), ("endpoint", "feedback")],
    );
    m.inc("metadata_relay_cache_hits_total", &[]);
    assert_eq!(
        m.render(),
        "# TYPE metadata_relay_cache_hits_total counter\n\
         metadata_relay_cache_hits_total 1\n\
         \n\
         # TYPE metadata_relay_ingest_rejected_total counter\n\
         metadata_relay_ingest_rejected_total{endpoint=\"feedback\",reason=\"not_json\"} 2\n\
         metadata_relay_ingest_rejected_total{endpoint=\"other\",reason=\"not_json\"} 1\n\
         \n\
         # TYPE metadata_relay_requests_total counter\n\
         metadata_relay_requests_total{service=\"tmdb\",status=\"ok\"} 1"
    );
}

// ---------------------------------------------------------------------------
// RateLimiter (MetadataRelay.RateLimiter)

#[test]
fn rate_limiter_allows_up_to_the_limit_then_refuses_with_the_window() {
    let rl = RateLimiter::new();
    let now = Instant::now();
    let window = Duration::from_mins(1);
    for _ in 0..3 {
        assert_eq!(rl.check_at("pairing:1.2.3.4", 3, window, now), Ok(()));
    }
    assert_eq!(
        rl.check_at("pairing:1.2.3.4", 3, window, now),
        Err(RetryAfter(window))
    );
    // Another identity has its own bucket.
    assert_eq!(rl.check_at("pairing:5.6.7.8", 3, window, now), Ok(()));
}

#[test]
fn rate_limiter_forgets_requests_older_than_the_window() {
    let rl = RateLimiter::new();
    let t0 = Instant::now();
    let window = Duration::from_mins(1);
    assert_eq!(rl.check_at("a", 1, window, t0), Ok(()));
    assert!(
        rl.check_at("a", 1, window, t0 + Duration::from_secs(59))
            .is_err()
    );
    assert_eq!(
        rl.check_at("a", 1, window, t0 + Duration::from_secs(61)),
        Ok(())
    );
}

#[test]
fn rate_limiter_refused_requests_are_not_counted() {
    let rl = RateLimiter::new();
    let t0 = Instant::now();
    let window = Duration::from_secs(10);
    assert_eq!(rl.check_at("a", 1, window, t0), Ok(()));
    for s in 1..10 {
        assert!(
            rl.check_at("a", 1, window, t0 + Duration::from_secs(s))
                .is_err()
        );
    }
    assert_eq!(
        rl.check_at("a", 1, window, t0 + Duration::from_secs(11)),
        Ok(())
    );
}

#[test]
fn a_check_with_a_short_window_keeps_the_longer_limits() {
    // Unlike the ETS select_delete, which drops every identity's entries
    // older than the calling check's window.
    let rl = RateLimiter::new();
    let t0 = Instant::now();
    let hour = Duration::from_hours(1);
    assert_eq!(rl.check_at("long", 1, hour, t0), Ok(()));
    let later = t0 + Duration::from_secs(5);
    assert_eq!(
        rl.check_at("short", 1, Duration::from_secs(1), later),
        Ok(())
    );
    assert_eq!(rl.check_at("long", 1, hour, later), Err(RetryAfter(hour)));
}

#[test]
fn a_body_of_many_parameters_is_parsed_in_linear_time() {
    // The most a 1 MB body holds. Quadratic parsing took minutes.
    let started = Instant::now();
    let body = "a&".repeat(500_000);
    let parsed = mydia_relay::ops::body::parse_urlencoded(&body).unwrap();
    assert_eq!(parsed, serde_json::json!({"a": ""}));
    assert!(started.elapsed() < Duration::from_secs(20));
}

// ---------------------------------------------------------------------------
// Endpoint stack

#[tokio::test]
async fn unknown_route_is_plain_404() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/nope").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), "Not found");
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert_eq!(header(&resp, "content-type"), None);
    assert_eq!(
        header_names(&resp),
        ["cache-control", "vary", "x-request-id"]
    );
}

#[tokio::test]
async fn wrong_method_on_a_route_is_404_not_405() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(Request::post("/health").body(Body::empty()).unwrap())
        .await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), "Not found");
}

#[tokio::test]
async fn empty_path_segments_match_like_plug_router() {
    let relay = TestRelay::new().await;
    for path in ["/health/", "//health", "/health//"] {
        let resp = relay.get(path).await;
        assert_eq!(resp.status, StatusCode::OK, "{path}");
        assert_eq!(resp.json()["status"], "ok", "{path}");
    }
}

fn preflight(origin: &str, method: &str, req_headers: Option<&str>, path: &str) -> Request<Body> {
    let mut b = Request::options(path)
        .header("origin", origin)
        .header("access-control-request-method", method);
    if let Some(h) = req_headers {
        b = b.header("access-control-request-headers", h);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn cors_preflight_matches_corsica() {
    // Probe of the Elixir endpoint (Corsica 2.1.3, origins "*"): 200, empty
    // body, the wildcard origin (no echo, no vary), the configured methods and
    // headers joined by commas, no max-age, and the endpoint's own headers.
    let relay = TestRelay::new().await;
    let resp = relay
        .request(preflight(
            "https://a.example",
            "PUT",
            Some("Content-Type, X-Request-Id"),
            "/health",
        ))
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), "");
    assert_eq!(header(&resp, "access-control-allow-origin"), Some("*"));
    assert_eq!(
        header(&resp, "access-control-allow-methods"),
        Some("GET,POST,PUT,DELETE,OPTIONS")
    );
    assert_eq!(
        header(&resp, "access-control-allow-headers"),
        Some("content-type,authorization,x-request-id")
    );
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert_eq!(
        header_names(&resp),
        [
            "access-control-allow-headers",
            "access-control-allow-methods",
            "access-control-allow-origin",
            "cache-control",
            "vary",
            "x-request-id"
        ]
    );

    // Corsica answers a preflight before routing, so an unknown path gets the
    // same answer.
    let unknown = relay
        .request(preflight(
            "https://a.example",
            "GET",
            None,
            "/no-such-route",
        ))
        .await;
    assert_eq!(unknown.status, StatusCode::OK);
    assert_eq!(header(&unknown, "access-control-allow-origin"), Some("*"));
}

#[tokio::test]
async fn cors_invalid_preflight_is_200_without_cors_headers() {
    let relay = TestRelay::new().await;
    for req in [
        preflight("https://a.example", "PATCH", None, "/health"),
        preflight("https://a.example", "put", None, "/health"),
        preflight("https://a.example", "GET", Some("x-foo"), "/health"),
    ] {
        let resp = relay.request(req).await;
        assert_eq!(resp.status, StatusCode::OK);
        assert_eq!(resp.text(), "");
        assert_eq!(
            header_names(&resp),
            ["cache-control", "vary", "x-request-id"]
        );
    }
}

#[tokio::test]
async fn cors_simple_request_gets_the_wildcard_origin() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::get("/health")
                .header("origin", "https://a.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(header(&resp, "access-control-allow-origin"), Some("*"));
    // Bandit adds its own `vary` to every answer but a 204.
    assert_eq!(header(&resp, "vary"), Some("accept-encoding"));

    let missing = relay
        .request(
            Request::get("/nope")
                .header("origin", "https://a.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert_eq!(header(&missing, "access-control-allow-origin"), Some("*"));

    // Without an Origin, Corsica adds nothing; an OPTIONS without
    // access-control-request-method is routed (404 here).
    assert_eq!(
        header(&relay.get("/health").await, "access-control-allow-origin"),
        None
    );
    let options = relay
        .request(Request::options("/health").body(Body::empty()).unwrap())
        .await;
    assert_eq!(options.status, StatusCode::NOT_FOUND);
    assert_eq!(options.text(), "Not found");
}

#[tokio::test]
async fn cors_header_set_by_a_route_is_kept_once() {
    // The pairing routes set access-control-allow-origin themselves
    // (allow_web_player); with Corsica's simple-request header the response
    // still carries one value.
    let app = Router::new()
        .route(
            "/p",
            get(|| async {
                let mut resp = Response::new(Body::empty());
                resp.headers_mut()
                    .insert("access-control-allow-origin", HeaderValue::from_static("*"));
                resp
            }),
        )
        .layer(axum::middleware::from_fn(middleware::cors));
    let resp = app
        .oneshot(
            Request::get("/p")
                .header("origin", "https://a.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.headers()
            .get_all("access-control-allow-origin")
            .iter()
            .count(),
        1
    );
}

#[tokio::test]
async fn head_has_no_body() {
    let relay = TestRelay::new().await;
    let get_resp = relay.get("/health").await;
    let resp = relay
        .request(Request::head("/health").body(Body::empty()).unwrap())
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(resp.body.is_empty());
    assert_eq!(
        header(&resp, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
    assert_eq!(
        header(&resp, "content-length"),
        Some(get_resp.body.len().to_string().as_str())
    );

    let missing = relay
        .request(Request::head("/nope").body(Body::empty()).unwrap())
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(missing.body.is_empty());
}

#[tokio::test]
async fn request_id_is_echoed_or_generated() {
    let relay = TestRelay::new().await;
    let valid = "abcdefghijklmnopqrstuvwxyz";
    let echoed = relay
        .request(
            Request::get("/health")
                .header("x-request-id", valid)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(header(&echoed, "x-request-id"), Some(valid));

    let at_bounds = ["a".repeat(20), "b".repeat(200)];
    for id in &at_bounds {
        let resp = relay
            .request(
                Request::get("/health")
                    .header("x-request-id", id.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(header(&resp, "x-request-id"), Some(id.as_str()));
    }

    let mut generated = Vec::new();
    for bad in [
        None,
        Some("short"),
        Some(&*"c".repeat(19)),
        Some(&*"d".repeat(201)),
    ] {
        let mut b = Request::get("/health");
        if let Some(bad) = bad {
            b = b.header("x-request-id", bad);
        }
        let resp = relay.request(b.body(Body::empty()).unwrap()).await;
        let id = header(&resp, "x-request-id").unwrap().to_owned();
        // Plug.RequestId: 15 bytes, url-safe base64 → 20 characters.
        assert_eq!(id.len(), 20, "{id}");
        assert!(
            id.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
            "{id}"
        );
        generated.push(id);
    }
    generated.sort();
    generated.dedup();
    assert_eq!(generated.len(), 4, "generated ids are unique");
}

fn post(path: &str, content_type: Option<&str>, body: impl Into<Body>) -> Request<Body> {
    let mut b = Request::post(path);
    if let Some(ct) = content_type {
        b = b.header("content-type", ct);
    }
    b.body(body.into()).unwrap()
}

#[tokio::test]
async fn malformed_json_is_endpoint_400_without_request_id() {
    // Plug.Parsers in the endpoint raises before PrivateByDefault or
    // RequestId touched the conn: Phoenix renders ErrorJSON on the bare conn.
    let relay = TestRelay::new().await;
    for path in ["/feedback", "/nope"] {
        let resp = relay
            .request(post(path, Some("application/json"), "{nope"))
            .await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            resp.text(),
            r#"{"error":"Invalid JSON","message":"Request body must be valid JSON"}"#
        );
        assert_eq!(
            header(&resp, "content-type"),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(
            header(&resp, "cache-control"),
            Some("max-age=0, private, must-revalidate")
        );
        assert_eq!(
            header_names(&resp),
            ["cache-control", "content-type", "vary"]
        );
    }

    // With Origin and a valid request id the bare conn still has neither.
    let resp = relay
        .request(
            Request::post("/feedback")
                .header("content-type", "application/json")
                .header("origin", "https://a.example")
                .header("x-request-id", "abcdefghijklmnopqrstuvwxyz")
                .body(Body::from("{nope"))
                .unwrap(),
        )
        .await;
    assert_eq!(
        header_names(&resp),
        ["cache-control", "content-type", "vary"]
    );
}

#[tokio::test]
async fn malformed_json_with_accept_html_is_plain_bad_request() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/feedback")
                .header("content-type", "application/json")
                .header("accept", "text/html")
                .body(Body::from("{nope"))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), "Bad Request");
    assert_eq!(
        header(&resp, "content-type"),
        Some("text/html; charset=utf-8")
    );
}

#[tokio::test]
async fn json_body_over_8mb_is_413() {
    let relay = TestRelay::new().await;
    let mut body = " ".repeat(8_000_001);
    body.push_str("{}");
    let resp = relay
        .request(post("/feedback", Some("application/json"), body))
        .await;
    assert_eq!(resp.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(resp.text(), r#"{"error":"Request body too large"}"#);
    assert_eq!(
        header(&resp, "cache-control"),
        Some("max-age=0, private, must-revalidate")
    );
}

#[tokio::test]
async fn invalid_utf8_in_query_or_form_is_endpoint_400() {
    let relay = TestRelay::new().await;
    for req in [
        Request::get("/health?a=%FF").body(Body::empty()).unwrap(),
        Request::get("/nope?a=%FF").body(Body::empty()).unwrap(),
        post(
            "/feedback",
            Some("application/x-www-form-urlencoded"),
            "a=%FF",
        ),
    ] {
        let resp = relay.request(req).await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST);
        assert_eq!(resp.text(), r#"{"error":"Bad Request"}"#);
        assert_eq!(
            header_names(&resp),
            ["cache-control", "content-type", "vary"]
        );
    }
    // A malformed escape is left as is (URI.decode_www_form since Elixir 1.13).
    assert_eq!(relay.get("/health?a=%zz").await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_name_nested_past_32_keys_is_endpoint_400() {
    // Plug 1.20.4 conn/query.ex:93,244: `@max_nesting 32` counts the name and
    // each bracket; the pinned endpoint answered 31 brackets 200 and 32
    // brackets 400, in a query and in a urlencoded body alike.
    let relay = TestRelay::new().await;
    let nest = |n: usize| format!("a{}=1", "[x]".repeat(n));
    let resp = relay.get(&format!("/health?{}", nest(31))).await;
    assert_eq!(resp.status, StatusCode::OK);
    let lists = format!("/health?a{}=1", "[]".repeat(31));
    assert_eq!(relay.get(&lists).await.status, StatusCode::OK);
    for req in [
        Request::get(format!("/health?{}", nest(32)))
            .body(Body::empty())
            .unwrap(),
        Request::get(format!("/health?a{}=1", "[]".repeat(32)))
            .body(Body::empty())
            .unwrap(),
        post("/nope", Some("application/x-www-form-urlencoded"), nest(32)),
    ] {
        let resp = relay.request(req).await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST);
        assert_eq!(resp.text(), r#"{"error":"Bad Request"}"#);
        assert_eq!(
            header_names(&resp),
            ["cache-control", "content-type", "vary"]
        );
    }
    let resp = relay
        .request(post(
            "/nope",
            Some("application/x-www-form-urlencoded"),
            nest(31),
        ))
        .await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
}

#[test]
fn urlencoded_keys_split_and_merge_as_plug_1_20_4() {
    use mydia_relay::ops::body::{InvalidQuery, parse_urlencoded};
    // Each expectation is Plug.Conn.Query.decode/1 of the pinned Plug.
    for (query, want) in [
        ("a[b]c[d]=1", serde_json::json!({"a": {"b]c[d": "1"}})),
        ("a[b[c]]=1", serde_json::json!({"a": {"b[c]": "1"}})),
        ("a=1&a[b]=2", serde_json::json!({"a": {"b": "2"}})),
        ("a[b]=2&a=1", serde_json::json!({"a": "1"})),
        ("a[]=1&a[b]=2", serde_json::json!({"a": {"b": "2"}})),
        ("a[b]=2&a[]=1", serde_json::json!({"a": ["1"]})),
        (
            "a[][x]=1&a[][y]=2&a[][x]=3",
            serde_json::json!({"a": [{"x": "3", "y": "2"}]}),
        ),
        ("[a]=1", serde_json::json!({"[a]": "1"})),
        ("a[=1", serde_json::json!({"a[": "1"})),
        ("a]=1", serde_json::json!({"a]": "1"})),
        ("a[b]]=1", serde_json::json!({"a": {"b]": "1"}})),
        ("a[]b=1", serde_json::json!({"a[]b": "1"})),
        ("=1", serde_json::json!({"": "1"})),
        ("&&a=1&&", serde_json::json!({"a": "1"})),
        ("a%5Bb%5D=1", serde_json::json!({"a": {"b": "1"}})),
        ("a+b=c+d", serde_json::json!({"a b": "c d"})),
        ("a[][]=1", serde_json::json!({"a": [["1"]]})),
        (
            "a[0]=x&a[1]=y",
            serde_json::json!({"a": {"0": "x", "1": "y"}}),
        ),
        ("a[]=1&a=2", serde_json::json!({"a": "2"})),
        ("a[b][c]=1&a[b]=2", serde_json::json!({"a": {"b": "2"}})),
        (
            "a[b]=2&a[b][c]=1",
            serde_json::json!({"a": {"b": {"c": "1"}}}),
        ),
        (
            "a[][b]=1&a[]=2",
            serde_json::json!({"a": [{"b": "1"}, "2"]}),
        ),
        // A level is linked to its parent once: the later `a=1` wins at the
        // root even though `a[c]` came after it.
        ("a[b]=2&a=1&a[c]=3", serde_json::json!({"a": "1"})),
    ] {
        assert_eq!(parse_urlencoded(query).unwrap(), want, "{query}");
    }
    let deep = format!("a{}=1", "[x]".repeat(32));
    assert_eq!(parse_urlencoded(&deep), Err(InvalidQuery::Nesting));
    // Text after the last bracket makes the name plain, however long.
    let plain = format!("a{}z=1", "[x]".repeat(40));
    assert!(parse_urlencoded(&plain).is_ok());
    assert_eq!(parse_urlencoded("a=%FF"), Err(InvalidQuery::Encoding));
}

#[tokio::test]
async fn unsupported_media_type_is_router_415_with_endpoint_headers() {
    let relay = TestRelay::new().await;
    for (path, ct) in [
        ("/feedback", "text/plain"),
        ("/nope", "text/plain"),
        ("/nope", "garbage"),
        ("/nope", "multipart/related"),
    ] {
        let resp = relay
            .request(
                Request::post(path)
                    .header("content-type", ct)
                    .header("origin", "https://a.example")
                    .body(Body::from("hi"))
                    .unwrap(),
            )
            .await;
        assert_eq!(
            resp.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{path} {ct}"
        );
        assert_eq!(resp.text(), r#"{"error":"Unsupported Media Type"}"#);
        assert_eq!(header(&resp, "cache-control"), Some("private, no-store"));
        assert_eq!(header(&resp, "access-control-allow-origin"), Some("*"));
        assert!(header(&resp, "x-request-id").is_some());
    }
}

#[tokio::test]
async fn passthrough_types_and_bodiless_posts_reach_the_router() {
    let relay = TestRelay::new().await;
    for ct in [
        Some("application/x-ndjson"),
        Some("application/octet-stream"),
        Some("application/vnd.mydia.backup"),
        Some("application/json"),
        Some("application/x-www-form-urlencoded"),
        Some("multipart/form-data; boundary=x"),
        None,
    ] {
        let resp = relay.request(post("/nope", ct, "")).await;
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "{ct:?}");
        assert_eq!(resp.text(), "Not found");
    }
    // A JSON array is a valid body (`_json`).
    let resp = relay
        .request(post("/nope", Some("application/json"), "[1]"))
        .await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn body_params_follow_plug_parsers() {
    use mydia_relay::ops::body::{BodyParams, parse_urlencoded};
    let relay = TestRelay::new().await;
    let app: Router = middleware::endpoint(
        relay.state.clone(),
        Router::new().route(
            "/echo",
            axum::routing::post(|params: Option<axum::Extension<BodyParams>>| async move {
                match params {
                    Some(axum::Extension(BodyParams(v))) => serde_json::to_string(&v).unwrap(),
                    None => "unfetched".to_owned(),
                }
            }),
        ),
    );
    let call = |ct: Option<&'static str>, body: &'static str| {
        let app = app.clone();
        async move {
            let resp = app.oneshot(post("/echo", ct, body)).await.unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8(bytes.to_vec()).unwrap()
        }
    };
    assert_eq!(
        call(Some("application/json"), r#"{"a":1}"#).await,
        r#"{"a":1}"#
    );
    assert_eq!(call(Some("application/json"), "").await, "{}");
    assert_eq!(
        call(Some("application/json"), "[1,2]").await,
        r#"{"_json":[1,2]}"#
    );
    assert_eq!(
        call(
            Some("application/vnd.api+json; charset=utf-8"),
            r#"{"b":true}"#
        )
        .await,
        r#"{"b":true}"#
    );
    assert_eq!(call(None, "ignored").await, "{}");
    assert_eq!(call(Some("application/x-ndjson"), "{}").await, "unfetched");
    assert_eq!(
        call(Some("application/x-www-form-urlencoded"), "a=1&b=x+y").await,
        r#"{"a":"1","b":"x y"}"#
    );
    assert_eq!(
        parse_urlencoded("a[b]=1&a[c][]=2&a[c][]=3&d=%zz&e").unwrap(),
        serde_json::json!({"a": {"b": "1", "c": ["2", "3"]}, "d": "%zz", "e": ""})
    );
    // Plug.Conn.Query.decode/1 at the pin: keys after `[]` fill the list's
    // last map.
    for (query, want) in [
        (
            "a[][x]=1&a[][y]=2",
            serde_json::json!({"a": [{"x": "1", "y": "2"}]}),
        ),
        ("a[][x]=1&a[][x]=2", serde_json::json!({"a": [{"x": "2"}]})),
        (
            "a[]=1&a[][x]=2",
            serde_json::json!({"a": ["1", {"x": "2"}]}),
        ),
        (
            "a[][x]=1&a[]=2",
            serde_json::json!({"a": [{"x": "1"}, "2"]}),
        ),
        (
            "a[][x][]=1&a[][x][]=2",
            serde_json::json!({"a": [{"x": ["1", "2"]}]}),
        ),
    ] {
        assert_eq!(parse_urlencoded(query).unwrap(), want, "{query}");
    }
}

#[tokio::test]
async fn method_override_turns_a_post_into_delete() {
    // Plug.MethodOverride: a POST whose body params carry `_method`.
    let relay = TestRelay::new().await;
    let app: Router = middleware::endpoint(
        relay.state.clone(),
        Router::new().route(
            "/m",
            axum::routing::any(|method: axum::http::Method| async move { method.to_string() }),
        ),
    );
    let call = |ct: &'static str, body: &'static str| {
        let app = app.clone();
        async move {
            let resp = app.oneshot(post("/m", Some(ct), body)).await.unwrap();
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .unwrap();
            String::from_utf8(bytes.to_vec()).unwrap()
        }
    };
    assert_eq!(
        call("application/json", r#"{"_method":"delete"}"#).await,
        "DELETE"
    );
    assert_eq!(
        call("application/x-www-form-urlencoded", "_method=PUT").await,
        "PUT"
    );
    assert_eq!(
        call("application/json", r#"{"_method":"GET"}"#).await,
        "POST"
    );
    assert_eq!(call("application/json", r#"{"_method":1}"#).await, "POST");
    assert_eq!(
        call("application/octet-stream", "_method=PUT").await,
        "POST"
    );
}

// ---------------------------------------------------------------------------
// Jobs and graceful shutdown

#[tokio::test]
async fn shutdown_cancels_jobs_and_drains() {
    // Jobs: a periodic job stuck in a 10 s sleep is cancelled at once.
    let mut jobs = Jobs::new();
    let started = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&started);
    jobs.spawn_periodic("slow", Duration::from_millis(10), move || {
        counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(tokio::time::sleep(Duration::from_secs(10)))
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(started.load(Ordering::SeqCst), 1);
    let t = Instant::now();
    jobs.shutdown().await;
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());

    // Server: an in-flight slow request completes after the shutdown signal.
    let app = Router::new().route(
        "/slow",
        get(|| async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "done"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(mydia_relay::serve(
        listener,
        app,
        async {
            rx.await.ok();
        },
        Duration::from_secs(30),
    ));
    let request = tokio::spawn(raw_get(addr, "/slow"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    tx.send(()).unwrap();
    let response = request.await.unwrap();
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    assert!(response.ends_with("done"), "{response}");
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("server stops after draining")
        .unwrap()
        .unwrap();
}

/// A plain HTTP/1.1 GET over TCP, returning the whole response.
async fn raw_get(addr: SocketAddr, path: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nhost: relay\r\nconnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).await.unwrap();
    out
}

#[tokio::test]
async fn shutdown_drain_is_capped() {
    let app = Router::new().route(
        "/stuck",
        get(|| async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            "never"
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(mydia_relay::serve(
        listener,
        app,
        async {
            rx.await.ok();
        },
        Duration::from_millis(200),
    ));
    let _request = tokio::spawn(raw_get(addr, "/stuck"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    let t = Instant::now();
    tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("drain capped")
        .unwrap()
        .unwrap();
    assert!(t.elapsed() >= Duration::from_millis(200));
}

#[tokio::test]
async fn periodic_job_runs_every_interval_and_survives_a_panic() {
    let mut jobs = Jobs::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&runs);
    jobs.spawn_periodic("flaky", Duration::from_millis(20), move || {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            assert!(n != 0, "first run panics");
        })
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    jobs.shutdown().await;
    assert!(
        runs.load(Ordering::SeqCst) >= 3,
        "{}",
        runs.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn register_jobs_schedules_the_cache_sweep() {
    let relay = TestRelay::new().await;
    let mut jobs = Jobs::new();
    mydia_relay::register_jobs(&relay.state, &mut jobs);
    assert!(
        jobs.names().contains(&"cache_cleanup"),
        "{:?}",
        jobs.names()
    );
    jobs.shutdown().await;
}

#[test]
fn loopback_default_peer_is_plug_test_remote_ip() {
    assert_eq!(client_ip::DEFAULT_PEER, IpAddr::V4(Ipv4Addr::LOCALHOST));
}

#[test]
fn shutdown_drain_ends_before_the_kubernetes_grace_period() {
    // The Deployment sets no terminationGracePeriodSeconds: 30 s.
    assert_eq!(mydia_relay::SHUTDOWN_DRAIN, Duration::from_secs(20));
}

#[test]
fn upstream_overrides_warn_in_prod_without_their_values() {
    use mydia_relay::boot::upstream_override_warnings;
    use mydia_relay::config::{RelayEnv, UPSTREAM_OVERRIDES};
    let secret = "http://override.example:9/secret-path";
    let all = |name: &str| {
        UPSTREAM_OVERRIDES
            .contains(&name)
            .then(|| secret.to_owned())
    };
    let lines = upstream_override_warnings(RelayEnv::Prod, all);
    assert_eq!(lines.len(), UPSTREAM_OVERRIDES.len());
    for (line, name) in lines.iter().zip(UPSTREAM_OVERRIDES) {
        assert!(
            line.starts_with(&format!("{name} is set in prod")),
            "{line}"
        );
        assert!(!line.contains("override.example"), "{line}");
    }
    // Only the ones set (blank is unset), and nothing outside prod.
    let one = |name: &str| match name {
        "RELAY_UPSTREAM_TMDB_URL" => Some(secret.to_owned()),
        "RELAY_UPSTREAM_TVDB_URL" => Some("  ".to_owned()),
        _ => None,
    };
    let lines = upstream_override_warnings(RelayEnv::Prod, one);
    assert_eq!(lines.len(), 1);
    assert!(lines[0].starts_with("RELAY_UPSTREAM_TMDB_URL "));
    assert!(upstream_override_warnings(RelayEnv::Dev, all).is_empty());
    assert!(upstream_override_warnings(RelayEnv::Test, all).is_empty());
}
