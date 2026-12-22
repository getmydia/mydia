//! Jellyfin adapter against an in-process fake HTTP server: endpoints, auth
//! headers, paging, played-state writes and error classification.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: setup failures must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Query, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mydia_media_servers::ClientError;
use mydia_media_servers::client::{Jellyfin, position_seconds};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    path: String,
    query: HashMap<String, String>,
    headers: HeaderMap,
    body: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Seen>>>;

fn record(log: &Log, method: Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) {
    let query = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .into_owned()
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    log.lock().unwrap().push(Seen {
        method,
        path: uri.path().to_owned(),
        query,
        headers: headers.clone(),
        body: body.to_vec(),
    });
}

fn auth_ok(seen: &Seen) {
    assert_eq!(
        seen.headers
            .get("x-emby-token")
            .and_then(|v| v.to_str().ok()),
        Some("api-key")
    );
    assert_eq!(
        seen.headers
            .get("authorization")
            .and_then(|v| v.to_str().ok()),
        Some("MediaBrowser Token=\"api-key\"")
    );
}

#[tokio::test]
async fn list_users_returns_accounts_and_sends_auth_headers() {
    let log: Log = Arc::default();
    let router = Router::new()
        .route(
            "/Users",
            get(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::GET, &uri, &headers, &[]);
                    Json(json!([
                        {"Id": "guid-1", "Name": "tonix"},
                        {"Id": "guid-2"}
                    ]))
                },
            ),
        )
        .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let users = Jellyfin::direct().list_users(&config).await.unwrap();
    assert_eq!(
        users,
        vec![
            mydia_media_servers::client::JellyfinUser {
                id: "guid-1".into(),
                name: Some("tonix".into()),
            },
            mydia_media_servers::client::JellyfinUser {
                id: "guid-2".into(),
                name: None,
            },
        ]
    );
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    auth_ok(&seen[0]);
    assert_eq!(
        seen[0].headers.get("accept").and_then(|v| v.to_str().ok()),
        Some("application/json")
    );
}

#[tokio::test]
async fn list_items_pages_until_total_and_requests_user_data() {
    let log: Log = Arc::default();
    let router = Router::new()
        .route(
            "/Items",
            get(
                |State(log): State<Log>,
                 headers: HeaderMap,
                 uri: Uri,
                 Query(query): Query<HashMap<String, String>>| async move {
                    record(&log, Method::GET, &uri, &headers, &[]);
                    let start = query.get("startIndex").map_or(0, |v| v.parse::<usize>().unwrap());
                    let body = match start {
                        0 => json!({
                            "Items": [
                                {"Id": "m1", "Type": "Movie", "ProviderIds": {"Tmdb": "603", "Imdb": "tt1"}},
                                {"Id": "e1", "Type": "Episode", "ParentIndexNumber": 2, "IndexNumber": 5,
                                 "ProviderIds": {"tvdb": "12345", "Anidb": "999"}}
                            ],
                            "TotalRecordCount": 3
                        }),
                        2 => json!({
                            "Items": [
                                {"Id": "m2", "Type": "Movie", "ProviderIds": {},
                                 "UserData": {
                                    "Played": true,
                                    "PlaybackPositionTicks": 90_000_000_000_i64,
                                    "LastPlayedDate": "2026-08-12T10:00:00.0000000Z"
                                 }}
                            ],
                            "TotalRecordCount": 3
                        }),
                        other => panic!("unexpected startIndex {other}"),
                    };
                    Json(body)
                },
            ),
        )
        .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    let items = client.list_items(&config, None, 2).await.unwrap();
    assert_eq!(
        items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["m1", "e1", "m2"]
    );
    assert_eq!(items[0].item_type.as_deref(), Some("Movie"));
    assert_eq!(
        items[0].provider_ids.get("Tmdb").map(String::as_str),
        Some("603")
    );
    assert_eq!(items[1].parent_index_number, Some(2));
    assert_eq!(items[1].index_number, Some(5));
    assert_eq!(
        items[1].provider_ids.get("Anidb").map(String::as_str),
        Some("999")
    );
    assert!(!items[1].provider_ids.contains_key("Tmdb"));
    assert!(items[2].user_data.played);
    assert_eq!(
        items[2].user_data.playback_position_ticks,
        Some(90_000_000_000)
    );
    assert_eq!(
        items[2].user_data.last_played_date.as_deref(),
        Some("2026-08-12T10:00:00.0000000Z")
    );
    assert_eq!(
        position_seconds(items[2].user_data.playback_position_ticks),
        Some(9000)
    );

    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    for s in &seen {
        auth_ok(s);
        assert_eq!(s.query.get("recursive").map(String::as_str), Some("true"));
        assert_eq!(
            s.query.get("includeItemTypes").map(String::as_str),
            Some("Movie,Episode")
        );
        assert_eq!(
            s.query.get("fields").map(String::as_str),
            Some("ProviderIds")
        );
        assert_eq!(s.query.get("limit").map(String::as_str), Some("2"));
        assert!(!s.query.contains_key("userId"));
        assert!(!s.query.contains_key("enableUserData"));
    }
    assert_eq!(
        seen[0].query.get("startIndex").map(String::as_str),
        Some("0")
    );
    assert_eq!(
        seen[1].query.get("startIndex").map(String::as_str),
        Some("2")
    );

    // A scoped listing asks for UserData, and a missing UserData block reads
    // as unwatched.
    let scoped: Log = Arc::default();
    let scoped_router = Router::new()
        .route(
            "/Items",
            get(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::GET, &uri, &headers, &[]);
                    Json(json!({"Items": [{"Id": "m1", "Type": "Movie"}], "TotalRecordCount": 1}))
                },
            ),
        )
        .with_state(scoped.clone());
    let scoped_url = common::serve(scoped_router).await;
    let scoped_config = common::test_config("id", &scoped_url);
    let items = client
        .list_items(&scoped_config, Some("abc123"), 200)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    assert!(!items[0].user_data.played);
    let seen = scoped.lock().unwrap().clone();
    assert_eq!(
        seen[0].query.get("userId").map(String::as_str),
        Some("abc123")
    );
    assert_eq!(
        seen[0].query.get("enableUserData").map(String::as_str),
        Some("true")
    );
}

#[tokio::test]
async fn mark_played_posts_and_falls_back_to_legacy_endpoint() {
    let log: Log = Arc::default();
    let router = Router::new()
        .route(
            "/UserPlayedItems/item1",
            post(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::POST, &uri, &headers, &[]);
                    Json(json!({}))
                },
            ),
        )
        .route(
            "/UserPlayedItems/missing",
            post(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::POST, &uri, &headers, &[]);
                    axum::http::StatusCode::NOT_FOUND
                },
            ),
        )
        .route(
            "/Users/u1/PlayedItems/missing",
            post(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::POST, &uri, &headers, &[]);
                    Json(json!({}))
                },
            ),
        )
        .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    client.mark_played(&config, "u1", "item1").await.unwrap();
    client.mark_played(&config, "u1", "missing").await.unwrap();
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|s| s.method == Method::POST));
    assert_eq!(seen[0].path, "/UserPlayedItems/item1");
    assert_eq!(seen[0].query.get("userId").map(String::as_str), Some("u1"));
    assert_eq!(seen[1].path, "/UserPlayedItems/missing");
    assert_eq!(seen[2].path, "/Users/u1/PlayedItems/missing");
    assert!(!seen[2].query.contains_key("userId"));
    for s in &seen {
        auth_ok(s);
    }
}

#[tokio::test]
async fn mark_unplayed_deletes_and_falls_back_to_legacy_endpoint() {
    let log: Log = Arc::default();
    let router = Router::new()
        .route(
            "/UserPlayedItems/item1",
            delete(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::DELETE, &uri, &headers, &[]);
                    axum::http::StatusCode::OK
                },
            ),
        )
        .route(
            "/UserPlayedItems/missing",
            delete(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::DELETE, &uri, &headers, &[]);
                    axum::http::StatusCode::NOT_FOUND
                },
            ),
        )
        .route(
            "/Users/u1/PlayedItems/missing",
            delete(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::DELETE, &uri, &headers, &[]);
                    axum::http::StatusCode::OK
                },
            ),
        )
        .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    client.mark_unplayed(&config, "u1", "item1").await.unwrap();
    client
        .mark_unplayed(&config, "u1", "missing")
        .await
        .unwrap();
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 3);
    assert!(seen.iter().all(|s| s.method == Method::DELETE));
    assert_eq!(seen[0].path, "/UserPlayedItems/item1");
    assert_eq!(seen[0].query.get("userId").map(String::as_str), Some("u1"));
    assert_eq!(seen[2].path, "/Users/u1/PlayedItems/missing");
    for s in &seen {
        auth_ok(s);
    }
}

#[tokio::test]
async fn set_position_converts_seconds_to_ticks_and_degrades_on_404() {
    let log: Log = Arc::default();
    let router =
        Router::new()
            .route(
                "/UserItems/item1/UserData",
                post(
                    |State(log): State<Log>,
                     headers: HeaderMap,
                     uri: Uri,
                     body: axum::body::Bytes| async move {
                        record(&log, Method::POST, &uri, &headers, &body);
                        Json(json!({}))
                    },
                ),
            )
            .route(
                "/UserItems/old/UserData",
                post(
                    |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                        record(&log, Method::POST, &uri, &headers, &[]);
                        axum::http::StatusCode::NOT_FOUND
                    },
                ),
            )
            .route(
                "/UserItems/denied/UserData",
                post(
                    |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                        record(&log, Method::POST, &uri, &headers, &[]);
                        axum::http::StatusCode::UNAUTHORIZED
                    },
                ),
            )
            .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    client
        .set_position(&config, "u1", "item1", 9000)
        .await
        .unwrap();
    client.set_position(&config, "u1", "old", 10).await.unwrap();
    let err = client
        .set_position(&config, "u1", "denied", 10)
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Auth(_)), "{err:?}");
    let seen = log.lock().unwrap().clone();
    let body: Value = serde_json::from_slice(&seen[0].body).unwrap();
    assert_eq!(body["PlaybackPositionTicks"], json!(90_000_000_000_i64));
    assert_eq!(seen[0].query.get("userId").map(String::as_str), Some("u1"));
    auth_ok(&seen[0]);
}

#[tokio::test]
async fn test_connection_update_library_and_error_classification() {
    let log: Log = Arc::default();
    let router = Router::new()
        .route(
            "/System/Info",
            get(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::GET, &uri, &headers, &[]);
                    (
                        axum::http::StatusCode::OK,
                        Json(json!({"Version": "10.9.0"})),
                    )
                },
            ),
        )
        .route(
            "/Library/Refresh",
            post(
                |State(log): State<Log>, headers: HeaderMap, uri: Uri| async move {
                    record(&log, Method::POST, &uri, &headers, &[]);
                    axum::http::StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/denied/System/Info",
            get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
        )
        .with_state(log.clone());
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    client.test_connection(&config).await.unwrap();
    client.update_library(&config).await.unwrap();
    let seen = log.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].method, Method::GET);
    assert_eq!(seen[0].path, "/System/Info");
    assert_eq!(seen[1].method, Method::POST);
    assert_eq!(seen[1].path, "/Library/Refresh");
    auth_ok(&seen[0]);
    auth_ok(&seen[1]);

    // Status and transport classification, including trailing-slash bases.
    let auth_router = Router::new().route(
        "/base/System/Info",
        get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
    );
    let auth_url = common::serve(auth_router).await;
    let mut denied = common::test_config("id", &format!("{auth_url}/base/"));
    denied.token = Some("bad".into());
    let err = client.test_connection(&denied).await.unwrap_err();
    assert_eq!(err.to_string(), "Authentication failed: HTTP 401");

    let closed = common::closed_url().await;
    let offline = common::test_config("id", &closed);
    let err = client.test_connection(&offline).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Unexpected(d) if d.starts_with("Connection failed:")),
        "{err:?}"
    );
    let err = client.list_users(&offline).await.unwrap_err();
    assert!(matches!(err, ClientError::Unreachable(_)), "{err:?}");

    // A 404 on a general GET is an unexpected response, not a NotFound.
    let not_found = Router::new().route(
        "/Users",
        get(|| async { axum::http::StatusCode::NOT_FOUND }),
    );
    let not_found_url = common::serve(not_found).await;
    let config = common::test_config("id", &not_found_url);
    let err = client.list_users(&config).await.unwrap_err();
    assert_eq!(err.to_string(), "Unexpected response: HTTP 404");
}

#[tokio::test]
async fn response_errors_are_classified_by_status() {
    let router = Router::new()
        .route(
            "/Users",
            get(|| async { axum::http::StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/Library/Refresh",
            post(|| async { axum::http::StatusCode::BAD_GATEWAY }),
        );
    let url = common::serve(router).await;
    let config = common::test_config("id", &url);
    let client = Jellyfin::direct();
    let err = client.list_users(&config).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Unexpected(m) if m == "HTTP 500"),
        "{err:?}"
    );
    let err = client.update_library(&config).await.unwrap_err();
    assert!(
        matches!(&err, ClientError::Unexpected(m) if m == "Scan failed: HTTP 502"),
        "{err:?}"
    );
}
