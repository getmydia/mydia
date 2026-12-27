//! Ports of `pairing_test.exs`, `pairing/handler_test.exs` and
//! `pairing_cors_test.exs`, plus the Redis compatibility, outage and rate
//! limit tests.
//!
//! Each Redis test starts its own `redis-server` (`support/own_redis.rs`) and
//! is skipped when none is on `PATH`, unless `MYDIA_REQUIRE_REDIS=1`.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::own_redis;
use crate::support;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use mydia_core::clock::{FixedClock, SystemClock};
use mydia_relay::cache::redis::{RedisHandle, RedisOpts};
use mydia_relay::pairing::{ClaimOpts, Pairing, generate_code};
use mydia_relay::{AppState, build_app};
use own_redis::OwnRedis;
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};
use tower::ServiceExt;

fn node_addr() -> String {
    json!({"relay_url": "https://relay.example.com", "node_id": "abc123def456"}).to_string()
}

fn pairing() -> Pairing {
    Pairing::new(None, Arc::new(SystemClock))
}

async fn send(relay: &TestRelay, method: Method, path: &str, body: Option<Value>) -> TestResponse {
    let mut req = Request::builder().method(method).uri(path);
    let body = match body {
        Some(body) => {
            req = req.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    relay.request(req.body(body).unwrap()).await
}

async fn post_claim(relay: &TestRelay, params: Value) -> TestResponse {
    send(relay, Method::POST, "/pairing/claim", Some(params)).await
}

/// A relay whose pairing store is `pairing`.
fn app_with(relay: &TestRelay, pairing: Pairing) -> axum::Router {
    let mut state: AppState = relay.state.clone();
    state.pairing = Arc::new(pairing);
    build_app(state)
}

async fn call(app: &axum::Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    (
        status,
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
}

// ── pairing_test.exs ─────────────────────────────────────────────────────────

#[tokio::test]
async fn pairing_test__create_claim_creates_a_claim_with_valid_node_addr() {
    let p = pairing();
    let claim = p.create_claim(&node_addr(), ClaimOpts::default()).await;
    assert_eq!(claim.code.len(), 6);
    assert_eq!(claim.node_addr, node_addr());
}

#[tokio::test]
async fn pairing_test__create_claim_respects_custom_ttl() {
    let p = pairing();
    let before = chrono::Utc::now();
    let claim = p
        .create_claim(
            &node_addr(),
            ClaimOpts {
                ttl_seconds: Some(600),
                code: None,
            },
        )
        .await;
    let diff = (claim.expires_at - (before + chrono::Duration::seconds(600))).num_seconds();
    assert!(diff.abs() < 2, "{diff}");
}

#[tokio::test]
async fn pairing_test__create_claim_respects_custom_code() {
    let claim = pairing()
        .create_claim(
            &node_addr(),
            ClaimOpts {
                ttl_seconds: None,
                code: Some("CUSTOM".into()),
            },
        )
        .await;
    assert_eq!(claim.code, "CUSTOM");
}

#[tokio::test]
async fn pairing_test__create_claim_uppercases_code() {
    let claim = pairing()
        .create_claim(
            &node_addr(),
            ClaimOpts {
                ttl_seconds: None,
                code: Some("mycode".into()),
            },
        )
        .await;
    assert_eq!(claim.code, "MYCODE");
}

#[tokio::test]
async fn pairing_test__get_claim_returns_node_addr_for_valid_code() {
    let p = pairing();
    let claim = p.create_claim(&node_addr(), ClaimOpts::default()).await;
    assert_eq!(
        p.get_claim(&claim.code).await.unwrap(),
        node_addr().into_bytes()
    );
}

#[tokio::test]
async fn pairing_test__get_claim_returns_error_for_non_existent_code() {
    assert!(pairing().get_claim("NONEXISTENT").await.is_none());
}

#[tokio::test]
async fn pairing_test__get_claim_returns_error_for_expired_code_ets_fallback() {
    let p = pairing();
    let now = chrono::Utc::now().timestamp();
    p.memory()
        .insert("pairing:EXPTEST", node_addr().as_bytes(), now - 10);
    assert!(p.get_claim("EXPTEST").await.is_none());
}

#[tokio::test]
async fn pairing_test__get_claim_normalizes_code_case_insensitive() {
    let p = pairing();
    let claim = p.create_claim(&node_addr(), ClaimOpts::default()).await;
    assert!(p.get_claim(&claim.code.to_lowercase()).await.is_some());
}

#[tokio::test]
async fn pairing_test__get_claim_normalizes_code_strips_dashes_and_spaces() {
    let p = pairing();
    p.create_claim(
        &node_addr(),
        ClaimOpts {
            ttl_seconds: None,
            code: Some("ABCDEF".into()),
        },
    )
    .await;
    assert!(p.get_claim("ABC-DEF").await.is_some());
    assert!(p.get_claim("ABC DEF").await.is_some());
    assert!(p.get_claim("abc-def").await.is_some());
}

#[tokio::test]
async fn pairing_test__delete_claim_deletes_existing_claim() {
    let p = pairing();
    let claim = p.create_claim(&node_addr(), ClaimOpts::default()).await;
    p.delete_claim(&claim.code).await;
    assert!(p.get_claim(&claim.code).await.is_none());
}

#[tokio::test]
async fn pairing_test__delete_claim_returns_ok_for_non_existent_claim_idempotent() {
    pairing().delete_claim("NONEXISTENT").await;
}

#[tokio::test]
async fn pairing_test__delete_claim_normalizes_code_on_delete() {
    let p = pairing();
    p.create_claim(
        &node_addr(),
        ClaimOpts {
            ttl_seconds: None,
            code: Some("DELETE".into()),
        },
    )
    .await;
    p.delete_claim("del-ete").await;
    assert!(p.get_claim("DELETE").await.is_none());
}

#[test]
fn pairing_test__generate_code_generates_6_character_code_by_default() {
    assert_eq!(generate_code(6).len(), 6);
}

#[test]
fn pairing_test__generate_code_generates_code_with_custom_length() {
    assert_eq!(generate_code(8).len(), 8);
    assert_eq!(generate_code(4).len(), 4);
}

#[test]
fn pairing_test__generate_code_uses_only_allowed_characters() {
    let alphabet = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    for _ in 0..100 {
        assert!(generate_code(6).chars().all(|c| alphabet.contains(c)));
    }
}

#[test]
fn pairing_test__generate_code_generates_unique_codes_cryptographic_randomness() {
    let codes: std::collections::HashSet<String> = (0..1000).map(|_| generate_code(6)).collect();
    assert_eq!(codes.len(), 1000);
}

#[test]
fn pairing_test__generate_code_excludes_ambiguous_characters_o_0_i_1_l() {
    for _ in 0..100 {
        let code = generate_code(6);
        assert!(!code.contains(['O', '0', 'I', '1', 'L']), "{code}");
    }
}

#[tokio::test]
async fn pairing_test__sealed_claims_v2_stores_and_fetches_a_sealed_blob_by_lookup_key() {
    let p = pairing();
    let key = "a".repeat(64);
    p.store_sealed(&key, "c2VhbGVk").await;
    assert_eq!(p.fetch_sealed(&key).await.unwrap(), b"c2VhbGVk");
}

#[tokio::test]
async fn pairing_test__sealed_claims_v2_returns_not_found_for_an_unknown_lookup_key() {
    assert!(pairing().fetch_sealed(&"b".repeat(64)).await.is_none());
}

#[tokio::test]
async fn pairing_test__sealed_claims_v2_deletes_a_sealed_blob() {
    let p = pairing();
    let key = "c".repeat(64);
    p.store_sealed(&key, "c2VhbGVk").await;
    p.delete_sealed(&key).await;
    assert!(p.fetch_sealed(&key).await.is_none());
}

#[tokio::test]
async fn pairing_test__sealed_claims_v2_v1_and_v2_namespaces_do_not_collide() {
    let p = pairing();
    let key = "d".repeat(64);
    p.store_sealed(&key, "sealed-value").await;
    assert!(p.get_claim(&key).await.is_none());
}

#[tokio::test]
async fn pairing_test__memory_entries_expire_by_the_clock() {
    let clock = Arc::new(FixedClock::new(chrono::Utc::now()));
    let p = Pairing::new(None, clock.clone());
    let key = "e".repeat(64);
    p.store_sealed(&key, "x").await;
    clock.advance(chrono::Duration::seconds(299));
    assert!(p.fetch_sealed(&key).await.is_some());
    clock.advance(chrono::Duration::seconds(1));
    assert!(p.fetch_sealed(&key).await.is_none());
}

// ── pairing/handler_test.exs ─────────────────────────────────────────────────

#[tokio::test]
async fn handler_test__post_pairing_claim_creates_a_claim_and_returns_claim_code() {
    let relay = TestRelay::new().await;
    let resp = post_claim(&relay, json!({"node_addr": node_addr()})).await;
    assert_eq!(resp.status, 200);
    let code = resp.json()["claim_code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 6);
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
}

#[tokio::test]
async fn handler_test__post_pairing_claim_returns_400_when_node_addr_is_missing() {
    let relay = TestRelay::new().await;
    let resp = post_claim(&relay, json!({})).await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.json()["error"], "Validation error");
    assert!(
        resp.json()["message"]
            .as_str()
            .unwrap()
            .contains("node_addr is required")
    );
}

#[tokio::test]
async fn handler_test__post_pairing_claim_returns_400_when_node_addr_is_not_valid_json() {
    let relay = TestRelay::new().await;
    let resp = post_claim(&relay, json!({"node_addr": "not-valid-json"})).await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.json()["error"], "Validation error");
    assert_eq!(resp.json()["message"], "node_addr must be valid JSON");
}

#[tokio::test]
async fn handler_test__post_pairing_claim_validates_node_addr_types() {
    let relay = TestRelay::new().await;
    for (value, message) in [
        (json!(null), "node_addr is required"),
        (json!(""), "node_addr is required"),
        (json!(5), "node_addr must be a string"),
        (json!(false), "node_addr must be a string"),
        (json!({"a": 1}), "node_addr must be a string"),
        (json!("1e999"), ""),
    ] {
        let resp = post_claim(&relay, json!({ "node_addr": value })).await;
        if message.is_empty() {
            assert_eq!(resp.status, 200, "{value}");
        } else {
            assert_eq!(resp.status, 400, "{value}");
            assert_eq!(resp.json()["message"], message, "{value}");
        }
    }
}

#[tokio::test]
async fn handler_test__post_pairing_claim_an_unparsed_body_is_a_500() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/pairing/claim")
                .header("content-type", "application/octet-stream")
                .body(Body::from("x"))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, 500);
}

#[tokio::test]
async fn handler_test__get_pairing_claim_returns_node_addr_for_valid_code() {
    let relay = TestRelay::new().await;
    let claim = relay
        .state
        .pairing
        .create_claim(&node_addr(), ClaimOpts::default())
        .await;
    let resp = relay.get(&format!("/pairing/claim/{}", claim.code)).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.json()["node_addr"], node_addr());
    assert_eq!(resp.headers["access-control-allow-origin"], "*");
    assert_eq!(resp.headers["cache-control"], "private, no-store");
}

#[tokio::test]
async fn handler_test__get_pairing_claim_returns_404_for_non_existent_code() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/pairing/claim/NONEXISTENT").await;
    assert_eq!(resp.status, 404);
    assert_eq!(
        resp.text(),
        r#"{"error":"Not found","message":"Claim code not found or expired"}"#
    );
}

#[tokio::test]
async fn handler_test__get_pairing_claim_returns_404_for_expired_code_ets_fallback() {
    let relay = TestRelay::new().await;
    let now = chrono::Utc::now().timestamp();
    relay
        .state
        .pairing
        .memory()
        .insert("pairing:EXPIRE", node_addr().as_bytes(), now - 10);
    let resp = relay.get("/pairing/claim/EXPIRE").await;
    assert_eq!(resp.status, 404);
    assert_eq!(resp.json()["error"], "Not found");
}

#[tokio::test]
async fn handler_test__get_pairing_claim_normalizes_code_case_insensitive() {
    let relay = TestRelay::new().await;
    relay
        .state
        .pairing
        .create_claim(
            &node_addr(),
            ClaimOpts {
                ttl_seconds: None,
                code: Some("ABCDEF".into()),
            },
        )
        .await;
    let resp = relay.get("/pairing/claim/abcdef").await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.json()["node_addr"], node_addr());
}

#[tokio::test]
async fn handler_test__delete_pairing_claim_deletes_existing_claim_and_returns_204() {
    let relay = TestRelay::new().await;
    let claim = relay
        .state
        .pairing
        .create_claim(&node_addr(), ClaimOpts::default())
        .await;
    let path = format!("/pairing/claim/{}", claim.code);
    let resp = send(&relay, Method::DELETE, &path, None).await;
    assert_eq!(resp.status, 204);
    assert!(resp.body.is_empty());
    assert_eq!(relay.get(&path).await.status, 404);
}

#[tokio::test]
async fn handler_test__delete_pairing_claim_returns_204_even_for_non_existent_claim_idempotent() {
    let relay = TestRelay::new().await;
    let resp = send(&relay, Method::DELETE, "/pairing/claim/NONEXISTENT", None).await;
    assert_eq!(resp.status, 204);
}

#[tokio::test]
async fn handler_test__delete_pairing_claim_is_rate_limited_after_30_requests_from_the_same_caller()
{
    let relay = TestRelay::new().await;
    for _ in 0..30 {
        let resp = send(&relay, Method::DELETE, "/pairing/claim/NONEXISTENT", None).await;
        assert_eq!(resp.status, 204);
    }
    let resp = send(&relay, Method::DELETE, "/pairing/claim/NONEXISTENT", None).await;
    assert_eq!(resp.status, 429);
    assert_eq!(resp.headers["retry-after"], "60");
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_stores_a_valid_sealed_claim() {
    let relay = TestRelay::new().await;
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": "a".repeat(64), "sealed": "c2VhbGVk"})),
    )
    .await;
    assert_eq!(resp.status, 204);
    assert!(resp.body.is_empty());
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_rejects_a_lookup_key_that_is_not_64_hex_characters() {
    let relay = TestRelay::new().await;
    for bad in ["short".to_owned(), "z".repeat(64), "a".repeat(63)] {
        let resp = send(
            &relay,
            Method::POST,
            "/pairing/v2/claim",
            Some(json!({"lookup_key": bad, "sealed": "c2VhbGVk"})),
        )
        .await;
        assert_eq!(resp.status, 400, "{bad}");
        assert_eq!(
            resp.json()["message"],
            "lookup_key must be 64 lowercase hex characters"
        );
    }
    // The pattern is anchored with \z: a trailing newline is not a match.
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": format!("{}\n", "a".repeat(64)), "sealed": "x"})),
    )
    .await;
    assert_eq!(resp.status, 400);
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"sealed": "x"})),
    )
    .await;
    assert_eq!(resp.json()["message"], "lookup_key is required");
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_rejects_a_missing_or_oversized_sealed_blob() {
    let relay = TestRelay::new().await;
    let key = "a".repeat(64);
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({ "lookup_key": key })),
    )
    .await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.json()["message"], "sealed is required");
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": ""})),
    )
    .await;
    assert_eq!(resp.json()["message"], "sealed is required");
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": "x".repeat(8193)})),
    )
    .await;
    assert_eq!(resp.status, 400);
    assert_eq!(resp.json()["message"], "sealed exceeds 8192 bytes");
    let resp = send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": "x".repeat(8192)})),
    )
    .await;
    assert_eq!(resp.status, 204);
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_fetches_a_stored_sealed_claim() {
    let relay = TestRelay::new().await;
    let key = "b".repeat(64);
    send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": "c2VhbGVk"})),
    )
    .await;
    let resp = relay.get(&format!("/pairing/v2/claim/{key}")).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.text(), r#"{"sealed":"c2VhbGVk"}"#);
    assert_eq!(resp.headers["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_returns_not_found_for_an_unknown_lookup_key() {
    let relay = TestRelay::new().await;
    let resp = relay
        .get(&format!("/pairing/v2/claim/{}", "c".repeat(64)))
        .await;
    assert_eq!(resp.status, 404);
    assert_eq!(resp.json()["error"], "Not found");
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_get_and_delete_validate_the_lookup_key() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/pairing/v2/claim/short").await;
    assert_eq!(resp.status, 400);
    assert_eq!(
        resp.text(),
        r#"{"error":"Validation error","message":"lookup_key must be 64 lowercase hex characters"}"#
    );
    let resp = send(&relay, Method::DELETE, "/pairing/v2/claim/short", None).await;
    assert_eq!(resp.status, 400);
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_deletes_a_sealed_claim() {
    let relay = TestRelay::new().await;
    let key = "d".repeat(64);
    send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": "c2VhbGVk"})),
    )
    .await;
    let path = format!("/pairing/v2/claim/{key}");
    assert_eq!(send(&relay, Method::DELETE, &path, None).await.status, 204);
    assert_eq!(relay.get(&path).await.status, 404);
}

#[tokio::test]
async fn handler_test__v2_sealed_claims_a_sealed_blob_is_encoded_as_jason_does() {
    let relay = TestRelay::new().await;
    let key = "f".repeat(64);
    send(
        &relay,
        Method::POST,
        "/pairing/v2/claim",
        Some(json!({"lookup_key": key, "sealed": "a/b\u{1f}\u{7f}\"\\\n\u{2028}é"})),
    )
    .await;
    let resp = relay.get(&format!("/pairing/v2/claim/{key}")).await;
    assert_eq!(
        resp.text(),
        "{\"sealed\":\"a/b\\u001F\u{7f}\\\"\\\\\\n\u{2028}é\"}"
    );
}

#[tokio::test]
async fn handler_test__delete_pairing_v2_claim_lookup_key_is_rate_limited_after_30_requests_from_the_same_caller()
 {
    let relay = TestRelay::new().await;
    let path = format!("/pairing/v2/claim/{}", "e".repeat(64));
    for _ in 0..30 {
        assert_eq!(send(&relay, Method::DELETE, &path, None).await.status, 204);
    }
    let resp = send(&relay, Method::DELETE, &path, None).await;
    assert_eq!(resp.status, 429);
    assert_eq!(resp.headers["retry-after"], "60");
}

#[tokio::test]
async fn handler_test__full_pairing_flow_complete_flow_create_get_delete() {
    let relay = TestRelay::new().await;
    let created = post_claim(&relay, json!({"node_addr": node_addr()})).await;
    assert_eq!(created.status, 200);
    let code = created.json()["claim_code"].as_str().unwrap().to_owned();
    let path = format!("/pairing/claim/{code}");
    let got = relay.get(&path).await;
    assert_eq!(got.status, 200);
    assert_eq!(got.json()["node_addr"], node_addr());
    assert_eq!(send(&relay, Method::DELETE, &path, None).await.status, 204);
    assert_eq!(relay.get(&path).await.status, 404);
}

// ── pairing_cors_test.exs ────────────────────────────────────────────────────

#[tokio::test]
async fn pairing_cors_test__get_pairing_claim_code_sends_an_access_control_allow_origin_header_so_browsers_can_read_it()
 {
    let relay = TestRelay::new().await;
    let resp = relay.get("/pairing/claim/NOSUCHCODE").await;
    assert!(resp.headers.contains_key("access-control-allow-origin"));
}

#[tokio::test]
async fn pairing_cors_test__options_pairing_claim_code_answers_the_preflight() {
    let relay = TestRelay::new().await;
    for path in [
        "/pairing/claim/NOSUCHCODE".to_owned(),
        format!("/pairing/v2/claim/{}", "a".repeat(64)),
    ] {
        let resp = send(&relay, Method::OPTIONS, &path, None).await;
        assert_eq!(resp.status, 204);
        assert!(resp.body.is_empty());
        assert_eq!(resp.headers["access-control-allow-origin"], "*");
        assert_eq!(resp.headers["access-control-allow-methods"], "GET, DELETE");
    }
}

#[tokio::test]
async fn pairing_cors_test__a_preflight_with_an_origin_gets_corsicas_answer() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::options("/pairing/claim/NOSUCHCODE")
                .header("origin", "https://player.example")
                .header("access-control-request-method", "DELETE")
                .body(Body::empty())
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.headers["access-control-allow-methods"],
        "GET,POST,PUT,DELETE,OPTIONS"
    );
}

#[tokio::test]
async fn pairing_cors_test__a_post_with_an_origin_gets_the_wildcard() {
    let relay = TestRelay::new().await;
    let resp = relay
        .request(
            Request::post("/pairing/claim")
                .header("content-type", "application/json")
                .header("origin", "https://player.example")
                .body(Body::from(json!({"node_addr": node_addr()}).to_string()))
                .unwrap(),
        )
        .await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.headers["access-control-allow-origin"], "*");
}

// ── rate limits, metrics ─────────────────────────────────────────────────────

fn from_peer(mut req: Request<Body>, ip: &str) -> Request<Body> {
    let addr: SocketAddr = format!("{ip}:4000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

fn claim_request(ip: &str) -> Request<Body> {
    from_peer(
        Request::post("/pairing/claim")
            .header("content-type", "application/json")
            .body(Body::from(json!({"node_addr": node_addr()}).to_string()))
            .unwrap(),
        ip,
    )
}

#[tokio::test]
async fn claim_rate_limited_per_ip() {
    let relay = TestRelay::new().await;
    for _ in 0..10 {
        assert_eq!(
            relay.request(claim_request("203.0.113.7")).await.status,
            200
        );
    }
    let resp = relay.request(claim_request("203.0.113.7")).await;
    assert_eq!(resp.status, 429);
    assert_eq!(resp.headers["retry-after"], "60");
    assert_eq!(
        resp.text(),
        r#"{"error":"rate_limited","message":"Too many requests. Please try again later.","retry_after":60}"#
    );
    // Another caller has its own budget.
    assert_eq!(
        relay.request(claim_request("203.0.113.8")).await.status,
        200
    );
    // The budget is shared by the pairing routes of one caller (the lookups
    // allow 30 in the same window, so 10 requests are already counted).
    let lookup = from_peer(
        Request::get("/pairing/claim/NOSUCH")
            .body(Body::empty())
            .unwrap(),
        "203.0.113.7",
    );
    assert_eq!(relay.request(lookup).await.status, 404);
    let metrics = relay.get("/metrics").await.text();
    assert!(
        metrics.contains("metadata_relay_rate_limited_total 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("metadata_relay_pairing_requests_total"),
        "{metrics}"
    );
}

#[tokio::test]
async fn get_claim_rate_limit_is_30_a_minute_and_the_429_is_readable_by_browsers() {
    let relay = TestRelay::new().await;
    for _ in 0..30 {
        assert_eq!(relay.get("/pairing/claim/NOSUCH").await.status, 404);
    }
    let resp = relay.get("/pairing/claim/NOSUCH").await;
    assert_eq!(resp.status, 429);
    assert_eq!(resp.headers["access-control-allow-origin"], "*");
}

// ── Redis ────────────────────────────────────────────────────────────────────

fn unique(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    format!(
        "{prefix}{}x{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    )
}

async fn ttl(url: &str, key: &str) -> i64 {
    let client = redis::Client::open(url).unwrap();
    let mut conn = client.get_multiplexed_async_connection().await.unwrap();
    redis::cmd("TTL")
        .arg(key)
        .query_async(&mut conn)
        .await
        .unwrap()
}

#[tokio::test]
async fn redis_value_is_raw_node_addr() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let relay = TestRelay::new().await;
    let handle = RedisHandle::from_url(&url).unwrap();
    let app = app_with(
        &relay,
        Pairing::new(Some(handle.clone()), Arc::new(SystemClock)),
    );
    let (status, body) = call(&app, claim_request("203.0.113.9")).await;
    assert_eq!(status, 200);
    let code = serde_json::from_slice::<Value>(&body).unwrap()["claim_code"]
        .as_str()
        .unwrap()
        .to_owned();
    let key = format!("pairing:{code}");
    assert_eq!(
        handle.get_raw(&key).await.unwrap().unwrap(),
        node_addr().as_bytes()
    );
    let remaining = ttl(&url, &key).await;
    assert!((1..=300).contains(&remaining), "{remaining}");

    let (status, body) = call(
        &app,
        Request::get(format!("/pairing/claim/{}", code.to_lowercase()))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["node_addr"],
        node_addr()
    );

    let (status, _) = call(
        &app,
        Request::delete(format!("/pairing/claim/{code}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 204);
    assert!(handle.get_raw(&key).await.unwrap().is_none());
}

#[tokio::test]
async fn redis_sealed_value_is_raw_under_the_v2_key() {
    let Some(redis) = OwnRedis::start().await else {
        return;
    };
    let url = redis.url();
    let relay = TestRelay::new().await;
    let handle = RedisHandle::from_url(&url).unwrap();
    let app = app_with(
        &relay,
        Pairing::new(Some(handle.clone()), Arc::new(SystemClock)),
    );
    let lookup_key = format!("{:0>64}", unique("a").replace('x', "b"));
    let (status, _) = call(
        &app,
        Request::post("/pairing/v2/claim")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"lookup_key": lookup_key, "sealed": "c2VhbGVk"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, 204);
    let key = format!("pairing:v2:{lookup_key}");
    assert_eq!(handle.get_raw(&key).await.unwrap().unwrap(), b"c2VhbGVk");
    let remaining = ttl(&url, &key).await;
    assert!((1..=300).contains(&remaining), "{remaining}");
    // A value an Elixir relay wrote is served as is.
    handle.setex_raw(&key, 60, b"from-elixir").await.unwrap();
    let (status, body) = call(
        &app,
        Request::get(format!("/pairing/v2/claim/{lookup_key}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body, br#"{"sealed":"from-elixir"}"#);
    handle.del(&key).await.unwrap();
}

#[tokio::test]
async fn pairing_survives_redis_outage() {
    // Nothing listens on port 1.
    let closed = RedisHandle::new(&RedisOpts {
        host: "127.0.0.1".into(),
        port: 1,
        password: None,
    })
    .unwrap();
    let relay = TestRelay::new().await;
    let app = app_with(&relay, Pairing::new(Some(closed), Arc::new(SystemClock)));
    let (status, body) = call(&app, claim_request("203.0.113.10")).await;
    assert_eq!(status, 200);
    let code = serde_json::from_slice::<Value>(&body).unwrap()["claim_code"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, body) = call(
        &app,
        Request::get(format!("/pairing/claim/{code}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["node_addr"],
        node_addr()
    );
    let (status, _) = call(
        &app,
        Request::delete(format!("/pairing/claim/{code}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = call(
        &app,
        Request::get(format!("/pairing/claim/{code}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, 404);
}

// ── Redis lost mid-run (final review I2, M1) ─────────────────────────────────

const OUTAGE_BOUND: std::time::Duration = std::time::Duration::from_millis(1500);

async fn timed<T>(what: &str, fut: impl Future<Output = T>) -> T {
    let started = std::time::Instant::now();
    let out = fut.await;
    let took = started.elapsed();
    assert!(
        took < OUTAGE_BOUND,
        "{what} took {took:?} during the outage"
    );
    out
}

fn sealed_key(n: u32) -> String {
    format!("{n:0>64}")
}

/// Store, fetch and delete against a Redis that stopped answering, for longer
/// than the breaker stays open.
async fn pairing_answers_from_memory(pairing: &Pairing) {
    let started = std::time::Instant::now();
    let mut n = 1000;
    while started.elapsed() < mydia_relay::cache::redis::BREAKER_OPEN_FOR * 2 {
        let claim = timed("create", pairing.create_claim("addr", ClaimOpts::default())).await;
        assert_eq!(
            timed("get", pairing.get_claim(&claim.code))
                .await
                .as_deref(),
            Some(&b"addr"[..])
        );
        timed("delete", pairing.delete_claim(&claim.code)).await;
        assert_eq!(
            timed("get deleted", pairing.get_claim(&claim.code)).await,
            None
        );
        let key = sealed_key(n);
        timed("store sealed", pairing.store_sealed(&key, "c2VhbGVk")).await;
        assert_eq!(
            timed("fetch sealed", pairing.fetch_sealed(&key))
                .await
                .as_deref(),
            Some(&b"c2VhbGVk"[..])
        );
        n += 1;
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

#[tokio::test]
async fn redis_killed_after_warm_up_pairing_falls_back_fast_and_recovers_cleanly() {
    let Some(mut server) = OwnRedis::start().await else {
        return;
    };
    let handle = RedisHandle::from_url(&server.url()).unwrap();
    let pairing = Pairing::new(Some(handle.clone()), Arc::new(SystemClock));
    // Warm: two sealed claims in Redis, saved so they survive the restart.
    pairing.store_sealed(&sealed_key(1), "consumed").await;
    pairing.store_sealed(&sealed_key(2), "kept").await;
    assert!(
        handle
            .get_raw(&format!("pairing:v2:{}", sealed_key(1)))
            .await
            .unwrap()
            .is_some()
    );
    server.save().await;

    server.kill();
    pairing_answers_from_memory(&pairing).await;
    // During the outage: one claim consumed (its DEL fails), one created.
    timed(
        "delete during outage",
        pairing.delete_sealed(&sealed_key(1)),
    )
    .await;
    timed(
        "store during outage",
        pairing.store_sealed(&sealed_key(3), "outage"),
    )
    .await;

    server.restart().await;
    // Redis holds sealed 1 and 2 again; wait until the handle reads it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while pairing.fetch_sealed(&sealed_key(2)).await.as_deref() != Some(&b"kept"[..]) {
        assert!(
            std::time::Instant::now() < deadline,
            "pairing never went back to Redis"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    // The consumed claim stays gone, and its Redis copy is deleted at last.
    assert_eq!(pairing.fetch_sealed(&sealed_key(1)).await, None);
    assert_eq!(
        handle
            .get_raw(&format!("pairing:v2:{}", sealed_key(1)))
            .await
            .unwrap(),
        None
    );
    assert_eq!(pairing.fetch_sealed(&sealed_key(1)).await, None);
    // The claim stored in memory during the outage is still found.
    assert_eq!(
        pairing.fetch_sealed(&sealed_key(3)).await.as_deref(),
        Some(&b"outage"[..])
    );
    // A new claim under a tombstoned key is visible again.
    pairing.store_sealed(&sealed_key(1), "fresh").await;
    assert_eq!(
        pairing.fetch_sealed(&sealed_key(1)).await.as_deref(),
        Some(&b"fresh"[..])
    );
}

#[tokio::test]
async fn redis_hung_after_warm_up_pairing_falls_back_fast() {
    let Some(server) = OwnRedis::start().await else {
        return;
    };
    let handle = RedisHandle::from_url(&server.url()).unwrap();
    let pairing = Pairing::new(Some(handle), Arc::new(SystemClock));
    pairing.store_sealed(&sealed_key(1), "warm").await;
    server.cmd(&["CLIENT", "PAUSE", "6000", "ALL"]).await;
    pairing_answers_from_memory(&pairing).await;
}

#[tokio::test]
async fn an_oversized_node_addr_is_refused() {
    let relay = TestRelay::new().await;
    let body = |size: usize| {
        let addr = serde_json::to_string(&"x".repeat(size)).unwrap();
        serde_json::json!({"node_addr": addr})
    };
    let resp = post_claim(&relay, body(9000)).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    let resp = post_claim(&relay, body(1000)).await;
    assert!(resp.status.is_success());
}
