//! `test/metadata_relay/tvdb/{auth,client,handler}_test.exs`, and one test per
//! TVDB route, through the full app (cache and proxy rate limit included).
//! The Elixir tests swap the HTTP adapter; these run against the stub
//! upstream, which serves `POST /login` and the v4 paths at its root.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::StatusCode;
use base64::Engine;
use bytes::Bytes;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_core::clock::{Clock, FixedClock};
use mydia_relay::jobs::Jobs;
use mydia_relay::proxy::tvdb::client_get;
use mydia_relay::proxy::tvdb_auth::{TvdbAuth, TvdbError, parse_token_expiry, refresh_delay};
use mydia_relay::register_jobs;
use serde_json::{Value, json};
use support::TestRelay;

const KEY: &str = "test_api_key_12345";

/// `TVDBHelpers.create_test_token/1`, relative to `now`.
fn token_at(now: DateTime<Utc>, expires_in_seconds: i64) -> String {
    let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
    let exp = now.timestamp() + expires_in_seconds;
    format!(
        "{}.{}.{}",
        b64(r#"{"alg":"HS256","typ":"JWT"}"#),
        b64(&format!(r#"{{"exp":{exp},"sub":"test"}}"#)),
        b64("test_signature"),
    )
}

fn json_answer(status: u16, body: &Value) -> (u16, Vec<(String, String)>, Bytes) {
    (
        status,
        vec![("content-type".into(), "application/json".into())],
        Bytes::from(body.to_string()),
    )
}

/// Registers a JSON answer at `method path_and_query`.
fn stub(relay: &TestRelay, method: &str, path: &str, status: u16, body: &Value) {
    let body = body.clone();
    relay
        .upstream
        .on_fn(method, path, move |_| json_answer(status, &body));
}

fn login_ok(relay: &TestRelay, token: &str) {
    stub(
        relay,
        "POST",
        "/login",
        200,
        &json!({"data": {"token": token}}),
    );
}

fn login_failure(relay: &TestRelay, status: u16, message: &str) {
    stub(relay, "POST", "/login", status, &json!({"error": message}));
}

fn seen(relay: &TestRelay, method: &str) -> Vec<String> {
    relay
        .upstream
        .requests()
        .into_iter()
        .filter(|r| r.method == method)
        .map(|r| r.path_and_query)
        .collect()
}

/// A relay with a started `TVDB.Auth` (the login answers with a fresh token).
async fn relay() -> (TestRelay, String) {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    let token = token_at(Utc::now(), 30 * 24 * 3600);
    login_ok(&relay, &token);
    relay.state.tvdb_auth.start().await.unwrap();
    (relay, token)
}

/// An Auth process of its own, on a clock the test moves.
fn auth_on(relay: &TestRelay, key: Option<&str>, clock: &Arc<FixedClock>) -> TvdbAuth {
    TvdbAuth::new(
        key.map(str::to_owned),
        relay.state.upstreams.tvdb.clone(),
        clock.clone(),
    )
}

fn clock() -> Arc<FixedClock> {
    // Whole seconds, as a JWT's `exp` is.
    Arc::new(FixedClock::new(
        DateTime::from_timestamp(Utc::now().timestamp(), 0).unwrap(),
    ))
}

// ---- auth_test: start_link/1 ----

#[tokio::test]
async fn auth_test__starts_successfully_with_valid_authentication() {
    let relay = TestRelay::new().await;
    let clock = clock();
    let token = token_at(clock.now(), 30 * 24 * 3600);
    login_ok(&relay, &token);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    assert_eq!(auth.token().await.unwrap(), token);
    let logins = relay.upstream.requests();
    assert_eq!(logins.len(), 1);
    assert_eq!(logins[0].method, "POST");
    assert_eq!(logins[0].path_and_query, "/login");
    let body: Value = serde_json::from_slice(&logins[0].body).unwrap();
    assert_eq!(body, json!({"apikey": KEY}));
}

#[tokio::test]
async fn auth_test__fails_to_start_with_authentication_failure() {
    let relay = TestRelay::new().await;
    login_failure(&relay, 401, "Invalid API key");
    let auth = auth_on(&relay, Some(KEY), &clock());
    let err = auth.start().await.unwrap_err();
    assert_eq!(
        err.inspect(),
        r#"{:authentication_failed, {:http_error, 401, %{"error" => "Invalid API key"}}}"#
    );
    match err {
        TvdbError::AuthenticationFailed(inner) => match *inner {
            TvdbError::Http { status, body } => {
                assert_eq!(status, 401);
                assert_eq!(body, json!({"error": "Invalid API key"}));
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
    // The process never started: a call to it has no one to answer.
    assert!(matches!(auth.token().await, Err(TvdbError::NotRunning)));
}

#[tokio::test]
async fn auth_test__fails_to_start_with_network_error() {
    // The Elixir test has no body; this is what it names: a login that never
    // connects stops the start.
    let relay = TestRelay::with_env(&[("RELAY_UPSTREAM_TVDB_URL", "http://127.0.0.1:1")]).await;
    let auth = TvdbAuth::new(
        Some(KEY.into()),
        relay.state.upstreams.tvdb.clone(),
        clock(),
    );
    let err = auth.start().await.unwrap_err();
    assert_eq!(
        err.inspect(),
        "{:authentication_failed, %Req.TransportError{reason: :econnrefused}}"
    );
}

// ---- auth_test: get_token/0 ----

#[tokio::test]
async fn auth_test__get_token_returns_the_cached_token_and_the_same_one_every_time() {
    let relay = TestRelay::new().await;
    let clock = clock();
    let token = token_at(clock.now(), 30 * 24 * 3600);
    login_ok(&relay, &token);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    for _ in 0..3 {
        assert_eq!(auth.token().await.unwrap(), token);
    }
    assert_eq!(relay.upstream.requests().len(), 1);
}

// ---- auth_test: refresh_token/0 ----

#[tokio::test]
async fn auth_test__refresh_token_successfully_refreshes_the_token() {
    let relay = TestRelay::new().await;
    let clock = clock();
    let initial = token_at(clock.now(), 30 * 24 * 3600);
    login_ok(&relay, &initial);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    assert_eq!(auth.token().await.unwrap(), initial);

    let new = token_at(clock.now(), 31 * 24 * 3600);
    login_ok(&relay, &new);
    assert_eq!(auth.refresh_token().await.unwrap(), new);
    assert_eq!(auth.token().await.unwrap(), new);
    // One refresh waits, the earliest (R41: Elixir adds a timer per refresh).
    assert_eq!(
        auth.scheduled(),
        vec![clock.now() + TimeDelta::days(30) - TimeDelta::hours(1)]
    );
}

#[tokio::test]
async fn refresh_timers_are_deduplicated_keeping_the_earliest() {
    let relay = TestRelay::new().await;
    let clock = clock();
    login_ok(&relay, &token_at(clock.now(), 30 * 24 * 3600));
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    let first = clock.now() + TimeDelta::days(30) - TimeDelta::hours(1);
    // Later tokens keep the earlier timer; many refreshes add nothing.
    login_ok(&relay, &token_at(clock.now(), 40 * 24 * 3600));
    for _ in 0..5 {
        auth.refresh_token().await.unwrap();
    }
    assert_eq!(auth.scheduled(), vec![first]);
    // An earlier one replaces it.
    login_ok(&relay, &token_at(clock.now(), 2 * 24 * 3600));
    auth.refresh_token().await.unwrap();
    assert_eq!(
        auth.scheduled(),
        vec![clock.now() + TimeDelta::days(2) - TimeDelta::hours(1)]
    );
    // When it falls due, the refresh runs once and schedules the next one.
    login_ok(&relay, &token_at(clock.now(), 30 * 24 * 3600));
    clock.advance(TimeDelta::days(2));
    let before = seen(&relay, "POST").len();
    auth.run_due().await;
    assert_eq!(seen(&relay, "POST").len(), before + 1);
    assert_eq!(auth.scheduled().len(), 1);
}

#[tokio::test]
async fn auth_test__refresh_token_handles_refresh_failure_gracefully() {
    let relay = TestRelay::new().await;
    let clock = clock();
    login_ok(&relay, &token_at(clock.now(), 30 * 24 * 3600));
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();

    login_failure(&relay, 500, "Server error");
    match auth.refresh_token().await {
        Err(TvdbError::Http { status: 500, .. }) => {}
        other => panic!("{other:?}"),
    }
    // The process survives, without a token: requests then send `Bearer `.
    assert_eq!(auth.token().await.unwrap(), "");
}

// ---- auth_test: automatic token refresh scheduling ----

#[tokio::test]
async fn auth_test__automatic_token_refresh_schedules_refresh_before_token_expiration() {
    let relay = TestRelay::new().await;
    let clock = clock();
    let short = token_at(clock.now(), 2);
    login_ok(&relay, &short);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    assert_eq!(auth.token().await.unwrap(), short);
    // Already inside the last hour: refresh in a minute.
    assert_eq!(auth.scheduled(), vec![clock.now() + TimeDelta::minutes(1)]);
}

#[tokio::test]
async fn auth_test__automatic_token_refresh_runs_when_it_falls_due_and_retries_after_a_failure() {
    let relay = TestRelay::new().await;
    let clock = clock();
    login_ok(&relay, &token_at(clock.now(), 2));
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();

    // Not due yet: nothing happens.
    clock.advance(TimeDelta::seconds(59));
    auth.run_due().await;
    assert_eq!(relay.upstream.requests().len(), 1);

    // Due: logs in again, and schedules the next one.
    let issued = clock.now();
    let next = token_at(issued, 30 * 24 * 3600);
    login_ok(&relay, &next);
    clock.advance(TimeDelta::seconds(1));
    auth.run_due().await;
    assert_eq!(relay.upstream.requests().len(), 2);
    assert_eq!(auth.token().await.unwrap(), next);
    // An hour before the new token expires.
    assert_eq!(
        auth.scheduled(),
        vec![issued + TimeDelta::days(30) - TimeDelta::hours(1)]
    );

    // A failed scheduled refresh drops the token and tries again in five
    // minutes.
    login_failure(&relay, 500, "down");
    clock.advance(TimeDelta::days(30));
    auth.run_due().await;
    assert_eq!(auth.token().await.unwrap(), "");
    assert_eq!(auth.scheduled(), vec![clock.now() + TimeDelta::minutes(5)]);
}

// ---- auth_test: JWT token parsing ----

#[tokio::test]
async fn auth_test__jwt_token_parsing_correctly_parses_expiration_from_valid_jwt() {
    let now = Utc::now();
    let exp = parse_token_expiry(&token_at(now, 3600), now);
    assert_eq!(exp.timestamp(), now.timestamp() + 3600);

    let relay = TestRelay::new().await;
    let clock = clock();
    let token = token_at(clock.now(), 3600);
    login_ok(&relay, &token);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    assert_eq!(auth.token().await.unwrap(), token);
}

#[tokio::test]
async fn auth_test__jwt_token_parsing_handles_malformed_jwt_gracefully() {
    let relay = TestRelay::new().await;
    let clock = clock();
    let malformed = "not.a.valid.jwt.token";
    login_ok(&relay, malformed);
    let auth = auth_on(&relay, Some(KEY), &clock);
    auth.start().await.unwrap();
    assert_eq!(auth.token().await.unwrap(), malformed);
    // The default expiry: thirty days.
    assert_eq!(
        auth.scheduled(),
        vec![clock.now() + TimeDelta::days(30) - TimeDelta::hours(1)]
    );
}

#[test]
fn auth_test__jwt_token_parsing_reads_only_a_three_part_token_with_an_exp() {
    let now = Utc::now();
    let thirty = now + TimeDelta::days(30);
    let b64 = |s: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
    for token in [
        String::new(),
        "a.b".to_owned(),
        "a.!!!.c".to_owned(),
        format!("h.{}.s", b64("not json")),
        format!("h.{}.s", b64(r#"{"sub":"x"}"#)),
        format!("h.{}.s", b64("[1]")),
        format!("h.{}.s", b64(r#"{"exp":"soon"}"#)),
        // Padding is refused (`padding: false`).
        format!("h.{}=.s", b64(r#"{"exp":1}"#)),
    ] {
        assert_eq!(parse_token_expiry(&token, now), thirty, "{token}");
    }
    assert_eq!(
        parse_token_expiry(&format!("h.{}.s", b64(r#"{"exp":1700000000}"#)), now).timestamp(),
        1_700_000_000
    );
}

#[test]
fn auth_test__refresh_delay_is_an_hour_before_expiry_or_a_minute() {
    let now = Utc::now();
    assert_eq!(
        refresh_delay(now + TimeDelta::hours(3), now),
        TimeDelta::hours(2)
    );
    assert_eq!(
        refresh_delay(now + TimeDelta::hours(1), now),
        TimeDelta::minutes(1)
    );
    assert_eq!(
        refresh_delay(now - TimeDelta::hours(5), now),
        TimeDelta::minutes(1)
    );
}

// ---- auth_test: error handling ----

#[tokio::test]
async fn auth_test__error_handling_handles_missing_api_key() {
    let relay = TestRelay::new().await;
    login_ok(&relay, &token_at(Utc::now(), 3600));
    let auth = auth_on(&relay, None, &clock());
    let err = auth.start().await.unwrap_err();
    assert!(matches!(err, TvdbError::MissingKey));
    assert!(
        err.to_string()
            .contains("TVDB_API_KEY environment variable is not set")
    );
    assert!(relay.upstream.requests().is_empty());
}

#[tokio::test]
async fn auth_test__error_handling_handles_403_forbidden_response() {
    let relay = TestRelay::new().await;
    login_failure(&relay, 403, "Forbidden");
    let err = auth_on(&relay, Some(KEY), &clock())
        .start()
        .await
        .unwrap_err();
    assert_eq!(
        err.inspect(),
        r#"{:authentication_failed, {:http_error, 403, %{"error" => "Forbidden"}}}"#
    );
}

#[tokio::test]
async fn auth_test__error_handling_handles_500_server_error_response() {
    let relay = TestRelay::new().await;
    login_failure(&relay, 500, "Internal Server Error");
    let err = auth_on(&relay, Some(KEY), &clock())
        .start()
        .await
        .unwrap_err();
    assert_eq!(
        err.inspect(),
        r#"{:authentication_failed, {:http_error, 500, %{"error" => "Internal Server Error"}}}"#
    );
    // A login is a POST: Req does not retry it.
    assert_eq!(relay.upstream.requests().len(), 1);
}

#[tokio::test]
async fn auth_test__error_handling_handles_unexpected_response_format() {
    let relay = TestRelay::new().await;
    stub(
        &relay,
        "POST",
        "/login",
        200,
        &json!({"unexpected": "format"}),
    );
    let err = auth_on(&relay, Some(KEY), &clock())
        .start()
        .await
        .unwrap_err();
    assert_eq!(
        err.inspect(),
        r#"{:authentication_failed, {:http_error, 200, %{"unexpected" => "format"}}}"#
    );
}

// ---- client_test: new/1 ----

#[test]
fn client_test__new_returns_a_client_with_the_correct_base_url() {
    let config = mydia_relay::config::Config::from_env(|name| match name {
        "MYDIA_RELAY_ENV" => Some("test".into()),
        _ => None,
    })
    .unwrap();
    assert_eq!(config.upstream.tvdb, "https://api4.thetvdb.com/v4");
}

#[tokio::test]
async fn client_test__new_includes_the_bearer_token_and_json_headers() {
    let (relay, token) = relay().await;
    stub(&relay, "GET", "/search", 200, &json!({"data": []}));
    client_get(
        &relay.state.tvdb_auth,
        &relay.state.upstreams.tvdb,
        "/search",
    )
    .await
    .unwrap();
    let request = relay.upstream.requests().pop().unwrap();
    assert_eq!(
        request.headers["authorization"],
        format!("Bearer {token}").as_str()
    );
    assert_eq!(request.headers["accept"], "application/json");
    assert_eq!(request.headers["content-type"], "application/json");
}

// ---- client_test: get/2 ----

#[tokio::test]
async fn client_test__get_returns_successful_responses_and_passes_query_parameters() {
    let (relay, _) = relay().await;
    let search = json!({"data": [{"id": 123, "name": "Test Show"}]});
    stub(&relay, "GET", "/search?query=test", 200, &search);
    stub(&relay, "GET", "/search?query=test&year=2024", 200, &search);
    stub(
        &relay,
        "GET",
        "/series/123",
        200,
        &json!({"data": {"id": 123, "name": "Test Series"}}),
    );
    let get = |path: &'static str| {
        let relay = &relay;
        async move {
            client_get(&relay.state.tvdb_auth, &relay.state.upstreams.tvdb, path)
                .await
                .unwrap()
        }
    };
    let reply = get("/search?query=test").await;
    assert!(reply.ok);
    assert_eq!(
        serde_json::from_slice::<Value>(&reply.body).unwrap(),
        search
    );
    assert!(get("/search?query=test&year=2024").await.ok);
    let reply = get("/series/123").await;
    assert_eq!(
        serde_json::from_slice::<Value>(&reply.body).unwrap(),
        json!({"data": {"id": 123, "name": "Test Series"}})
    );
}

// ---- client_test: get/2 error handling and status codes ----

#[tokio::test]
async fn client_test__get_hands_back_non_2xx_answers_as_http_errors() {
    let (relay, _) = relay().await;
    for (path, status, body) in [
        ("/series/999999", 404, json!({"error": "Not found"})),
        (
            "/series/123",
            500,
            json!({"error": "Internal Server Error"}),
        ),
        ("/search", 429, json!({"error": "Too Many Requests"})),
        ("/test400", 400, json!({"error": "Bad Request"})),
        ("/test403", 403, json!({"error": "Forbidden"})),
    ] {
        stub(&relay, "GET", path, status, &body);
        let reply = client_get(&relay.state.tvdb_auth, &relay.state.upstreams.tvdb, path)
            .await
            .unwrap();
        assert!(!reply.ok, "{path}");
        assert_eq!(reply.status, status);
        assert_eq!(serde_json::from_slice::<Value>(&reply.body).unwrap(), body);
    }
}

#[tokio::test]
async fn client_test__get_treats_every_2xx_as_success() {
    let (relay, _) = relay().await;
    stub(&relay, "GET", "/test", 200, &json!({"status": "ok"}));
    stub(
        &relay,
        "GET",
        "/test201",
        201,
        &json!({"status": "created"}),
    );
    relay.upstream.on("GET", "/test204", 204, "");
    for (path, status, body) in [
        ("/test", 200, r#"{"status":"ok"}"#),
        ("/test201", 201, r#"{"status":"created"}"#),
        // `{:ok, nil}`-like: an empty body is an empty string.
        ("/test204", 204, r#""""#),
    ] {
        let reply = client_get(&relay.state.tvdb_auth, &relay.state.upstreams.tvdb, path)
            .await
            .unwrap();
        assert!(reply.ok, "{status}");
        assert_eq!(reply.status, 200);
        assert_eq!(String::from_utf8(reply.body).unwrap(), body);
    }
}

// ---- client_test: get/2 with 401 token refresh ----

#[tokio::test]
async fn client_test__get_refreshes_the_token_on_401_and_retries() {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    let first = token_at(Utc::now(), 30 * 24 * 3600);
    let second = format!("{}x", token_at(Utc::now(), 31 * 24 * 3600));
    let logins = Arc::new(AtomicUsize::new(0));
    let (f, s, l) = (first.clone(), second.clone(), Arc::clone(&logins));
    relay.upstream.on_fn("POST", "/login", move |_| {
        let n = l.fetch_add(1, Ordering::SeqCst);
        json_answer(
            200,
            &json!({"data": {"token": if n == 0 { &f } else { &s }}}),
        )
    });
    let expected = format!("Bearer {second}");
    relay
        .upstream
        .on_fn("GET", "/search?query=test", move |req| {
            if req.headers["authorization"] == expected.as_str() {
                json_answer(200, &json!({"data": []}))
            } else {
                json_answer(401, &json!({"error": "Unauthorized"}))
            }
        });
    relay.state.tvdb_auth.start().await.unwrap();

    let reply = client_get(
        &relay.state.tvdb_auth,
        &relay.state.upstreams.tvdb,
        "/search?query=test",
    )
    .await
    .unwrap();
    assert!(reply.ok);
    assert_eq!(reply.body, br#"{"data":[]}"#);
    assert_eq!(logins.load(Ordering::SeqCst), 2);
    assert_eq!(seen(&relay, "GET").len(), 2);
}

#[tokio::test]
async fn client_get_refreshes_and_retries_a_401_only_once() {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    let logins = Arc::new(AtomicUsize::new(0));
    let l = Arc::clone(&logins);
    relay.upstream.on_fn("POST", "/login", move |_| {
        let n = l.fetch_add(1, Ordering::SeqCst);
        json_answer(
            200,
            &json!({"data": {"token": format!("{}{n}", token_at(Utc::now(), 3600 * 24))}}),
        )
    });
    stub(
        &relay,
        "GET",
        "/search?query=test",
        401,
        &json!({"error": "Unauthorized"}),
    );
    relay.state.tvdb_auth.start().await.unwrap();

    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        client_get(
            &relay.state.tvdb_auth,
            &relay.state.upstreams.tvdb,
            "/search?query=test",
        ),
    )
    .await
    .expect("a persistent 401 must not spin")
    .unwrap();
    assert!(!reply.ok);
    assert_eq!(reply.status, 401);
    assert_eq!(reply.body, br#"{"error":"Unauthorized"}"#);
    // The boot login, one refresh; the first ask and one retry.
    assert_eq!(logins.load(Ordering::SeqCst), 2);
    assert_eq!(seen(&relay, "GET").len(), 2);
}

#[tokio::test]
async fn concurrent_401s_share_one_refresh() {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    let first = token_at(Utc::now(), 30 * 24 * 3600);
    let second = format!("{}x", token_at(Utc::now(), 31 * 24 * 3600));
    let logins = Arc::new(AtomicUsize::new(0));
    let (f, s2, l) = (first.clone(), second.clone(), Arc::clone(&logins));
    relay.upstream.on_fn("POST", "/login", move |_| {
        let n = l.fetch_add(1, Ordering::SeqCst);
        json_answer(
            200,
            &json!({"data": {"token": if n == 0 { &f } else { &s2 }}}),
        )
    });
    let expected = format!("Bearer {second}");
    relay
        .upstream
        .on_fn("GET", "/search?query=test", move |req| {
            if req.headers["authorization"] == expected.as_str() {
                json_answer(200, &json!({"data": []}))
            } else {
                json_answer(401, &json!({"error": "Unauthorized"}))
            }
        });
    relay.state.tvdb_auth.start().await.unwrap();

    let mut calls = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let state = relay.state.clone();
        calls.spawn(async move {
            client_get(
                &state.tvdb_auth,
                &state.upstreams.tvdb,
                "/search?query=test",
            )
            .await
        });
    }
    while let Some(reply) = calls.join_next().await {
        assert!(reply.unwrap().unwrap().ok);
    }
    assert_eq!(logins.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn client_test__get_returns_an_authentication_error_when_the_refresh_fails() {
    let (relay, _) = relay().await;
    stub(
        &relay,
        "GET",
        "/search?query=test",
        401,
        &json!({"error": "Unauthorized"}),
    );
    login_failure(&relay, 401, "Invalid API key");
    let err = client_get(
        &relay.state.tvdb_auth,
        &relay.state.upstreams.tvdb,
        "/search?query=test",
    )
    .await
    .unwrap_err();
    assert_eq!(
        err.inspect(),
        r#"{:authentication_failed, {:http_error, 401, %{"error" => "Invalid API key"}}}"#
    );
    // The failed refresh left the process without a token.
    assert_eq!(relay.state.tvdb_auth.token().await.unwrap(), "");
}

// ---- handler_test (through the routes) ----

#[tokio::test]
async fn handler_test__search_searches_by_query_with_type_and_year_filters() {
    let (relay, token) = relay().await;
    let body = json!({"data": [{"id": 123, "name": "Breaking Bad", "type": "series"}]});
    stub(&relay, "GET", "/search?query=Breaking+Bad", 200, &body);
    stub(
        &relay,
        "GET",
        "/search?query=Matrix&type=movie",
        200,
        &json!({"data": [{"id": 456}]}),
    );
    stub(
        &relay,
        "GET",
        "/search?query=Dune&year=2021",
        200,
        &json!({"data": [{"id": 789}]}),
    );
    stub(
        &relay,
        "GET",
        "/search?query=NonExistentShowXYZ123",
        200,
        &json!({"data": []}),
    );

    let resp = relay.get("/tvdb/search?query=Breaking%20Bad").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), body);
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
    // Parameters go in key order, whatever the caller's.
    assert_eq!(
        relay
            .get("/tvdb/search?type=movie&query=Matrix")
            .await
            .json()["data"][0]["id"],
        456
    );
    assert_eq!(
        relay.get("/tvdb/search?year=2021&query=Dune").await.json()["data"][0]["id"],
        789
    );
    assert_eq!(
        relay
            .get("/tvdb/search?query=NonExistentShowXYZ123")
            .await
            .json(),
        json!({"data": []})
    );
    let first = relay
        .upstream
        .requests()
        .into_iter()
        .find(|r| r.method == "GET")
        .unwrap();
    assert_eq!(
        first.headers["authorization"],
        format!("Bearer {token}").as_str()
    );
}

#[tokio::test]
async fn handler_test__get_series_retrieves_a_series_by_id_and_handles_not_found() {
    let (relay, _) = relay().await;
    stub(
        &relay,
        "GET",
        "/series/81189",
        200,
        &json!({"data": {"id": 81189, "name": "Breaking Bad", "status": "Ended"}}),
    );
    stub(
        &relay,
        "GET",
        "/series/999999999",
        404,
        &json!({"error": "Resource not found"}),
    );
    let resp = relay.get("/tvdb/series/81189").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json()["data"]["name"], "Breaking Bad");
    let resp = relay.get("/tvdb/series/999999999").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), r#"{"error":"Resource not found"}"#);
}

#[tokio::test]
async fn handler_test__get_series_extended_forwards_the_meta_option() {
    let (relay, _) = relay().await;
    stub(
        &relay,
        "GET",
        "/series/81189/extended",
        200,
        &json!({"data": {"id": 81189, "characters": []}}),
    );
    stub(
        &relay,
        "GET",
        "/series/81189/extended?meta=translations",
        200,
        &json!({"data": {"id": 81189, "translations": [{"language": "eng"}]}}),
    );
    assert_eq!(
        relay.get("/tvdb/series/81189/extended").await.json()["data"]["id"],
        81189
    );
    let resp = relay
        .get("/tvdb/series/81189/extended?meta=translations")
        .await;
    assert_eq!(resp.json()["data"]["translations"][0]["language"], "eng");
}

#[tokio::test]
async fn handler_test__get_series_episodes_puts_the_page_in_the_path() {
    let (relay, _) = relay().await;
    let page = |n: u32| {
        stub(
            &relay,
            "GET",
            &format!("/series/81189/episodes/default/page/{n}"),
            200,
            &json!({"data": {"episodes": [{"id": n}]}}),
        );
    };
    page(0);
    page(2);
    assert_eq!(
        relay.get("/tvdb/series/81189/episodes").await.json()["data"]["episodes"][0]["id"],
        0
    );
    assert_eq!(
        relay.get("/tvdb/series/81189/episodes?page=2").await.json()["data"]["episodes"][0]["id"],
        2
    );
    // No other parameter is forwarded.
    relay
        .get("/tvdb/series/81189/episodes?page=2&season=1")
        .await;
    assert_eq!(
        seen(&relay, "GET").last().unwrap(),
        "/series/81189/episodes/default/page/2"
    );
}

#[tokio::test]
async fn handler_test__detail_routes_forward_to_their_tvdb_path_and_drop_the_query() {
    let (relay, _) = relay().await;
    let cases = [
        ("/tvdb/seasons/12345", "/seasons/12345"),
        ("/tvdb/seasons/12345/extended", "/seasons/12345/extended"),
        ("/tvdb/episodes/123456", "/episodes/123456"),
        (
            "/tvdb/episodes/123456/extended",
            "/episodes/123456/extended",
        ),
        ("/tvdb/artwork/789012", "/artwork/789012"),
    ];
    for (route, path) in cases {
        stub(&relay, "GET", path, 200, &json!({"data": {"path": path}}));
        let resp = relay.get(route).await;
        assert_eq!(resp.status, StatusCode::OK, "{route}");
        assert_eq!(resp.json()["data"]["path"], path);
    }
    // The detail routes ignore the query; `/extended` ones forward it.
    stub(&relay, "GET", "/episodes/1", 200, &json!({"ok": 1}));
    stub(
        &relay,
        "GET",
        "/episodes/1/extended?meta=translations",
        200,
        &json!({"ok": 2}),
    );
    assert_eq!(relay.get("/tvdb/episodes/1?meta=x").await.json()["ok"], 1);
    assert_eq!(
        relay
            .get("/tvdb/episodes/1/extended?meta=translations")
            .await
            .json()["ok"],
        2
    );
    stub(
        &relay,
        "GET",
        "/artwork/999999999",
        404,
        &json!({"error": "Resource not found"}),
    );
    assert_eq!(
        relay.get("/tvdb/artwork/999999999").await.status,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn handler_test__error_handling_authentication_errors_are_a_401_from_the_relay() {
    let (relay, _) = relay().await;
    stub(
        &relay,
        "GET",
        "/search?query=test",
        401,
        &json!({"error": "Invalid token"}),
    );
    login_failure(&relay, 401, "Invalid API key");
    let resp = relay.get("/tvdb/search?query=test").await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        resp.json(),
        json!({
            "error": "Authentication failed",
            "message": "Failed to authenticate with TVDB: {:http_error, 401, %{\"error\" => \"Invalid API key\"}}",
        })
    );
    assert_eq!(
        relay.state.metrics.render(),
        "# TYPE metadata_relay_requests_total counter\n\
         metadata_relay_requests_total{service=\"tvdb\",status=\"error\"} 1"
    );
}

#[tokio::test]
async fn handler_test__error_handling_server_errors_and_rate_limits_are_relayed() {
    let (relay, _) = relay().await;
    stub(
        &relay,
        "GET",
        "/series/123",
        500,
        &json!({"error": "Internal server error"}),
    );
    stub(
        &relay,
        "GET",
        "/search?query=test",
        429,
        &json!({"error": "Too many requests"}),
    );
    let resp = relay.get("/tvdb/series/123").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal server error"}"#);
    let resp = relay.get("/tvdb/search?query=test").await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.text(), r#"{"error":"Too many requests"}"#);
}

// ---- the routes around the handlers ----

#[tokio::test]
async fn a_successful_answer_is_relayed_as_bytes_and_counted_ok() {
    let (relay, _) = relay().await;
    // Key order and number format are TVDB's, not re-encoded.
    let raw = r#"{"status":"success","data":{"z":1.50,"a":[1,2]}}"#;
    relay.upstream.on_fn("GET", "/series/1", move |_| {
        (
            201,
            vec![(
                "content-type".into(),
                "application/json; charset=utf-8".into(),
            )],
            Bytes::from(raw),
        )
    });
    let resp = relay.get("/tvdb/series/1").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), raw);
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_requests_total{service=\"tvdb\",status=\"ok\"} 1")
    );
}

#[tokio::test]
async fn a_non_json_body_is_a_json_string_and_an_undecodable_json_body_is_a_500() {
    let (relay, _) = relay().await;
    relay.upstream.on_fn("GET", "/series/1", |_| {
        (
            200,
            vec![("content-type".into(), "text/plain".into())],
            Bytes::from("hello"),
        )
    });
    relay.upstream.on_fn("GET", "/series/2", |_| {
        (
            200,
            vec![("content-type".into(), "application/json".into())],
            Bytes::from("{oops"),
        )
    });
    assert_eq!(relay.get("/tvdb/series/1").await.text(), r#""hello""#);
    let resp = relay.get("/tvdb/series/2").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    let body = resp.json();
    assert_eq!(body["error"], "Internal server error");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("%Jason.DecodeError{position: 1, token: nil, data: \"{oops\"}")
    );
}

#[tokio::test]
async fn an_unreachable_tvdb_is_a_500_with_the_transport_error() {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    login_ok(&relay, &token_at(Utc::now(), 3600 * 24));
    relay.state.tvdb_auth.start().await.unwrap();
    // The login worked against the stub; the API base is not the same host.
    let relay2 = TestRelay::with_env(&[
        ("TVDB_API_KEY", KEY),
        ("RELAY_UPSTREAM_TVDB_URL", "http://127.0.0.1:1"),
    ])
    .await;
    let auth = TvdbAuth::new(
        Some(KEY.into()),
        relay.state.upstreams.tvdb.clone(),
        clock(),
    );
    auth.start().await.unwrap();
    let err = client_get(&auth, &relay2.state.upstreams.tvdb, "/series/1")
        .await
        .unwrap_err();
    assert_eq!(
        err.inspect(),
        "{:transport_error, %Req.TransportError{reason: :econnrefused}}"
    );
}

#[tokio::test]
async fn without_a_running_auth_every_tvdb_route_is_a_500_and_never_reaches_tvdb() {
    // No key: `maybe_tvdb_auth/0` starts nothing.
    for relay in [
        TestRelay::new().await,
        TestRelay::with_env(&[("TVDB_API_KEY", "test_key")]).await,
    ] {
        for route in [
            "/tvdb/search?query=x",
            "/tvdb/series/1",
            "/tvdb/series/1/extended",
            "/tvdb/series/1/episodes",
            "/tvdb/seasons/1",
            "/tvdb/seasons/1/extended",
            "/tvdb/episodes/1",
            "/tvdb/episodes/1/extended",
            "/tvdb/artwork/1",
        ] {
            let resp = relay.get(route).await;
            assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR, "{route}");
            assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
        }
        assert!(relay.upstream.requests().is_empty());
        assert!(!relay.state.metrics.render().contains("tvdb"));
    }
}

#[tokio::test]
async fn a_nested_query_parameter_is_a_500_as_encoding_it_raises() {
    let (relay, _) = relay().await;
    let resp = relay.get("/tvdb/search?a[b]=1").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
    assert_eq!(
        relay.get("/tvdb/series/1/episodes?page[a]=1").await.status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

#[tokio::test]
async fn the_refresh_job_is_registered_only_when_the_key_is_usable() {
    for (key, registered) in [
        (None, false),
        (Some(""), false),
        (Some("test_key"), false),
        (Some(KEY), true),
    ] {
        let relay = match key {
            Some(key) => TestRelay::with_env(&[("TVDB_API_KEY", key)]).await,
            None => TestRelay::new().await,
        };
        let mut jobs = Jobs::new();
        register_jobs(&relay.state, &mut jobs);
        assert_eq!(
            jobs.names().contains(&"tvdb_token_refresh"),
            registered,
            "{key:?}"
        );
        assert!(jobs.names().contains(&"cache_cleanup"));
        jobs.shutdown().await;
    }
}

#[tokio::test]
async fn the_refresh_job_logs_in_again_when_a_refresh_falls_due() {
    let relay = TestRelay::with_env(&[("TVDB_API_KEY", KEY)]).await;
    let clock = clock();
    login_ok(&relay, &token_at(clock.now(), 2));
    let auth = Arc::new(auth_on(&relay, Some(KEY), &clock));
    auth.start().await.unwrap();
    let job = tokio::spawn(Arc::clone(&auth).run());
    let next = token_at(clock.now(), 30 * 24 * 3600);
    login_ok(&relay, &next);
    clock.advance(TimeDelta::minutes(1));
    // `run` waits on a notification or its sleep; poke it with a new timer.
    let _ = auth.refresh_token().await;
    for _ in 0..100 {
        if relay.upstream.requests().len() >= 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    job.abort();
    assert!(relay.upstream.requests().len() >= 3);
    assert_eq!(auth.token().await.unwrap(), next);
}
