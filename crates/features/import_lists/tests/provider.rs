#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::http::StatusCode;
use axum::response::Redirect;
use axum::routing::get;
use common::Env;
use mydia_db::Backend;
use mydia_net::Client;
use serde_json::json;

async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

async fn fetch(
    port: u16,
    path: &str,
) -> Result<Vec<mydia_import_lists::provider::ProviderItem>, String> {
    let env = Env::with_env(
        Backend::Sqlite,
        &[("IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS", "true")],
    )
    .await;
    let config = env.state.config.current();
    let net = Client::new(&config);
    let list_config = json!({"list_url": format!("http://127.0.0.1:{port}{path}")});
    mydia_import_lists::provider::custom_url::fetch_items(
        &net,
        &config,
        "movie",
        Some(&list_config),
    )
    .await
}

#[tokio::test]
async fn custom_url_follows_redirects_after_revalidating_each_hop() {
    let router = Router::new()
        .route("/start", get(|| async { Redirect::temporary("/items") }))
        .route(
            "/items",
            get(|| async { axum::Json(json!([{"tmdb_id": 7, "title": "Seven"}])) }),
        );
    let port = serve(router).await;

    let items = fetch(port, "/start").await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].tmdb_id, 7);
    assert_eq!(items[0].title, "Seven");
}

#[tokio::test]
async fn custom_url_stops_at_the_redirect_cap() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let router = Router::new().route(
        "/loop",
        get(move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Redirect::temporary("/loop")
            }
        }),
    );
    let port = serve(router).await;

    let error = fetch(port, "/loop").await.unwrap_err();
    assert_eq!(
        error,
        "Too many redirects (max 5) while fetching import list URL"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn custom_url_reports_a_redirect_without_location() {
    let router = Router::new().route("/missing", get(|| async { StatusCode::FOUND }));
    let port = serve(router).await;

    let error = fetch(port, "/missing").await.unwrap_err();
    assert_eq!(error, "Redirect response is missing a Location header");
}

#[tokio::test]
async fn custom_url_ssrf_guard_rejects_private_destinations_unless_allowed() {
    let blocked =
        mydia_import_lists::provider::custom_url::validate_url("http://127.0.0.1:8080/list", false)
            .await;
    assert!(blocked.is_err());
    assert!(blocked.unwrap_err().contains("private/internal"));
    assert!(
        mydia_import_lists::provider::custom_url::validate_url("http://127.0.0.1:8080/list", true)
            .await
            .is_ok()
    );
}
