//! `/music/**` and `/openlibrary/**`. The pinned Elixir has no `ExUnit` tests for
//! `Music.*` or `OpenLibrary.*`; these are derived from the handler, client and
//! `Router.handle_*_request` code, through the full app.

#![allow(
    non_snake_case,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests are named <area>__<behaviour>"
)]

use crate::support;

use axum::http::StatusCode;
use bytes::Bytes;
use serde_json::{Value, json};
use support::TestRelay;

const MB_UA: &str = "MetadataRelay/1.0 ( https://github.com/mydia-org/mydia )";
const OL_UA: &str = "MetadataRelay/1.0 (https://github.com/my-org/metadata-relay)";
const MBID: &str = "5b11f4ce-a62d-471e-81fc-a69a8278c7da";

fn json_on(relay: &TestRelay, path: &str, status: u16, body: &Value) {
    let body = Bytes::from(body.to_string());
    relay.upstream.on_fn("GET", path, move |_| {
        (
            status,
            vec![("content-type".into(), "application/json".into())],
            body.clone(),
        )
    });
}

fn paths(relay: &TestRelay) -> Vec<String> {
    relay
        .upstream
        .requests()
        .into_iter()
        .map(|r| r.path_and_query)
        .collect()
}

fn ua(relay: &TestRelay, i: usize) -> String {
    relay.upstream.requests()[i]
        .headers
        .get("user-agent")
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

fn content_type(resp: &support::TestResponse) -> String {
    resp.headers
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default()
}

// ---- /music: MusicBrainz detail routes ----

async fn detail(route: &str, upstream_path: &str) {
    let relay = TestRelay::new().await;
    let body = json!({"id": MBID, "name": "x"});
    json_on(&relay, upstream_path, 200, &body);
    let resp = relay.get(route).await;
    assert_eq!(resp.status, StatusCode::OK, "{route}");
    assert_eq!(resp.json(), body);
    assert_eq!(content_type(&resp), "application/json; charset=utf-8");
    assert_eq!(paths(&relay), [upstream_path]);
    assert_eq!(ua(&relay, 0), MB_UA);
    assert_eq!(
        relay.upstream.requests()[0].headers["accept"],
        "application/json"
    );
    assert!(
        relay
            .state
            .metrics
            .render()
            .contains(r#"service="musicbrainz",status="ok""#)
            || relay
                .state
                .metrics
                .render()
                .contains(r#"status="ok",service="musicbrainz""#)
    );
}

#[tokio::test]
async fn music__artist_asks_for_url_rels_genres_and_release_groups() {
    detail(
        &format!("/music/artist/{MBID}"),
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
    )
    .await;
}

#[tokio::test]
async fn music__release_asks_for_recordings_credits_labels_groups_and_genres() {
    detail(
        &format!("/music/release/{MBID}"),
        &format!(
            "/release/{MBID}?fmt=json&inc=recordings%2Bartist-credits%2Blabels%2Brelease-groups%2Bgenres"
        ),
    )
    .await;
}

#[tokio::test]
async fn music__release_group_asks_for_releases_credits_and_genres() {
    detail(
        &format!("/music/release-group/{MBID}"),
        &format!("/release-group/{MBID}?fmt=json&inc=releases%2Bartist-credits%2Bgenres"),
    )
    .await;
}

#[tokio::test]
async fn music__recording_asks_for_releases_credits_and_genres() {
    detail(
        &format!("/music/recording/{MBID}"),
        &format!("/recording/{MBID}?fmt=json&inc=releases%2Bartist-credits%2Bgenres"),
    )
    .await;
}

#[tokio::test]
async fn music__detail_routes_ignore_caller_params() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
        200,
        &json!({}),
    );
    let resp = relay
        .get(&format!("/music/artist/{MBID}?inc=aliases&fmt=xml"))
        .await;
    assert_eq!(resp.status, StatusCode::OK);
}

#[tokio::test]
async fn music__upstream_error_status_and_body_are_passed_through() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
        404,
        &json!({"error": "Not Found"}),
    );
    let resp = relay.get(&format!("/music/artist/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.json(), json!({"error": "Not Found"}));
    assert!(relay.state.metrics.render().contains("error"));
}

#[tokio::test]
async fn music__upstream_2xx_is_answered_200() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
        203,
        &json!({"a": 1}),
    );
    let resp = relay.get(&format!("/music/artist/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::OK);
}

#[tokio::test]
async fn music__non_json_error_body_is_a_json_string_and_empty_is_empty_string() {
    let relay = TestRelay::new().await;
    relay.upstream.on(
        "GET",
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
        503,
        "Service Unavailable",
    );
    // 503 is retried by Req (`safe_transient`); the stub keeps answering 503.
    let resp = relay.get(&format!("/music/artist/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(resp.text(), r#""Service Unavailable""#);

    let relay = TestRelay::new().await;
    relay.upstream.on(
        "GET",
        &format!("/recording/{MBID}?fmt=json&inc=releases%2Bartist-credits%2Bgenres"),
        400,
        "",
    );
    let resp = relay.get(&format!("/music/recording/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.text(), r#""""#);
}

#[tokio::test]
async fn music__invalid_json_with_json_content_type_is_a_500_with_the_decode_error() {
    let relay = TestRelay::new().await;
    relay.upstream.on_fn(
        "GET",
        &format!("/artist/{MBID}?fmt=json&inc=url-rels%2Bgenres%2Brelease-groups"),
        |_| {
            (
                200,
                vec![("content-type".into(), "application/json".into())],
                Bytes::from("{oops"),
            )
        },
    );
    let resp = relay.get(&format!("/music/artist/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    let body = resp.json();
    assert_eq!(body["error"], "Internal server error");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("%Jason.DecodeError{")
    );
}

#[tokio::test]
async fn music__unreachable_upstream_is_a_500_with_the_transport_error() {
    let relay =
        TestRelay::with_env(&[("RELAY_UPSTREAM_MUSICBRAINZ_URL", "http://127.0.0.1:1")]).await;
    let resp = relay.get(&format!("/music/artist/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        resp.json(),
        json!({
            "error": "Internal server error",
            "message": "%Req.TransportError{reason: :econnrefused}",
        })
    );
}

// ---- /music/search ----

#[tokio::test]
async fn music__search_builds_musicbrainz_query() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/artist?fmt=json&query=Pink+Floyd+%26+Co",
        200,
        &json!({"artists": []}),
    );
    let resp = relay
        .get("/music/search?type=artist&query=Pink%20Floyd%20%26%20Co&limit=5&offset=10")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), json!({"artists": []}));
    // `limit` and `offset` are not forwarded; `type` is the path.
    assert_eq!(paths(&relay), ["/artist?fmt=json&query=Pink+Floyd+%26+Co"]);
    assert_eq!(ua(&relay, 0), MB_UA);
}

#[tokio::test]
async fn music__search_uses_the_type_as_the_path() {
    for kind in ["release", "recording", "artist"] {
        let relay = TestRelay::new().await;
        json_on(
            &relay,
            &format!("/{kind}?fmt=json&query=abbey"),
            200,
            &json!({"k": kind}),
        );
        let resp = relay
            .get(&format!("/music/search?query=abbey&type={kind}"))
            .await;
        assert_eq!(resp.json(), json!({"k": kind}));
    }
}

#[tokio::test]
async fn music__search_without_query_or_type_is_a_400() {
    for q in ["", "?query=x", "?type=artist", "?limit=3"] {
        let relay = TestRelay::new().await;
        let resp = relay.get(&format!("/music/search{q}")).await;
        assert_eq!(resp.status, StatusCode::BAD_REQUEST, "{q}");
        assert_eq!(
            resp.text(),
            r#"{"error":"Missing required parameters: query, type"}"#
        );
        assert_eq!(content_type(&resp), "application/json; charset=utf-8");
        assert!(relay.upstream.requests().is_empty());
        assert!(relay.state.metrics.render().contains("error"));
    }
}

#[tokio::test]
async fn music__search_with_empty_values_still_asks_upstream() {
    let relay = TestRelay::new().await;
    json_on(&relay, "/?fmt=json&query=", 200, &json!({"ok": true}));
    let resp = relay.get("/music/search?query=&type=").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(paths(&relay), ["/?fmt=json&query="]);
}

#[tokio::test]
async fn music__search_with_a_nested_param_is_a_500() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/music/search?query[a]=1&type=artist").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
}

#[tokio::test]
async fn music__search_upstream_error_is_passed_through() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/artist?fmt=json&query=x",
        400,
        &json!({"error": "bad"}),
    );
    let resp = relay.get("/music/search?query=x&type=artist").await;
    assert_eq!(resp.status, StatusCode::BAD_REQUEST);
    assert_eq!(resp.json(), json!({"error": "bad"}));
}

// ---- /music/cover/:id ----

fn image_on(relay: &TestRelay, path: &str, status: u16, bytes: &'static [u8]) {
    relay.upstream.on_fn("GET", path, move |_| {
        (
            status,
            vec![("content-type".into(), "image/jpeg".into())],
            Bytes::from_static(bytes),
        )
    });
}

#[tokio::test]
async fn music__cover_serves_the_500px_front_image_as_jpeg() {
    let relay = TestRelay::new().await;
    image_on(
        &relay,
        &format!("/release/{MBID}/front-500"),
        200,
        b"\xff\xd8JPEG\xff\xd9",
    );
    let resp = relay.get(&format!("/music/cover/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), b"\xff\xd8JPEG\xff\xd9");
    assert_eq!(content_type(&resp), "image/jpeg; charset=utf-8");
    assert_eq!(paths(&relay), [format!("/release/{MBID}/front-500")]);
    assert_eq!(ua(&relay, 0), MB_UA);
    // Not counted as a metadata request.
    assert!(!relay.state.metrics.render().contains("musicbrainz"));
}

#[tokio::test]
async fn music__cover_falls_back_to_the_full_size_front_on_404() {
    let relay = TestRelay::new().await;
    image_on(&relay, &format!("/release/{MBID}/front"), 200, b"FULL");
    let resp = relay.get(&format!("/music/cover/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.body.as_ref(), b"FULL");
    assert_eq!(
        paths(&relay),
        [
            format!("/release/{MBID}/front-500"),
            format!("/release/{MBID}/front")
        ]
    );
}

#[tokio::test]
async fn music__cover_404_on_both_sizes_is_not_found() {
    let relay = TestRelay::new().await;
    let resp = relay.get(&format!("/music/cover/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(resp.text(), "Not found");
    assert!(resp.headers.get("content-type").is_none());
    assert_eq!(relay.upstream.requests().len(), 2);
}

#[tokio::test]
async fn music__cover_other_upstream_status_is_upstream_error_without_fallback() {
    let relay = TestRelay::new().await;
    image_on(&relay, &format!("/release/{MBID}/front-500"), 403, b"no");
    let resp = relay.get(&format!("/music/cover/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::FORBIDDEN);
    assert_eq!(resp.text(), "Upstream error");
    assert_eq!(relay.upstream.requests().len(), 1);
}

#[tokio::test]
async fn music__cover_unreachable_upstream_is_a_500_with_the_inspected_reason() {
    let relay = TestRelay::with_env(&[("RELAY_UPSTREAM_COVERART_URL", "http://127.0.0.1:1")]).await;
    let resp = relay.get(&format!("/music/cover/{MBID}")).await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), "%Req.TransportError{reason: :econnrefused}");
}

// ---- /openlibrary ----

#[tokio::test]
async fn openlibrary__isbn_asks_the_books_api() {
    let relay = TestRelay::new().await;
    let body = json!({"ISBN:9780140328721": {"title": "Fantastic Mr Fox"}});
    json_on(
        &relay,
        "/api/books?bibkeys=ISBN%3A9780140328721&jscmd=data&format=json",
        200,
        &body,
    );
    let resp = relay.get("/openlibrary/isbn/9780140328721?x=1").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), body);
    assert_eq!(content_type(&resp), "application/json; charset=utf-8");
    assert_eq!(
        paths(&relay),
        ["/api/books?bibkeys=ISBN%3A9780140328721&jscmd=data&format=json"]
    );
    assert_eq!(ua(&relay, 0), OL_UA);
    assert_eq!(
        relay.upstream.requests()[0].headers["accept"],
        "application/json"
    );
}

#[tokio::test]
async fn openlibrary__isbn_escapes_the_value_in_the_query() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/api/books?bibkeys=ISBN%3A97%2B8+1&jscmd=data&format=json",
        200,
        &json!({}),
    );
    let resp = relay.get("/openlibrary/isbn/97%2B8%201").await;
    assert_eq!(resp.status, StatusCode::OK);
}

#[tokio::test]
async fn openlibrary__search_forwards_every_caller_param_sorted_by_key() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/search.json?author=Roald+Dahl&limit=3&q=fox+%26+co&title=Fox",
        200,
        &json!({"numFound": 1, "docs": []}),
    );
    let resp = relay
        .get("/openlibrary/search?title=Fox&q=fox%20%26%20co&limit=3&author=Roald%20Dahl")
        .await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), json!({"numFound": 1, "docs": []}));
    assert_eq!(ua(&relay, 0), OL_UA);
}

#[tokio::test]
async fn openlibrary__search_without_params_keeps_the_empty_query_mark() {
    let relay = TestRelay::new().await;
    json_on(&relay, "/search.json?", 200, &json!({"docs": []}));
    let resp = relay.get("/openlibrary/search").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(paths(&relay), ["/search.json?"]);
}

#[tokio::test]
async fn openlibrary__search_with_a_nested_param_is_a_500() {
    let relay = TestRelay::new().await;
    let resp = relay.get("/openlibrary/search?q[a]=1").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.text(), r#"{"error":"Internal Server Error"}"#);
}

#[tokio::test]
async fn openlibrary__works_asks_the_work_json_without_a_query() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/works/OL45883W.json",
        200,
        &json!({"key": "/works/OL45883W"}),
    );
    let resp = relay.get("/openlibrary/works/OL45883W?foo=bar").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), json!({"key": "/works/OL45883W"}));
    assert_eq!(paths(&relay), ["/works/OL45883W.json"]);
    assert_eq!(ua(&relay, 0), OL_UA);
}

#[tokio::test]
async fn openlibrary__authors_asks_the_author_json_without_a_query() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/authors/OL34184A.json",
        200,
        &json!({"name": "Dahl"}),
    );
    let resp = relay.get("/openlibrary/authors/OL34184A").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.json(), json!({"name": "Dahl"}));
    assert_eq!(paths(&relay), ["/authors/OL34184A.json"]);
}

#[tokio::test]
async fn openlibrary__upstream_error_status_and_body_are_passed_through() {
    let relay = TestRelay::new().await;
    json_on(
        &relay,
        "/works/OL1W.json",
        404,
        &json!({"error": "notfound", "key": "/works/OL1W"}),
    );
    let resp = relay.get("/openlibrary/works/OL1W").await;
    assert_eq!(resp.status, StatusCode::NOT_FOUND);
    assert_eq!(
        resp.json(),
        json!({"error": "notfound", "key": "/works/OL1W"})
    );
    let metrics = relay.state.metrics.render();
    assert!(metrics.contains("openlibrary") && metrics.contains("error"));
}

#[tokio::test]
async fn openlibrary__non_json_body_is_a_json_string() {
    let relay = TestRelay::new().await;
    relay.upstream.on_fn("GET", "/authors/OL2A.json", |_| {
        (
            200,
            vec![("content-type".into(), "text/html".into())],
            Bytes::from("<html>"),
        )
    });
    let resp = relay.get("/openlibrary/authors/OL2A").await;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(resp.text(), r#""<html>""#);
}

#[tokio::test]
async fn openlibrary__invalid_json_with_json_content_type_is_a_500() {
    let relay = TestRelay::new().await;
    relay.upstream.on_fn("GET", "/works/OL3W.json", |_| {
        (
            200,
            vec![("content-type".into(), "application/json".into())],
            Bytes::from("["),
        )
    });
    let resp = relay.get("/openlibrary/works/OL3W").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(resp.json()["error"], "Internal server error");
}

#[tokio::test]
async fn openlibrary__unreachable_upstream_is_a_500_with_the_transport_error() {
    let relay =
        TestRelay::with_env(&[("RELAY_UPSTREAM_OPENLIBRARY_URL", "http://127.0.0.1:1")]).await;
    let resp = relay.get("/openlibrary/authors/OL1A").await;
    assert_eq!(resp.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        resp.json(),
        json!({
            "error": "Internal server error",
            "message": "%Req.TransportError{reason: :econnrefused}",
        })
    );
}
