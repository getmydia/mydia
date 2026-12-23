use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use mydia_cardigann_bench::corpus::Settings;
use mydia_cardigann_bench::oracle::{Oracle, PINNED_VERSION};
use mydia_cardigann_bench::release::Release;
use mydia_downloads::clients::torrent_hash::extract_file;
use mydia_net::Client;
use serde_json::{Value, json};

use crate::common::{HASH, serve};

const TORRENT: &[u8] =
    b"d4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";

async fn oracle(router: Router) -> Oracle {
    Oracle::new(
        Client::direct(),
        &format!("{}/", serve(router).await),
        "test-key".to_owned(),
    )
}

async fn answering(path: &str, status: u16, body: Value) -> Oracle {
    let answer = move |request: Request| async move {
        assert_eq!(request.headers()["x-api-key"], "test-key");
        (StatusCode::from_u16(status).unwrap(), axum::Json(body))
    };
    oracle(Router::new().route(path, get(answer))).await
}

#[tokio::test]
async fn the_pinned_version_is_accepted_and_another_is_not() {
    let status = "/api/v1/system/status";
    let pinned = answering(status, 200, json!({"version": PINNED_VERSION})).await;
    pinned.check().await.unwrap();
    let other = answering(status, 200, json!({"version": "1.2.3.4"})).await;
    let error = other.check().await.unwrap_err().to_string();
    assert!(
        error.contains("1.2.3.4") && error.contains(PINNED_VERSION),
        "{error}"
    );
}

#[tokio::test]
async fn an_unreachable_prowlarr_says_how_to_start_it() {
    let oracle = Oracle::new(
        Client::direct(),
        "http://127.0.0.1:1",
        "test-key".to_owned(),
    );
    let error = oracle.check().await.unwrap_err().to_string();
    assert!(
        error.contains("docker compose -f bench/cardigann/docker-compose.yml up -d"),
        "{error}"
    );
    let starting = answering("/api/v1/system/status", 503, json!({})).await;
    let error = starting.check().await.unwrap_err().to_string();
    assert!(
        error.contains("503") && error.contains("starting"),
        "{error}"
    );
}

#[tokio::test]
async fn a_refused_key_says_where_the_right_one_is() {
    let refusing = answering(
        "/api/v1/system/status",
        401,
        json!({"error": "Unauthorized"}),
    )
    .await;
    let error = refusing.check().await.unwrap_err().to_string();
    assert!(error.contains("bench/cardigann/data/config.xml"), "{error}");
    assert!(!error.contains("test-key"), "{error}");
}

#[tokio::test]
async fn an_existing_indexer_is_reused() {
    let oracle = answering(
        "/api/v1/indexer",
        200,
        json!([{"id": 7, "definitionName": "demo"}]),
    )
    .await;
    assert_eq!(oracle.ensure_indexer("demo", &Settings::new()).await, Ok(7));
}

#[tokio::test]
async fn an_indexer_is_created_from_the_schema_with_its_settings() {
    async fn create(axum::Json(body): axum::Json<Value>) -> impl IntoResponse {
        let expected = json!({
            "definitionName": "demo",
            "enable": true,
            "appProfileId": 1,
            "fields": [
                {"name": "username", "value": "me"},
                {"name": "sort", "value": "created"},
            ],
        });
        assert_eq!(body, expected);
        (StatusCode::CREATED, axum::Json(json!({"id": 12})))
    }
    let schema = json!([
        {"definitionName": "other", "fields": []},
        {"definitionName": "demo", "enable": false, "fields": [
            {"name": "username", "value": ""},
            {"name": "sort", "value": "created"},
        ]},
    ]);
    let none = || async { axum::Json(json!([])) };
    let oracle = oracle(
        Router::new()
            .route("/api/v1/indexer", get(none).post(create))
            .route(
                "/api/v1/indexer/schema",
                get(|| async { axum::Json(schema) }),
            ),
    )
    .await;
    let settings = Settings::from([("username".to_owned(), "me".to_owned())]);
    assert_eq!(oracle.ensure_indexer("demo", &settings).await, Ok(12));
    let missing = oracle
        .ensure_indexer("nowhere", &settings)
        .await
        .unwrap_err();
    assert_eq!(missing.kind, "not_in_prowlarr");
}

#[tokio::test]
async fn http_errors_carry_the_status_and_prowlarrs_reason() {
    let refused = json!([{"errorMessage": "Unable to connect", "attemptedValue": "hunter2"}]);
    let oracle = answering("/api/v1/indexer", 400, refused).await;
    let failure = oracle
        .ensure_indexer("demo", &Settings::new())
        .await
        .unwrap_err();
    assert_eq!(failure.kind, "http");
    assert_eq!(failure.detail, "HTTP 400: Unable to connect");

    let oracle = answering("/api/v1/search", 500, json!({"message": "boom"})).await;
    let failure = oracle.search(3, "x").await.unwrap_err();
    assert_eq!(failure.detail, "HTTP 500: boom");
}

#[tokio::test]
async fn a_search_asks_one_indexer_and_reads_its_releases() {
    async fn search(Query(query): Query<Vec<(String, String)>>) -> axum::Json<Value> {
        let expected = [
            ("query", "1080p"),
            ("type", "search"),
            ("indexerIds", "3"),
            ("limit", "1000"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()));
        assert_eq!(query, expected);
        axum::Json(json!([{"title": "Tin Meadow", "size": 5000, "infoHash": HASH.to_uppercase()}]))
    }
    let oracle = oracle(Router::new().route("/api/v1/search", get(search))).await;
    let expected = Release {
        title: "Tin Meadow".to_owned(),
        size: Some(5000),
        info_hash: Some(HASH.to_owned()),
        link: None,
    };
    assert_eq!(oracle.search(3, "1080p").await, Ok(vec![expected]));

    let odd = answering("/api/v1/search", 200, json!({"unexpected": 1})).await;
    assert_eq!(
        odd.search(3, "").await.unwrap_err().kind,
        "unexpected_answer"
    );
}

/// Where a grab may lead: a magnet, a torrent file, or on and on.
async fn grabs() -> String {
    let torrent_hash = extract_file(TORRENT, true).unwrap();
    let to = |target: String| (StatusCode::FOUND, [(header::LOCATION, target)]);
    let magnet = format!("magnet:?xt=urn:btih:{torrent_hash}&dn=a");
    serve(
        Router::new()
            .route("/magnet", get(move || async move { to(magnet) }))
            .route("/file", get(|| async { TORRENT }))
            .route("/hop", get(move || async move { to("/file".to_owned()) }))
            .route("/loop", get(move || async move { to("/loop".to_owned()) }))
            .route("/page", get(|| async { "<html>sign in</html>" }))
            .route(
                "/huge",
                get(|State(()): State<()>| async { vec![b'd'; 10 * 1024 * 1024 + 1] }),
            )
            .with_state(()),
    )
    .await
}

#[tokio::test]
async fn a_link_to_a_magnet_and_one_to_a_file_give_the_same_hash() {
    let base = grabs().await;
    let oracle = Oracle::new(Client::direct(), &base, String::new());
    let hash = |path: &str| {
        let link = Some(format!("{base}{path}"));
        let release = Release {
            link,
            ..Release::default()
        };
        let oracle = &oracle;
        async move { oracle.info_hash(&release).await }
    };
    let expected = Ok(extract_file(TORRENT, true).unwrap());
    for path in ["/magnet", "/file", "/hop"] {
        assert_eq!(hash(path).await, expected, "{path}");
    }
    for (path, kind) in [
        ("/loop", "too_many_redirects"),
        ("/page", "not_a_torrent"),
        ("/huge", "too_large"),
        ("/missing", "http"),
    ] {
        assert_eq!(hash(path).await.unwrap_err().kind, kind, "{path}");
    }
    assert_eq!(
        oracle
            .info_hash(&Release::default())
            .await
            .unwrap_err()
            .kind,
        "no_link"
    );
}
