//! The address and URL checks behind every gate that fetches a URL chosen by
//! untrusted input.

#![allow(clippy::unwrap_used, reason = "tests may unwrap")]

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mydia_net::Method;
use mydia_net::gate::{
    AddressPolicy, GateError, Target, never_approvable, parse_url, public_ip, resolve,
    validate_resolved,
};

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn public_and_private_ip_classification_matches_elixir() {
    for text in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
        assert!(public_ip(ip(text)), "{text}");
    }
    for text in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "224.0.0.1",
        "240.0.0.1",
        "::1",
        "::",
        "fc00::1",
        "fe80::1",
        "::ffff:169.254.169.254",
        "64:ff9b::a9fe:a9fe",
        // Not in Elixir's list: addresses a transition router unwraps.
        "::127.0.0.1",
        "64:ff9b:1::a00:1",
        "2002:7f00:1::",
        "2001:0:4136:e378::1",
        "fec0::1",
    ] {
        assert!(!public_ip(ip(text)), "{text}");
    }
    assert!(never_approvable(ip("169.254.169.254")));
    assert!(!never_approvable(ip("127.0.0.1")));
}

#[test]
fn parse_url_rejects_unsafe_forms() {
    assert!(parse_url("ftp://example.com").is_err());
    assert!(parse_url("https://user:pass@example.com/").is_err());
    assert!(parse_url("http://2130706433/").is_err());
    assert!(parse_url("http://0x7f000001/").is_err());
    assert!(parse_url("https://example.com/a").is_ok());
}

#[test]
fn validate_resolved_blocks_any_private_answer() {
    use AddressPolicy::{Any, Approved, PublicOnly};
    let public = ip("8.8.8.8");
    let private = ip("10.0.0.5");
    assert_eq!(validate_resolved(&[public], PublicOnly), Ok(public));
    assert!(validate_resolved(&[public, private], PublicOnly).is_err());
    assert_eq!(validate_resolved(&[private], Approved), Ok(private));
    assert!(validate_resolved(&[ip("169.254.169.254")], Approved).is_err());
    assert_eq!(validate_resolved(&[private], Any), Ok(private));
    assert!(matches!(
        validate_resolved(&[], Any),
        Err(GateError::Unresolvable(_))
    ));
}

#[test]
fn approved_allows_loopback_but_not_link_local() {
    let loopback = ip("127.0.0.1");
    assert_eq!(
        validate_resolved(&[loopback], AddressPolicy::Approved),
        Ok(loopback)
    );
    assert!(matches!(
        validate_resolved(&[ip("169.254.169.254")], AddressPolicy::Approved),
        Err(GateError::Blocked(_))
    ));
}

#[test]
fn one_private_answer_blocks_the_host() {
    assert!(matches!(
        validate_resolved(
            &[ip("93.184.216.34"), ip("10.0.0.1")],
            AddressPolicy::PublicOnly
        ),
        Err(GateError::Blocked(_))
    ));
}

#[test]
fn a_target_request_is_pinned_and_does_not_redirect() {
    let addr: SocketAddr = "93.184.216.34:8080".parse().unwrap();
    let target = Target {
        url: parse_url("http://tracker.example:8080/search").unwrap(),
        host: "tracker.example".to_owned(),
        addr,
    };
    let request = target.request(Method::Get, Duration::from_secs(1));
    assert_eq!(request.url, "http://tracker.example:8080/search");
    assert_eq!(request.resolve, Some(("tracker.example".to_owned(), addr)));
    assert!(!request.redirects);
    assert_eq!(
        request.headers,
        vec![("host".to_owned(), "tracker.example:8080".to_owned())]
    );
}

#[tokio::test]
async fn a_private_literal_is_refused_when_only_public_is_allowed() {
    let url = parse_url("http://10.0.0.1/").unwrap();
    assert_eq!(
        resolve(&url, AddressPolicy::PublicOnly).await.unwrap_err(),
        GateError::Blocked("destination resolves to a private/blocked IP: 10.0.0.1".to_owned())
    );
}

#[tokio::test]
async fn an_ipv6_literal_target_has_a_bare_host_and_no_override() {
    let url = parse_url("http://[::1]:9/").unwrap();
    let target = resolve(&url, AddressPolicy::Any).await.unwrap();
    assert_eq!(target.host, "::1");
    assert_eq!(target.addr, "[::1]:9".parse().unwrap());
    let request = target.request(Method::Get, Duration::from_secs(1));
    assert_eq!(request.resolve, None);
    assert_eq!(
        request.headers,
        vec![("host".to_owned(), "[::1]:9".to_owned())]
    );
}
