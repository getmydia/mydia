//! The API router's response cache (`MetadataRelay.Plug.Cache`) and proxy
//! rate limit (`MetadataRelay.Plug.ProxyRateLimit`), exercised through test
//! handlers mounted behind the production layers
//! (`build_app_with_api_routes`). The handlers stand in for the proxy and
//! `SubDL` routes of Tasks 10-12: each forwards to the upstream stub, so the
//! stub's request log counts what actually left the relay.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode, Uri};
use axum::response::Response;
use axum::routing::{get, post};
use mydia_relay::AppState;
use mydia_relay::cache::CachedResponse;
use mydia_relay::cache::layer::{
    SUBTITLE_WIRE_FORMAT_VERSION, body_fingerprint, subtitle_search_cache_key,
};
use mydia_relay::ops::body::BodyParams;
use mydia_relay::ops::json_response;
use serde_json::{Value, json};
use support::{TestRelay, TestResponse};

const DETAILS_TTL_S: u64 = 30 * 24 * 60 * 60;
const HOUR_MS: u64 = 3_600_000;

/// A proxy route: `GET <path>` at the upstream (query dropped, so a
/// cache-busting param still hits one stub route), relaying status, body and
/// a few headers, including one the cache does not keep.
async fn forward(State(state): State<AppState>, uri: Uri) -> Response {
    let Ok(reply) = state
        .upstreams
        .subdl_api
        .get(uri.path(), &[], HeaderMap::new())
        .await
    else {
        return json_response(StatusCode::BAD_GATEWAY, r#"{"error":"upstream"}"#);
    };
    let mut resp = Response::new(Body::from(reply.body));
    *resp.status_mut() = StatusCode::from_u16(reply.status).unwrap();
    for name in [
        "content-type",
        "etag",
        "content-disposition",
        "x-upstream-extra",
        "cache-control",
    ] {
        for value in reply.headers.get_all(name) {
            resp.headers_mut().append(name, value.clone());
        }
    }
    resp
}

/// The subtitle search: posts the parsed params upstream. A non-200 is a 503
/// (as a missing key is), a non-JSON body a 502 (an anomaly, never an empty
/// 200), otherwise `{"subtitles": [...]}`.
async fn search(State(state): State<AppState>, BodyParams(params): BodyParams) -> Response {
    let Ok(reply) = state
        .upstreams
        .subdl_api
        .post_json("/subdl/search", &params, HeaderMap::new())
        .await
    else {
        return json_response(StatusCode::BAD_GATEWAY, r#"{"error":"upstream"}"#);
    };
    if reply.status != 200 {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":"unavailable"}"#,
        );
    }
    let Ok(body) = serde_json::from_slice::<Value>(&reply.body) else {
        return json_response(StatusCode::BAD_GATEWAY, r#"{"error":"anomaly"}"#);
    };
    let subtitles = body.get("subtitles").cloned().unwrap_or(json!([]));
    json_response(
        StatusCode::OK,
        json!({ "subtitles": subtitles }).to_string(),
    )
}

/// A storing POST (crash report, feedback): one upstream call per request.
async fn store(State(state): State<AppState>, BodyParams(params): BodyParams) -> Response {
    let _ = state
        .upstreams
        .subdl_api
        .post_json("/store", &params, HeaderMap::new())
        .await;
    json_response(StatusCode::CREATED, r#"{"ok":true}"#)
}

/// A locally computed answer (the download-url lookup).
async fn local() -> Response {
    json_response(StatusCode::OK, r#"{"url":"https://dl.example/1-2.zip"}"#)
}

fn test_routes() -> Router<AppState> {
    mydia_relay::ops::routes::routes()
        .route("/configuration", get(forward))
        .route("/tmdb/{*rest}", get(forward))
        .route("/tvdb/{*rest}", get(forward))
        .route("/api/v1/subtitles/download-url/{id}", get(local))
        .route("/api/v1/subtitles/search", post(search))
        .route("/crashes/report", post(store))
        .route("/feedback", post(store))
}

async fn relay() -> TestRelay {
    TestRelay::with_routes(&[], test_routes()).await
}

async fn limited_relay() -> TestRelay {
    TestRelay::with_routes(&[("RELAY_PROXY_RATE_LIMIT", "true")], test_routes()).await
}

fn calls(relay: &TestRelay, path: &str) -> usize {
    relay
        .upstream
        .requests()
        .iter()
        .filter(|r| r.path_and_query == path)
        .count()
}

fn subdl_ok(relay: &TestRelay) {
    relay.upstream.on(
        "POST",
        "/subdl/search",
        200,
        r#"{"status":true,"subtitles":[{"release_name":"R","url":"/subtitle/1-2.zip","language":"EN","hi":false}]}"#,
    );
}

async fn post_json(relay: &TestRelay, path: &str, body: &str) -> TestResponse {
    relay
        .request(
            Request::post(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
}

async fn search_req(relay: &TestRelay, body: &str) -> TestResponse {
    post_json(relay, "/api/v1/subtitles/search", body).await
}

fn header<'a>(resp: &'a TestResponse, name: &str) -> Option<&'a str> {
    resp.headers.get(name).map(|v| v.to_str().unwrap())
}

fn cache_control(resp: &TestResponse) -> &str {
    header(resp, "cache-control").unwrap_or("")
}

fn max_age(resp: &TestResponse) -> u64 {
    let cc = cache_control(resp);
    let after = cc.split("max-age=").nth(1).expect("a max-age");
    after.split(',').next().unwrap().parse().unwrap()
}

fn search_key(body: &Value) -> String {
    subtitle_search_cache_key(&body_fingerprint(body), SUBTITLE_WIRE_FORMAT_VERSION)
}

async fn stored_ttl_ms(relay: &TestRelay, key: &str) -> Option<u64> {
    relay.state.cache.get(key).await.map(|e| e.ttl_ms)
}

fn now_ms(relay: &TestRelay) -> i64 {
    relay.state.clock.now().timestamp_millis()
}

// --- plug/cache_test.exs ---------------------------------------------------

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_identical_searches_reach_subdl_once() {
    let relay = relay().await;
    subdl_ok(&relay);
    let body = json!({"imdb_id": "0133093", "languages": "en"}).to_string();
    let first = search_req(&relay, &body).await;
    let second = search_req(&relay, &body).await;
    let third = search_req(&relay, &body).await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(third.status, StatusCode::OK);
    assert_eq!(second.body, first.body);
    assert_eq!(third.body, first.body);
    assert_eq!(calls(&relay, "/subdl/search"), 1);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_different_searches_reach_subdl_once_each() {
    let relay = relay().await;
    subdl_ok(&relay);
    let a = search_req(&relay, r#"{"imdb_id":"0133093","languages":"en"}"#).await;
    let b = search_req(&relay, r#"{"imdb_id":"0111161","languages":"en"}"#).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(b.status, StatusCode::OK);
    assert_eq!(calls(&relay, "/subdl/search"), 2);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_the_same_criteria_in_a_different_key_order_share_one_cache_entry()
 {
    let relay = relay().await;
    subdl_ok(&relay);
    let a = search_req(&relay, r#"{"imdb_id":"0133093","languages":"en"}"#).await;
    let b = search_req(&relay, r#"{"languages":"en","imdb_id":"0133093"}"#).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(b.status, StatusCode::OK);
    assert_eq!(calls(&relay, "/subdl/search"), 1);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_a_language_change_is_a_different_search() {
    let relay = relay().await;
    subdl_ok(&relay);
    search_req(&relay, r#"{"imdb_id":"0133093","languages":"en"}"#).await;
    search_req(&relay, r#"{"imdb_id":"0133093","languages":"fr"}"#).await;
    assert_eq!(calls(&relay, "/subdl/search"), 2);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_an_error_response_is_not_cached() {
    let relay = relay().await;
    relay.upstream.on("POST", "/subdl/search", 401, "no key");
    let body = r#"{"imdb_id":"0133093"}"#;
    assert_eq!(
        search_req(&relay, body).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    subdl_ok(&relay);
    assert_eq!(search_req(&relay, body).await.status, StatusCode::OK);
    assert_eq!(calls(&relay, "/subdl/search"), 2);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_an_anomalous_upstream_response_is_not_cached() {
    let relay = relay().await;
    relay.upstream.on(
        "POST",
        "/subdl/search",
        200,
        "<html>Just a moment...</html>",
    );
    let body = r#"{"imdb_id":"0133093","languages":"en"}"#;
    let first = search_req(&relay, body).await;
    let second = search_req(&relay, body).await;
    assert!(!first.status.is_success());
    assert!(!second.status.is_success());
    assert_eq!(calls(&relay, "/subdl/search"), 2);

    subdl_ok(&relay);
    assert_eq!(search_req(&relay, body).await.status, StatusCode::OK);
    assert_eq!(calls(&relay, "/subdl/search"), 3);
}

#[tokio::test]
async fn cache_test__post_api_v1_subtitles_search_an_empty_result_expires_within_the_hour_a_non_empty_one_keeps_the_search_ttl()
 {
    let relay = relay().await;
    relay.upstream.on(
        "POST",
        "/subdl/search",
        200,
        r#"{"status":false,"error":"no"}"#,
    );
    let params = json!({"imdb_id": "0133093"});
    let key = search_key(&params);
    assert_eq!(
        search_req(&relay, &params.to_string()).await.status,
        StatusCode::OK
    );
    assert!(stored_ttl_ms(&relay, &key).await.unwrap() <= HOUR_MS);

    relay.state.cache.clear().await;
    subdl_ok(&relay);
    assert_eq!(
        search_req(&relay, &params.to_string()).await.status,
        StatusCode::OK
    );
    assert!(stored_ttl_ms(&relay, &key).await.unwrap() > 24 * HOUR_MS);
}

#[test]
fn cache_test__subtitle_search_cache_key_2_a_different_wire_format_version_produces_a_different_cache_key()
 {
    assert_ne!(
        subtitle_search_cache_key("fingerprint", 1),
        subtitle_search_cache_key("fingerprint", 2)
    );
}

#[test]
fn cache_test__subtitle_search_cache_key_2_the_same_version_and_fingerprint_produce_the_same_cache_key()
 {
    assert_eq!(
        subtitle_search_cache_key("fingerprint", 1),
        subtitle_search_cache_key("fingerprint", 1)
    );
    assert_eq!(
        subtitle_search_cache_key("fingerprint", 1),
        "POST:/api/v1/subtitles/search:v1:fingerprint"
    );
}

#[tokio::test]
async fn cache_test__other_post_routes_post_crashes_report_is_never_cached_so_every_report_is_stored()
 {
    let relay = relay().await;
    relay.upstream.on("POST", "/store", 200, "{}");
    let report = json!({
        "error_type": "RuntimeError",
        "error_message": "boom",
        "stacktrace": [{"file": "lib/mydia/a.ex", "line": 10, "function": "handle/1"}]
    })
    .to_string();
    assert_eq!(
        post_json(&relay, "/crashes/report", &report).await.status,
        StatusCode::CREATED
    );
    assert_eq!(
        post_json(&relay, "/crashes/report", &report).await.status,
        StatusCode::CREATED
    );
    assert_eq!(calls(&relay, "/store"), 2);
}

#[tokio::test]
async fn cache_test__get_routes_successful_get_responses_are_still_cached() {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/movies/550",
        200,
        r#"{"id":550,"title":"Fight Club"}"#,
    );
    let first = relay.get("/tmdb/movies/550").await;
    let second = relay.get("/tmdb/movies/550").await;
    assert_eq!(first.status, StatusCode::OK);
    assert_eq!(second.status, StatusCode::OK);
    assert_eq!(second.body, first.body);
    assert_eq!(calls(&relay, "/tmdb/movies/550"), 1);
}

#[tokio::test]
async fn cache_test__get_api_v1_subtitles_download_url_id_is_excluded_from_the_cache_like_the_download_route_it_points_to()
 {
    let relay = relay().await;
    let path = "/api/v1/subtitles/download-url/abc123";
    let resp = relay.get(path).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(!cache_control(&resp).contains("public"));
    assert!(
        relay
            .state
            .cache
            .get(&format!("GET:{path}:"))
            .await
            .is_none()
    );
}

#[tokio::test]
async fn cache_test__get_episode_data_a_season_still_settling_is_cached_for_six_hours_a_settled_one_keeps_the_season_ttl()
 {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/tv/shows/9001/2",
        200,
        r#"{"episodes":[{"episode_number":8,"air_date":"2099-01-01","name":"Episode 8"}]}"#,
    );
    relay.upstream.on(
        "GET",
        "/tmdb/tv/shows/9001/1",
        200,
        r#"{"episodes":[{"episode_number":1,"air_date":"2001-01-01","name":"Quiet Tide"}]}"#,
    );
    assert_eq!(
        relay.get("/tmdb/tv/shows/9001/2").await.status,
        StatusCode::OK
    );
    assert!(
        stored_ttl_ms(&relay, "GET:/tmdb/tv/shows/9001/2:")
            .await
            .unwrap()
            <= 6 * HOUR_MS
    );
    assert_eq!(
        relay.get("/tmdb/tv/shows/9001/1").await.status,
        StatusCode::OK
    );
    assert!(
        stored_ttl_ms(&relay, "GET:/tmdb/tv/shows/9001/1:")
            .await
            .unwrap()
            > 24 * HOUR_MS
    );
}

#[tokio::test]
async fn cache_test__cache_control_on_get_routes_a_miss_and_the_following_hit_are_public_with_the_route_s_ttl()
 {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/movies/550",
        200,
        r#"{"id":550,"title":"Harbor Lights"}"#,
    );
    let miss = relay.get("/tmdb/movies/550").await;
    let hit = relay.get("/tmdb/movies/550").await;
    assert_eq!(
        cache_control(&miss),
        format!(
            "public, max-age={DETAILS_TTL_S}, stale-while-revalidate=86400, stale-if-error=604800"
        )
    );
    let cc = cache_control(&hit);
    assert!(cc.starts_with("public, max-age="), "{cc}");
    assert!(
        cc.ends_with(", stale-while-revalidate=86400, stale-if-error=604800"),
        "{cc}"
    );
    assert!((DETAILS_TTL_S - 5..=DETAILS_TTL_S).contains(&max_age(&hit)));
}

#[tokio::test]
async fn cache_test__cache_control_on_get_routes_a_hit_on_an_aged_entry_advertises_only_its_remaining_lifetime()
 {
    let relay = relay().await;
    let entry = CachedResponse {
        status: 200,
        headers: vec![(b"content-type".to_vec(), b"application/json".to_vec())],
        body: Bytes::from_static(b"{}"),
        ttl_ms: HOUR_MS,
        stored_at_ms: now_ms(&relay) - 10 * 60 * 1000,
    };
    relay
        .state
        .cache
        .put(
            "GET:/tmdb/movies/551:",
            &entry,
            Some(Duration::from_millis(HOUR_MS)),
        )
        .await;
    let resp = relay.get("/tmdb/movies/551").await;
    assert!((2995..=3000).contains(&max_age(&resp)));
    assert_eq!(calls(&relay, "/tmdb/movies/551"), 0);
}

#[tokio::test]
async fn cache_test__cache_control_on_get_routes_a_settling_season_advertises_the_six_hour_settling_ttl()
 {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/tv/shows/9002/2",
        200,
        r#"{"episodes":[{"episode_number":8,"air_date":"2099-01-01","name":"Episode 8"}]}"#,
    );
    let resp = relay.get("/tmdb/tv/shows/9002/2").await;
    assert!(cache_control(&resp).contains("max-age=21600,"));
}

#[tokio::test]
async fn cache_test__cache_control_on_get_routes_an_upstream_error_is_never_public() {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/movies/553",
        404,
        r#"{"status_message":"not found"}"#,
    );
    let resp = relay.get("/tmdb/movies/553").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert!(!cache_control(&resp).contains("public"));
}

#[tokio::test]
async fn cache_test__cache_control_on_get_routes_the_cached_subtitle_search_post_is_never_public_on_miss_or_hit()
 {
    let relay = relay().await;
    subdl_ok(&relay);
    let miss = search_req(&relay, r#"{"imdb_id":"0133093"}"#).await;
    let hit = search_req(&relay, r#"{"imdb_id":"0133093"}"#).await;
    assert!(!cache_control(&miss).contains("public"));
    assert!(!cache_control(&hit).contains("public"));
    assert_eq!(cache_control(&hit), "private, no-store");
    assert_eq!(calls(&relay, "/subdl/search"), 1);
}

// --- plug/proxy_rate_limit_test.exs -----------------------------------------

fn tmdb_ok(relay: &TestRelay, path: &str) {
    relay.upstream.on("GET", path, 200, r#"{"results":[]}"#);
}

#[tokio::test]
async fn proxy_rate_limit_test__cache_busted_requests_to_a_tmdb_proxy_route_are_rate_limited() {
    let relay = limited_relay().await;
    tmdb_ok(&relay, "/tmdb/movies/search");
    for i in 1..=300 {
        let resp = relay
            .get(&format!("/tmdb/movies/search?query=batman&_={i}"))
            .await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
    let resp = relay.get("/tmdb/movies/search?query=batman&_=301").await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header(&resp, "retry-after"), Some("60"));
}

#[tokio::test]
async fn proxy_rate_limit_test__the_limit_is_shared_across_different_tmdb_tvdb_routes_not_per_route()
 {
    let relay = limited_relay().await;
    tmdb_ok(&relay, "/tmdb/movies/popular");
    tmdb_ok(&relay, "/tmdb/movies/search");
    for i in 1..=300 {
        let resp = relay.get(&format!("/tmdb/movies/popular?_={i}")).await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
    let resp = relay.get("/tmdb/movies/search?query=batman&_=extra").await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn proxy_rate_limit_test__a_cache_hit_does_not_count_against_the_limit() {
    let relay = limited_relay().await;
    tmdb_ok(&relay, "/tmdb/movies/search");
    let warm = relay.get("/tmdb/movies/search?query=cached").await;
    assert_eq!(warm.status, StatusCode::OK);
    for i in 0..350 {
        let resp = relay.get("/tmdb/movies/search?query=cached").await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
}

#[tokio::test]
async fn proxy_rate_limit_test__routes_outside_the_proxy_set_e_g_health_are_unaffected() {
    let relay = limited_relay().await;
    tmdb_ok(&relay, "/tmdb/movies/search");
    for i in 0..305 {
        let _ = relay.get(&format!("/tmdb/movies/search?_={i}")).await;
    }
    assert_eq!(relay.get("/health").await.status, StatusCode::OK);
}

#[tokio::test]
async fn proxy_rate_limit_test__the_shipped_default_is_off_so_cache_busted_proxy_traffic_is_never_throttled()
 {
    let relay = relay().await;
    assert!(!relay.state.config.proxy_rate_limit_enabled);
    tmdb_ok(&relay, "/tmdb/movies/search");
    for i in 0..350 {
        let resp = relay.get(&format!("/tmdb/movies/search?_={i}")).await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
}

// --- Task 9 additions --------------------------------------------------------

/// A miss passes the handler's headers through and is public for the route's
/// full TTL. A hit replays status and body bytes with only `content-type`,
/// `content-disposition` and `etag` of the stored headers, plus a public
/// `cache-control` for the remaining lifetime; the upstream sees one request.
#[tokio::test]
async fn hit_is_public_and_identical() {
    let relay = relay().await;
    relay.upstream.on_fn("GET", "/tmdb/movies/603", |_| {
        (
            200,
            vec![
                (
                    "content-type".into(),
                    "application/json; charset=utf-8".into(),
                ),
                ("etag".into(), "\"abc\"".into()),
                (
                    "content-disposition".into(),
                    "inline; filename=\"m.json\"".into(),
                ),
                ("x-upstream-extra".into(), "1".into()),
                ("cache-control".into(), "max-age=5".into()),
            ],
            Bytes::from_static(br#"{"id":603,  "title":"The Matrix"}"#),
        )
    });
    let miss = relay.get("/tmdb/movies/603").await;
    let hit = relay.get("/tmdb/movies/603").await;

    assert_eq!(miss.status, StatusCode::OK);
    assert_eq!(hit.status, miss.status);
    assert_eq!(hit.body, miss.body);
    assert_eq!(&miss.body[..], br#"{"id":603,  "title":"The Matrix"}"#);
    for name in ["content-type", "etag", "content-disposition"] {
        assert_eq!(header(&hit, name), header(&miss, name), "{name}");
        assert!(header(&hit, name).is_some(), "{name}");
    }
    assert_eq!(header(&miss, "x-upstream-extra"), Some("1"));
    assert_eq!(header(&hit, "x-upstream-extra"), None);
    assert_eq!(
        cache_control(&miss),
        format!(
            "public, max-age={DETAILS_TTL_S}, stale-while-revalidate=86400, stale-if-error=604800"
        )
    );
    assert!(cache_control(&hit).starts_with("public, max-age="));
    assert!(header(&hit, "x-request-id").is_some());
    assert_eq!(calls(&relay, "/tmdb/movies/603"), 1);

    let stored = relay
        .state
        .cache
        .get("GET:/tmdb/movies/603:")
        .await
        .unwrap();
    let names: Vec<&[u8]> = stored.headers.iter().map(|(k, _)| k.as_slice()).collect();
    assert_eq!(
        names,
        vec![&b"content-type"[..], b"etag", b"content-disposition"]
    );
    assert_eq!(stored.ttl_ms, DETAILS_TTL_S * 1000);

    let metrics = relay.get("/metrics").await.text();
    assert!(
        metrics.contains("metadata_relay_cache_hits_total 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains("metadata_relay_cache_misses_total 1"),
        "{metrics}"
    );
    assert!(
        metrics.contains(r#"metadata_relay_requests_total{service="tmdb",status="ok"} 1"#),
        "{metrics}"
    );
}

/// Neither an upstream 500 nor the 502 for an HTML interstitial is stored,
/// so each repeat reaches the upstream again.
#[tokio::test]
async fn non_2xx_and_errors_are_not_cached() {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        "/tmdb/movies/500",
        500,
        r#"{"status_message":"boom"}"#,
    );
    assert_eq!(
        relay.get("/tmdb/movies/500").await.status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        relay.get("/tmdb/movies/500").await.status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(calls(&relay, "/tmdb/movies/500"), 2);

    relay.upstream.on(
        "POST",
        "/subdl/search",
        200,
        "<html>Just a moment...</html>",
    );
    let body = r#"{"imdb_id":"1"}"#;
    assert_eq!(
        search_req(&relay, body).await.status,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(
        search_req(&relay, body).await.status,
        StatusCode::BAD_GATEWAY
    );
    assert_eq!(calls(&relay, "/subdl/search"), 2);
    assert!(
        relay
            .state
            .cache
            .get("GET:/tmdb/movies/500:")
            .await
            .is_none()
    );
}

/// Only the exact path `/api/v1/subtitles/search` is a cacheable POST; the
/// trailing-slash spelling routes to the same handler but is never cached,
/// nor is any other POST, nor a search whose body was not parsed.
#[tokio::test]
async fn only_subtitle_search_post_is_cached() {
    let relay = relay().await;
    subdl_ok(&relay);
    relay.upstream.on("POST", "/store", 200, "{}");
    let body = r#"{"imdb_id":"0133093","languages":"en"}"#;

    search_req(&relay, body).await;
    search_req(&relay, body).await;
    assert_eq!(calls(&relay, "/subdl/search"), 1);
    let key = search_key(&serde_json::from_str(body).unwrap());
    assert!(key.starts_with("POST:/api/v1/subtitles/search:v1:"));
    assert!(relay.state.cache.get(&key).await.is_some());

    post_json(&relay, "/api/v1/subtitles/search/", body).await;
    post_json(&relay, "/api/v1/subtitles/search/", body).await;
    assert_eq!(calls(&relay, "/subdl/search"), 3);

    post_json(&relay, "/feedback", r#"{"message":"hi"}"#).await;
    post_json(&relay, "/feedback", r#"{"message":"hi"}"#).await;
    assert_eq!(calls(&relay, "/store"), 2);

    // An unparsed body (a pass-through type) has nothing to fingerprint: it
    // goes upstream uncached rather than sharing one key.
    for _ in 0..2 {
        relay
            .request(
                Request::post("/api/v1/subtitles/search")
                    .header("content-type", "application/octet-stream")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await;
    }
    assert_eq!(calls(&relay, "/subdl/search"), 5);
}

/// With the limit on and spent, a cached route still answers from the cache;
/// a miss on another proxied route is refused with the Elixir 429.
#[tokio::test]
async fn hit_skips_rate_limit() {
    let relay = limited_relay().await;
    tmdb_ok(&relay, "/tmdb/movies/search");
    tmdb_ok(&relay, "/tmdb/movies/1");
    assert_eq!(relay.get("/tmdb/movies/1").await.status, StatusCode::OK);
    for i in 2..=300 {
        let resp = relay.get(&format!("/tmdb/movies/search?_={i}")).await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
    let refused = relay.get("/tvdb/series/1").await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header(&refused, "retry-after"), Some("60"));
    assert_eq!(
        header(&refused, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(cache_control(&refused), "private, no-store");
    assert_eq!(
        refused.json(),
        json!({"error": "Too many requests", "message": "Rate limit exceeded. Please try again later."})
    );
    assert_eq!(
        &refused.body[..],
        br#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#
    );
    assert_eq!(calls(&relay, "/tvdb/series/1"), 0);

    let cached = relay.get("/tmdb/movies/1").await;
    assert_eq!(cached.status, StatusCode::OK);
    assert_eq!(calls(&relay, "/tmdb/movies/1"), 1);

    // /configuration is TMDB-backed and in the limited set; /health is not.
    assert_eq!(
        relay.get("/configuration").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(relay.get("/health").await.status, StatusCode::OK);
    let metrics = relay.get("/metrics").await.text();
    assert!(
        metrics.contains("metadata_relay_rate_limited_total 2"),
        "{metrics}"
    );
}

/// The fingerprint is sha256 of `:erlang.term_to_binary/1` of the
/// canonicalised params, byte for byte, so Redis entries are shared with the
/// Elixir relay. Digests computed by Elixir 1.18 / OTP 28 at the pin's
/// canonicalisation (`JSON.decode!`, non-objects under `"_json"`).
#[test]
fn body_fingerprint_matches_elixir() {
    let cases = [
        (
            r#"{"imdb_id":"0133093","languages":"en"}"#,
            "42ab712bf59ffd581e6e695b705c0a8c4e498104ffe8d443f14e2991f2c20e28",
        ),
        (
            r#"{"languages":"en","imdb_id":"0133093"}"#,
            "42ab712bf59ffd581e6e695b705c0a8c4e498104ffe8d443f14e2991f2c20e28",
        ),
        (
            "{}",
            "4309bcba566dde47811c47fa17eda8251761909a39934d3ae48cb5fb2f90cb14",
        ),
        (
            r#"{"a":[1,2,255],"b":[256,-1],"c":1.5,"d":-0.25,"e":null,"f":true,"g":false,"h":{"z":1,"y":[{"k":"v"}]},"i":"été","j":4294967296,"k":-2147483649,"l":[],"m":2147483647,"n":-2147483648}"#,
            "cf75c5f4d631a6da288bf954c1d73ed88ccbc1446c9dd53049d9c13dcc6186b7",
        ),
        (
            "[1,2]",
            "c542ecb77965c0262c43f9896bc030acdf54ba9449c67aed80d5a1509a913c36",
        ),
        (
            r#"{"x":1e2,"y":18446744073709551615,"z":-9223372036854775808}"#,
            "08155ee3b20bb25e04fe6f862adccd2506fb3704db9f259214c8422d3fa38b77",
        ),
        (
            r#"{"B":1,"a":2,"aa":3,"é":4}"#,
            "683d0e96b7273b9f9158395b1473489b48e510c9e1e7dde4c49e9f02960d29e3",
        ),
    ];
    for (json, digest) in cases {
        let params = mydia_relay::ops::body::parse_json(json.as_bytes()).unwrap();
        assert_eq!(body_fingerprint(&params), digest, "{json}");
    }
}

/// A GET that `Plug.Cache` skips (ops routes) is never stored or made public.
#[tokio::test]
async fn skipped_get_paths_are_not_cached() {
    let relay = relay().await;
    let resp = relay.get("/health").await;
    assert_eq!(cache_control(&resp), "private, no-store");
    assert!(relay.state.cache.get("GET:/health:").await.is_none());
}

#[tokio::test]
async fn a_private_route_is_not_cached_under_a_doubled_slash_either() {
    let routes = test_routes().route("/backup/v1/vaults/{id}", get(forward));
    let relay = TestRelay::with_routes(&[], routes).await;
    relay
        .upstream
        .on("GET", "/backup/v1/vaults/1", 200, r#"{"private":true}"#);
    for _ in 0..2 {
        let resp = relay.get("//backup/v1/vaults/1").await;
        assert_eq!(resp.status, StatusCode::OK);
    }
    assert_eq!(calls(&relay, "/backup/v1/vaults/1"), 2);
}
