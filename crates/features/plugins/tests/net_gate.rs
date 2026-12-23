//! Plugin egress through `mydia-net`'s proxy categories: the configured
//! proxy sees the gate's request (and its redirect/body-cap rules still
//! apply), and a `proxy.target = vpn` request refuses before any lookup or
//! connection while the VPN gate is down.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;

use axum::Router;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use axum::routing::any;
use mydia_config::{Config, LoadOptions, load};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_net::vpn;
use mydia_plugins::error::PluginErrorType;
use mydia_plugins::net_gate::{self, GateOptions};
use serde_json::{Value, json};

async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

async fn proxy(req: Request) -> Response {
    let uri = req.uri().to_string();
    if uri.contains("/redirect") {
        return (
            StatusCode::FOUND,
            [(header::LOCATION, "http://8.8.8.8:8080/elsewhere")],
        )
            .into_response();
    }
    let host = req
        .headers()
        .get("host")
        .and_then(|value| value.to_str().ok());
    (
        StatusCode::OK,
        axum::Json(json!({"via": "proxy", "uri": uri, "host": host})),
    )
        .into_response()
}

async fn config(db: &TestDb, env: &[(&str, &str)]) -> Config {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    load(&opts, db.db()).await.unwrap()
}

#[tokio::test]
async fn plugin_request_uses_the_other_egress_category_proxy() {
    let proxy_port = serve(Router::new().fallback(any(proxy))).await;
    let db = TestDb::migrated(Backend::Sqlite).await;
    let proxy_url = format!("http://127.0.0.1:{proxy_port}");
    let cfg = config(&db, &[("MYDIA_PROXY_URL", &proxy_url)]).await;
    let opts = GateOptions {
        allowed_hosts: vec!["8.8.8.8".to_owned()],
        slug: Some("test-plugin".to_owned()),
        ..GateOptions::default()
    };

    // The gate's request is an absolute-form request to the configured proxy.
    let response = net_gate::request(
        "http://8.8.8.8:8080/plugins/round-trip?q=1",
        &opts,
        None,
        &cfg,
    )
    .await
    .unwrap();
    assert_eq!(response.status, 200);
    let seen: Value = serde_json::from_slice(&response.body).unwrap();
    assert_eq!(seen["via"], "proxy");
    assert_eq!(seen["uri"], "http://8.8.8.8:8080/plugins/round-trip?q=1");
    assert_eq!(seen["host"], "8.8.8.8:8080");

    // Redirects stay unfollowed through the proxy.
    let redirect = net_gate::request("http://8.8.8.8:8080/redirect", &opts, None, &cfg)
        .await
        .unwrap();
    assert_eq!(redirect.status, 302);

    // The response cap still holds.
    let capped = GateOptions {
        max_bytes: 8,
        ..opts.clone()
    };
    let error = net_gate::request(
        "http://8.8.8.8:8080/plugins/round-trip?q=1",
        &capped,
        None,
        &cfg,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, PluginErrorType::TooLarge);
}

#[tokio::test]
async fn plugin_request_refuses_when_the_vpn_proxy_is_down() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(
        &db,
        &[
            ("MYDIA_PROXY_TARGET", "vpn"),
            ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
        ],
    )
    .await;
    vpn::reset();
    assert!(!vpn::proxy_ready());
    let opts = GateOptions {
        allowed_hosts: vec!["media.example.test".to_owned()],
        slug: Some("test-plugin".to_owned()),
        ..GateOptions::default()
    };

    // Refused before any DNS lookup or connection, never falling back direct.
    let error = net_gate::request("http://media.example.test/plugin", &opts, None, &cfg)
        .await
        .unwrap_err();
    assert_eq!(error.kind, PluginErrorType::NetworkError);
    assert_eq!(error.message, "the outbound proxy is unavailable");
    vpn::reset();
}

#[tokio::test]
async fn literal_addresses_are_refused_with_their_own_errors() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let cfg = config(&db, &[]).await;
    let opts = GateOptions {
        allowed_hosts: vec!["10.0.0.1".to_owned(), "127.0.0.1".to_owned()],
        slug: Some("test-plugin".to_owned()),
        ..GateOptions::default()
    };
    for (url, kind, message) in [
        (
            "http://10.0.0.1/",
            PluginErrorType::Blocked,
            "destination resolves to a private/blocked IP: 10.0.0.1",
        ),
        (
            "http://2130706433/",
            PluginErrorType::InvalidUrl,
            "ambiguous numeric host: 2130706433",
        ),
    ] {
        let error = net_gate::request(url, &opts, None, &cfg).await.unwrap_err();
        assert_eq!(error.kind, kind, "{url}");
        assert_eq!(error.message, message, "{url}");
    }
}
