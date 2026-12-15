//! `parity replay`: the same requests against two servers, compared after
//! normalization. Each test runs two in-process axum servers.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::collections::BTreeMap;

use axum::Router;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use mydia_parity::replay::{Outcome, Replay, Report, RequestFile, run};
use serde_json::{Value, json};

/// Serves `router` on a free local port and returns its base URL.
async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

/// One server answering `GET /x` with `status` and `body`.
async fn fixed(status: StatusCode, body: Value) -> String {
    serve(Router::new().route(
        "/x",
        get(move || async move { (status, axum::Json(body)).into_response() }),
    ))
    .await
}

async fn replay(left: &str, right: &str, toml: &str) -> Vec<Outcome> {
    let file = RequestFile::parse(toml).unwrap();
    let cfg = Replay {
        left: left.to_owned(),
        right: right.to_owned(),
        api_key: Some("mydia_ak_test".to_owned()),
        vars: BTreeMap::new(),
    };
    run(&cfg, &file).await.unwrap().outcomes
}

fn mismatches(outcomes: &[Outcome]) -> Vec<&Outcome> {
    outcomes.iter().filter(|o| !o.matched()).collect()
}

const GET_X: &str = r#"
[[request]]
name = "x"
method = "GET"
path = "/x"
"#;

#[tokio::test]
async fn identical_responses_pass() {
    // Same document, keys written in a different order.
    let left = serve(Router::new().route(
        "/x",
        get(|| async {
            (
                [("content-type", "application/json")],
                r#"{"a":1,"b":{"c":2,"d":[1,2]}}"#,
            )
        }),
    ))
    .await;
    let right = serve(Router::new().route(
        "/x",
        get(|| async {
            (
                [("content-type", "application/json")],
                r#"{"b":{"d":[1,2],"c":2},"a":1}"#,
            )
        }),
    ))
    .await;
    let outcomes = replay(&left, &right, GET_X).await;
    assert_eq!(outcomes.len(), 1);
    assert!(mismatches(&outcomes).is_empty(), "{outcomes:#?}");
}

#[tokio::test]
async fn ignored_paths_do_not_count() {
    let left = fixed(
        StatusCode::OK,
        json!({"ts": 1, "data": [{"id": 1, "updated_at": "a"}, {"id": 2, "updated_at": "b"}]}),
    )
    .await;
    let right = fixed(
        StatusCode::OK,
        json!({"ts": 2, "data": [{"id": 1, "updated_at": "c"}, {"id": 2, "updated_at": "d"}]}),
    )
    .await;

    let without = replay(&left, &right, GET_X).await;
    assert_eq!(mismatches(&without).len(), 1, "differs without ignores");

    let with = replay(
        &left,
        &right,
        &format!("{GET_X}ignore = [\"$.ts\", \"$.data[*].updated_at\"]\n"),
    )
    .await;
    assert!(mismatches(&with).is_empty(), "{with:#?}");
}

#[tokio::test]
async fn array_sort_by_key_makes_order_irrelevant() {
    let left = fixed(
        StatusCode::OK,
        json!({"data": [{"key": "b", "v": 2}, {"key": "a", "v": 1}]}),
    )
    .await;
    let right = fixed(
        StatusCode::OK,
        json!({"data": [{"key": "a", "v": 1}, {"key": "b", "v": 2}]}),
    )
    .await;

    let without = replay(&left, &right, GET_X).await;
    assert_eq!(
        mismatches(&without).len(),
        1,
        "order counts without sorting"
    );

    let with = replay(
        &left,
        &right,
        &format!("{GET_X}sort_arrays_by = {{ \"$.data\" = \"key\" }}\n"),
    )
    .await;
    assert!(mismatches(&with).is_empty(), "{with:#?}");
}

#[tokio::test]
async fn status_mismatch_fails_with_diff() {
    let left = fixed(StatusCode::OK, json!({"error": "same"})).await;
    let right = fixed(StatusCode::NOT_FOUND, json!({"error": "same"})).await;
    let outcomes = replay(&left, &right, GET_X).await;
    let bad = mismatches(&outcomes);
    assert_eq!(bad.len(), 1);
    let diff = bad[0].diff.as_deref().unwrap();
    assert!(diff.contains("--- left"), "{diff}");
    assert!(diff.contains("+++ right"), "{diff}");
    assert!(diff.contains("-status: 200"), "{diff}");
    assert!(diff.contains("+status: 404"), "{diff}");
}

#[tokio::test]
async fn api_key_vars_and_body_are_sent() {
    // Echoes the method, path, key header and body back.
    let echo = || {
        Router::new().fallback(
            |method: axum::http::Method, uri: axum::http::Uri, headers: HeaderMap, body: String| async move {
                axum::Json(json!({
                    "method": method.as_str(),
                    "path": uri.path(),
                    "key": headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                    "body": body,
                }))
            },
        )
    };
    let left = serve(echo()).await;
    let right = serve(echo()).await;
    let file = RequestFile::parse(
        r#"
[[request]]
name = "put"
method = "PUT"
path = "/config/{key}"
body = { value = "{val}" }

[[request]]
name = "anonymous"
method = "GET"
path = "/config"
auth = false
"#,
    )
    .unwrap();
    let cfg = Replay {
        left,
        right,
        api_key: Some("mydia_ak_secret".to_owned()),
        vars: BTreeMap::from([
            ("key".to_owned(), "media.x".to_owned()),
            ("val".to_owned(), "v1".to_owned()),
        ]),
    };
    let outcomes = run(&cfg, &file).await.unwrap().outcomes;
    assert!(mismatches(&outcomes).is_empty(), "{outcomes:#?}");
    let put = &outcomes[0].left;
    assert_eq!(put.body["method"], "PUT");
    assert_eq!(put.body["path"], "/config/media.x");
    assert_eq!(put.body["key"], "mydia_ak_secret");
    assert_eq!(
        serde_json::from_str::<Value>(put.body["body"].as_str().unwrap()).unwrap(),
        json!({"value": "v1"})
    );
    assert_eq!(outcomes[1].left.body["key"], Value::Null);
}

fn config(left: String, right: String, vars: &[(&str, &str)]) -> Replay {
    Replay {
        left,
        right,
        api_key: Some("mydia_ak_test".to_owned()),
        vars: vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    }
}

#[tokio::test]
async fn missing_var_is_an_error_before_sending() {
    // Both servers would 404 the literal placeholder alike and "match".
    let left = fixed(StatusCode::NOT_FOUND, json!({})).await;
    let right = fixed(StatusCode::NOT_FOUND, json!({})).await;
    let file = RequestFile::parse(
        r#"
[[request]]
name = "movie"
method = "GET"
path = "/api/v1/media/{movie_id}"
body = '{"value": "{other}"}'
"#,
    )
    .unwrap();
    let err = run(&config(left.clone(), right.clone(), &[]), &file)
        .await
        .unwrap_err();
    let msg = format!("{err:#}");
    assert!(msg.contains("request \"movie\""), "{msg}");
    assert!(msg.contains("no --var for {movie_id}"), "{msg}");

    // The body is checked too; JSON braces are not placeholders.
    let err = run(&config(left, right, &[("movie_id", "1")]), &file)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("no --var for {other}"),
        "{err:#}"
    );
}

#[tokio::test]
async fn unused_vars_and_dead_or_stale_ignores_warn() {
    let body = json!({"data": [{"key": "a", "value": 1}, {"key": "b", "value": 2}]});
    let left = fixed(StatusCode::OK, body.clone()).await;
    let right = fixed(StatusCode::OK, body).await;
    let file = RequestFile::parse(&format!(
        "{GET_X}ignore = [\"$.data[?(@.key=='a')]\", \"$.gone\", \"$.data[?(@.key=='b')].value\"]\n"
    ))
    .unwrap();
    let Report { outcomes, warnings } = run(&config(left, right, &[("spare", "1")]), &file)
        .await
        .unwrap();
    assert!(mismatches(&outcomes).is_empty(), "{outcomes:#?}");
    assert_eq!(warnings.len(), 3, "{warnings:#?}");
    assert!(
        warnings[0].contains("--var spare is not used"),
        "{warnings:#?}"
    );
    assert!(
        warnings[1].contains("$.data[?(@.key=='a')]") && warnings[1].contains("both sides"),
        "{warnings:#?}"
    );
    assert!(
        warnings[2].contains("$.gone") && warnings[2].contains("nothing"),
        "{warnings:#?}"
    );
    // A field under a filter that matches on both sides is a by-construction
    // ignore, not a stale key: no warning for the third ignore.
}
