//! `test/metadata_relay/tmdb/handler_test.exs`, the TMDB cases of
//! `atom_exhaustion_test.exs`, and one test per TMDB route, all through the
//! full app (cache and proxy rate limit included).

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "ported tests are named <elixir file stem>__<test name>"
)]

use crate::support;

use axum::http::StatusCode;
use serde_json::{Value, json};
use support::TestRelay;

const KEY: &str = "test_api_key_12345";

async fn relay() -> TestRelay {
    TestRelay::with_env(&[("TMDB_API_KEY", KEY)]).await
}

fn collection_fixture() -> Value {
    json!({
        "id": 10,
        "name": "Star Wars Collection",
        "overview": "The Star Wars saga.",
        "poster_path": "/collection-poster.jpg",
        "backdrop_path": "/collection-backdrop.jpg",
        "parts": [
            {"id": 11, "title": "Star Wars", "release_date": "1977-05-25", "vote_average": 8.6},
            {"id": 1891, "title": "The Empire Strikes Back", "release_date": "1980-05-17", "vote_average": 8.4}
        ]
    })
}

fn person_search_fixture() -> Value {
    json!({"page": 1, "results": [{"id": 31, "name": "Ione Marsh", "popularity": 12.5}],
           "total_pages": 1, "total_results": 1})
}

fn person_fixture() -> Value {
    json!({"id": 31, "name": "Ione Marsh", "combined_credits": {"cast": [{"id": 500}], "crew": []}})
}

fn watch_providers_fixture() -> Value {
    json!({"results": [{"provider_id": 8001, "provider_name": "Maplestream",
                        "display_priorities": {"CA": 1}}]})
}

/// Registers a JSON answer at `path_and_query` and returns its exact bytes.
fn on_json(relay: &TestRelay, path_and_query: &str, status: u16, body: &Value) -> Vec<u8> {
    let bytes = body.to_string().into_bytes();
    let b = bytes.clone();
    relay.upstream.on_fn("GET", path_and_query, move |_| {
        (
            status,
            vec![(
                "content-type".into(),
                "application/json;charset=utf-8".into(),
            )],
            b.clone().into(),
        )
    });
    bytes
}

fn seen(relay: &TestRelay) -> Vec<String> {
    relay
        .upstream
        .requests()
        .into_iter()
        .map(|r| r.path_and_query)
        .collect()
}

// ---- get_collection ----

#[tokio::test]
async fn handler_test__get_collection_retrieves_a_collection_by_id() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/collection/10?api_key={KEY}"),
        200,
        &collection_fixture(),
    );
    let resp = relay.get("/tmdb/collections/10").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    assert_eq!(resp.json()["name"], "Star Wars Collection");
}

#[tokio::test]
async fn handler_test__get_collection_forwards_the_language_query_param_to_tmdb() {
    let relay = relay().await;
    on_json(
        &relay,
        &format!("/collection/10?api_key={KEY}&language=fr-FR"),
        200,
        &collection_fixture(),
    );
    let resp = relay.get("/tmdb/collections/10?language=fr-FR").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        seen(&relay),
        vec![format!("/collection/10?api_key={KEY}&language=fr-FR")]
    );
}

#[tokio::test]
async fn handler_test__get_collection_returns_the_tmdb_body_unmodified_including_nested_parts() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/collection/10?api_key={KEY}"),
        200,
        &collection_fixture(),
    );
    let resp = relay.get("/tmdb/collections/10").await;
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    let body = resp.json();
    assert_eq!(body, collection_fixture());
    let ids: Vec<_> = body["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].clone())
        .collect();
    assert_eq!(ids, vec![json!(11), json!(1891)]);
}

#[tokio::test]
async fn handler_test__get_collection_handles_collection_not_found() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/collection/999999999?api_key={KEY}"),
        404,
        &json!({"status_message": "The resource could not be found."}),
    );
    let resp = relay.get("/tmdb/collections/999999999").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

// ---- GET /tmdb/collections/:id ----

#[tokio::test]
async fn handler_test__get_tmdb_collections_id_dispatches_to_the_handler_and_returns_the_tmdb_body_verbatim()
 {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/collection/10?api_key={KEY}&language=en-US"),
        200,
        &collection_fixture(),
    );
    let resp = relay.get("/tmdb/collections/10?language=en-US").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
    assert_eq!(
        resp.headers["cache-control"]
            .to_str()
            .unwrap()
            .split(',')
            .next(),
        Some("public")
    );
}

#[tokio::test]
async fn handler_test__get_tmdb_collections_id_forwards_the_language_query_param_through_the_route_to_tmdb()
 {
    let relay = relay().await;
    on_json(
        &relay,
        &format!("/collection/10?api_key={KEY}&language=fr-FR"),
        200,
        &collection_fixture(),
    );
    let resp = relay.get("/tmdb/collections/10?language=fr-FR").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert!(seen(&relay)[0].contains("language=fr-FR"));
}

#[tokio::test]
async fn handler_test__get_tmdb_collections_id_propagates_a_tmdb_404_with_its_status_and_error_body()
 {
    let relay = relay().await;
    let error = json!({"status_code": 34, "status_message": "The resource you requested could not be found."});
    let bytes = on_json(
        &relay,
        &format!("/collection/999999999?api_key={KEY}&language=en-US"),
        404,
        &error,
    );
    let resp = relay
        .get("/tmdb/collections/999999999?language=en-US")
        .await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

// ---- person ----

#[tokio::test]
async fn handler_test__get_tmdb_person_search_dispatches_to_the_handler_and_returns_the_tmdb_body_verbatim()
 {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/search/person?api_key={KEY}&query=marsh"),
        200,
        &person_search_fixture(),
    );
    let resp = relay.get("/tmdb/person/search?query=marsh").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

#[tokio::test]
async fn handler_test__get_tmdb_person_search_forwards_query_language_page_and_include_adult_to_tmdb()
 {
    let relay = relay().await;
    // Parameters follow `api_key` in key order (Elixir's small-map order).
    let expected = format!(
        "/search/person?api_key={KEY}&include_adult=false&language=fr-FR&page=2&query=marsh"
    );
    on_json(&relay, &expected, 200, &person_search_fixture());
    let resp = relay
        .get("/tmdb/person/search?query=marsh&language=fr-FR&page=2&include_adult=false")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn handler_test__get_tmdb_person_search_propagates_a_tmdb_error_status() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/search/person?api_key={KEY}&query=marsh"),
        401,
        &json!({"status_code": 7, "status_message": "Invalid API key"}),
    );
    let resp = relay.get("/tmdb/person/search?query=marsh").await;
    assert_eq!(resp.status, StatusCode::UNAUTHORIZED);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

#[tokio::test]
async fn handler_test__get_tmdb_person_popular_dispatches_to_the_handler_and_returns_the_tmdb_body_verbatim()
 {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/person/popular?api_key={KEY}"),
        200,
        &person_search_fixture(),
    );
    let resp = relay.get("/tmdb/person/popular").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

#[tokio::test]
async fn handler_test__get_tmdb_person_popular_forwards_language_and_page_to_tmdb() {
    let relay = relay().await;
    let expected = format!("/person/popular?api_key={KEY}&language=fr-FR&page=3");
    on_json(&relay, &expected, 200, &person_search_fixture());
    let resp = relay
        .get("/tmdb/person/popular?language=fr-FR&page=3")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn handler_test__get_tmdb_person_id_dispatches_to_the_handler_and_returns_the_tmdb_body_verbatim()
 {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/person/31?api_key={KEY}&language=en-US"),
        200,
        &person_fixture(),
    );
    let resp = relay.get("/tmdb/person/31?language=en-US").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

#[tokio::test]
async fn handler_test__get_tmdb_person_id_forwards_language_and_append_to_response_to_tmdb() {
    let relay = relay().await;
    let expected =
        format!("/person/31?api_key={KEY}&append_to_response=combined_credits&language=fr-FR");
    on_json(&relay, &expected, 200, &person_fixture());
    let resp = relay
        .get("/tmdb/person/31?language=fr-FR&append_to_response=combined_credits")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn handler_test__get_tmdb_person_id_propagates_a_tmdb_404_with_its_status_and_error_body() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/person/999999999?api_key={KEY}"),
        404,
        &json!({"status_code": 34, "status_message": "The resource you requested could not be found."}),
    );
    let resp = relay.get("/tmdb/person/999999999").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
}

// ---- watch providers ----

#[tokio::test]
async fn handler_test__get_tmdb_watch_providers_type_movie_forwards_watch_region_and_returns_the_body_verbatim()
 {
    let relay = relay().await;
    let expected = format!("/watch/providers/movie?api_key={KEY}&watch_region=CA");
    let bytes = on_json(&relay, &expected, 200, &watch_providers_fixture());
    let resp = relay
        .get("/tmdb/watch/providers/movie?watch_region=CA")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn handler_test__get_tmdb_watch_providers_type_tv_forwards_watch_region_and_returns_the_body_verbatim()
 {
    let relay = relay().await;
    let expected = format!("/watch/providers/tv?api_key={KEY}&watch_region=CA");
    let bytes = on_json(&relay, &expected, 200, &watch_providers_fixture());
    let resp = relay.get("/tmdb/watch/providers/tv?watch_region=CA").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn handler_test__get_tmdb_watch_providers_type_an_unknown_type_is_a_404_and_never_reaches_tmdb()
 {
    let relay = relay().await;
    let resp = relay.get("/tmdb/watch/providers/music").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), r#"{"error":"Not found"}"#);
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
    assert!(relay.upstream.requests().is_empty());
}

// ---- atom_exhaustion_test (the functional case) ----

#[tokio::test]
async fn atom_exhaustion_test__an_arbitrary_unrecognized_param_name_is_still_forwarded_verbatim_to_tmdb()
 {
    let relay = relay().await;
    let expected = format!("/search/movie?api_key={KEY}&novel_param_42_7=hello&query=batman");
    on_json(&relay, &expected, 200, &json!({"results": []}));
    let resp = relay
        .get("/tmdb/movies/search?query=batman&novel_param_42_7=hello")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

// ---- one test per route ----

#[tokio::test]
async fn every_tmdb_route_forwards_to_its_tmdb_path() {
    let cases: &[(&str, &str)] = &[
        ("/configuration", "/configuration"),
        ("/tmdb/movies/search?query=x", "/search/movie"),
        ("/tmdb/tv/search?query=x", "/search/tv"),
        ("/tmdb/movies/trending", "/trending/movie/week"),
        ("/tmdb/tv/trending", "/trending/tv/week"),
        ("/tmdb/movies/popular", "/movie/popular"),
        ("/tmdb/tv/popular", "/tv/popular"),
        ("/tmdb/movies/upcoming", "/movie/upcoming"),
        ("/tmdb/movies/now_playing", "/movie/now_playing"),
        ("/tmdb/tv/on_the_air", "/tv/on_the_air"),
        ("/tmdb/tv/airing_today", "/tv/airing_today"),
        ("/tmdb/movies/discover", "/discover/movie"),
        ("/tmdb/tv/discover", "/discover/tv"),
        ("/tmdb/genre/movie", "/genre/movie/list"),
        ("/tmdb/genre/tv", "/genre/tv/list"),
        ("/tmdb/person/search?query=x", "/search/person"),
        ("/tmdb/person/popular", "/person/popular"),
        ("/tmdb/person/31", "/person/31"),
        ("/tmdb/list/7", "/list/7"),
        ("/tmdb/collections/10", "/collection/10"),
        ("/tmdb/movies/550", "/movie/550"),
        ("/tmdb/movies/550/images", "/movie/550/images"),
        ("/tmdb/tv/shows/1399", "/tv/1399"),
        ("/tmdb/tv/shows/1399/images", "/tv/1399/images"),
        ("/tmdb/tv/shows/1399/2", "/tv/1399/season/2"),
        ("/tmdb/watch/providers/movie", "/watch/providers/movie"),
        ("/tmdb/watch/providers/tv", "/watch/providers/tv"),
    ];
    for (route, upstream) in cases {
        let relay = relay().await;
        let (path, query) = route
            .split_once('?')
            .map_or((*route, None), |(p, q)| (p, Some(q)));
        let mut expected = format!("{upstream}?api_key={KEY}");
        if let Some(q) = query {
            expected.push('&');
            expected.push_str(q);
        }
        let body = json!({"route": route});
        let bytes = on_json(&relay, &expected, 200, &body);
        let resp = relay
            .get(&format!(
                "{path}{}",
                query.map_or(String::new(), |q| format!("?{q}"))
            ))
            .await;
        assert_eq!(resp.status, StatusCode::OK, "{route}");
        assert_eq!(resp.body.as_ref(), bytes.as_slice(), "{route}");
        assert_eq!(seen(&relay), vec![expected], "{route}");
    }
}

#[tokio::test]
async fn static_tmdb_routes_win_over_the_id_routes() {
    let relay = relay().await;
    on_json(
        &relay,
        &format!("/search/movie?api_key={KEY}"),
        200,
        &json!({"hit": "search"}),
    );
    let resp = relay.get("/tmdb/movies/search").await;
    assert_eq!(resp.json(), json!({"hit": "search"}));
    // `images` is a route of its own, never the season "images".
    on_json(
        &relay,
        &format!("/tv/5/images?api_key={KEY}"),
        200,
        &json!({"hit": "images"}),
    );
    assert_eq!(
        relay.get("/tmdb/tv/shows/5/images").await.json(),
        json!({"hit": "images"})
    );
}

// ---- parameters ----

#[tokio::test]
async fn a_caller_supplied_api_key_is_dropped_and_the_relay_key_goes_first() {
    let relay = relay().await;
    let expected = format!("/search/movie?api_key={KEY}&query=batman");
    on_json(&relay, &expected, 200, &json!({"results": []}));
    let resp = relay
        .get("/tmdb/movies/search?api_key=evil&query=batman&api_key=worse")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn parameters_are_encoded_as_uri_encode_query_does() {
    let relay = relay().await;
    // Space is `+`, `~` stays, `*` and `/` are escaped; a repeated key keeps
    // its last value.
    let expected = format!("/search/movie?api_key={KEY}&query=a+b%2Fc%2A~%C3%A9&year=2");
    on_json(&relay, &expected, 200, &json!({"results": []}));
    let resp = relay
        .get("/tmdb/movies/search?query=a%20b%2Fc*~%C3%A9&year=1&year=2")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(seen(&relay), vec![expected]);
}

#[tokio::test]
async fn a_path_id_is_decoded_then_escaped_for_the_tmdb_path() {
    let relay = relay().await;
    on_json(
        &relay,
        &format!("/movie/a%20b%3Fc?api_key={KEY}"),
        200,
        &json!({}),
    );
    let resp = relay.get("/tmdb/movies/a%20b%3Fc").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        seen(&relay),
        vec![format!("/movie/a%20b%3Fc?api_key={KEY}")]
    );
}

#[tokio::test]
async fn a_nested_query_parameter_is_a_500_as_uri_encode_query_raises_on_a_map() {
    let relay = relay().await;
    let resp = relay.get("/tmdb/movies/search?a%5Bb%5D=1").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
    assert!(relay.upstream.requests().is_empty());
}

// ---- error mapping ----

#[tokio::test]
async fn a_missing_tmdb_api_key_is_a_500_and_never_reaches_tmdb() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
    assert_eq!(
        resp.headers["content-type"],
        "application/json; charset=utf-8"
    );
    assert!(relay.upstream.requests().is_empty());
    assert!(!relay.state.metrics.render().contains("tmdb"));
}

#[tokio::test]
async fn a_blank_tmdb_api_key_is_sent_as_it_is() {
    let relay = TestRelay::with_env(&[("TMDB_API_KEY", "")]).await;
    on_json(&relay, "/movie/popular?api_key=", 200, &json!({"ok": true}));
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::OK);
}

#[tokio::test]
async fn upstream_429_is_relayed_with_its_status_and_body() {
    let relay = relay().await;
    let bytes = on_json(
        &relay,
        &format!("/movie/popular?api_key={KEY}"),
        429,
        &json!({"status_code": 25, "status_message": "Your request count is over the allowed limit."}),
    );
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(resp.body.as_ref(), bytes.as_slice());
    // Req retries a 429 three times before giving up.
    assert_eq!(relay.upstream.requests().len(), 4);
    assert_eq!(
        relay.state.metrics.render(),
        "# TYPE metadata_relay_requests_total counter\n\
         metadata_relay_requests_total{service=\"tmdb\",status=\"error\"} 1"
    );
}

#[tokio::test]
async fn an_error_answer_is_not_cached_and_a_success_is() {
    let relay = relay().await;
    relay
        .upstream
        .on("GET", &format!("/movie/popular?api_key={KEY}"), 404, "{}");
    assert_eq!(
        relay.get("/tmdb/movies/popular").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        relay.get("/tmdb/movies/popular").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(relay.upstream.requests().len(), 2);

    let relay = self::relay().await;
    on_json(
        &relay,
        &format!("/tv/popular?api_key={KEY}"),
        200,
        &json!({"a": 1}),
    );
    relay.get("/tmdb/tv/popular").await;
    relay.get("/tmdb/tv/popular").await;
    assert_eq!(relay.upstream.requests().len(), 1);
    // A cache hit counts as an answer too (the layer, not the handler).
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains("metadata_relay_requests_total{service=\"tmdb\",status=\"ok\"} 2")
    );
}

#[tokio::test]
async fn a_2xx_other_than_200_is_answered_as_200() {
    let relay = relay().await;
    on_json(
        &relay,
        &format!("/movie/popular?api_key={KEY}"),
        201,
        &json!({"a": 1}),
    );
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), r#"{"a":1}"#);
}

#[tokio::test]
async fn a_non_json_answer_is_written_as_a_json_string() {
    let relay = relay().await;
    relay.upstream.on(
        "GET",
        &format!("/movie/popular?api_key={KEY}"),
        502,
        "Bad \"gateway\"",
    );
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::BAD_GATEWAY);
    assert_eq!(resp.text(), r#""Bad \"gateway\"""#);
}

#[tokio::test]
async fn an_empty_answer_is_an_empty_json_string() {
    let relay = relay().await;
    relay
        .upstream
        .on("GET", &format!("/movie/popular?api_key={KEY}"), 200, "");
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), r#""""#);
}

#[tokio::test]
async fn a_json_content_type_with_an_invalid_body_is_a_500_with_the_decode_error() {
    let relay = relay().await;
    relay
        .upstream
        .on_fn("GET", &format!("/movie/popular?api_key={KEY}"), |_| {
            (
                200,
                vec![("content-type".into(), "application/json".into())],
                "{oops".into(),
            )
        });
    let resp = relay.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    let body = resp.json();
    assert_eq!(body["error"], "Internal server error");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("%Jason.DecodeError{position: 1,")
    );
}

#[tokio::test]
async fn an_upstream_that_cannot_be_reached_is_a_500_with_the_transport_error() {
    // Nothing listens on port 1.
    let dead = TestRelay::with_env(&[
        ("TMDB_API_KEY", KEY),
        ("RELAY_UPSTREAM_TMDB_URL", "http://127.0.0.1:1"),
    ])
    .await;
    let resp = dead.get("/tmdb/movies/popular").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        resp.json(),
        json!({"error": "Internal server error",
               "message": "%Req.TransportError{reason: :econnrefused}"})
    );
}

#[tokio::test]
async fn proxy_rate_limit_covers_the_tmdb_routes() {
    let relay =
        TestRelay::with_env(&[("TMDB_API_KEY", KEY), ("RELAY_PROXY_RATE_LIMIT", "true")]).await;
    for i in 0..300 {
        on_json(
            &relay,
            &format!("/movie/{i}?api_key={KEY}"),
            200,
            &json!({}),
        );
        let resp = relay.get(&format!("/tmdb/movies/{i}")).await;
        assert_eq!(resp.status, StatusCode::OK, "request {i}");
    }
    let resp = relay.get("/tmdb/movies/301").await;
    assert_eq!(resp.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_path_id_cannot_reach_another_tmdb_endpoint() {
    let relay = relay().await;
    for path in [
        "/tmdb/movies/..%2Fauthentication%2Fguest_session%2Fnew",
        "/tmdb/movies/%2E%2E",
        "/tmdb/tv/shows/1/..%2F..%2F..%2Faccount",
    ] {
        relay.get(path).await;
    }
    let seen = seen(&relay);
    assert!(!seen.is_empty());
    for url in seen {
        assert!(
            url.starts_with("/movie/") || url.starts_with("/tv/1/season/"),
            "{url}"
        );
    }
}
