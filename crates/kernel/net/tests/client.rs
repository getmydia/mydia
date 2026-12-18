//! The shared client's proxy rules, against local servers only: a fake
//! proxy that answers absolute-form requests itself, and a plain server.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::routing::any;
use mydia_config::{Config, LoadOptions, SettingKind, load};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_net::{Client, Egress, NetError, ProxyRule, user_agent};
use serde_json::{Value, json};
use url::Url;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Serves `router` on a free localhost port; returns the port.
async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    port
}

/// Answers every request with what it saw, tagged `name`.
fn echo(name: &'static str) -> Router {
    Router::new().fallback(any(move |req: Request| async move {
        let header = |h: &str| req.headers().get(h).map(|v| v.to_str().unwrap().to_owned());
        axum::Json(json!({
            "via": name,
            "uri": req.uri().to_string(),
            "proxy_authorization": header("proxy-authorization"),
            "user_agent": header("user-agent"),
        }))
    }))
}

async fn config(db: &TestDb, env: &[(&str, &str)]) -> Config {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    load(&opts, db.db()).await.unwrap()
}

#[tokio::test]
async fn proxy_url_applies_to_other_category() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let proxy = serve(echo("proxy")).await;
    let origin = serve(echo("origin")).await;
    let proxy_url = format!("http://us%40er:secret@127.0.0.1:{proxy}");
    let client = Client::new(&config(&db, &[("MYDIA_PROXY_URL", &proxy_url)]).await);

    // A public name goes through the proxy, in absolute form, with the
    // decoded credentials as basic auth and the generic user agent.
    let seen = client
        .get_json("http://media.example.test/a?b=1", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "proxy");
    assert_eq!(seen["uri"], "http://media.example.test/a?b=1");
    assert_eq!(seen["proxy_authorization"], "Basic dXNAZXI6c2VjcmV0");
    assert_eq!(seen["user_agent"], Value::from(user_agent()));
    assert!(user_agent().starts_with("mydia/"));

    // Loopback goes direct even with a proxy configured.
    let seen = client
        .get_json(&format!("http://127.0.0.1:{origin}/x"), TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "origin");
    assert_eq!(seen["uri"], "/x");

    // The standard variable applies when `proxy.url` is unset.
    let client = Client::new(&config(&db, &[("HTTPS_PROXY", &proxy_url)]).await);
    let seen = client
        .get_json("http://media.example.test/b", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "proxy");
}

#[tokio::test]
async fn proxy_rules_bypass_and_category_switch() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let url = |s: &str| Url::parse(s).unwrap();
    let proxied = "http://127.0.0.1:3128";

    let rule = ProxyRule::from_config(
        &config(
            &db,
            &[
                ("MYDIA_PROXY_URL", proxied),
                ("MYDIA_PROXY_BYPASS", "internal.example, 203.0.113.0/24"),
            ],
        )
        .await,
    )
    .unwrap();
    for direct in [
        "http://localhost:4000/",
        "http://nas/",
        "http://192.168.1.10/",
        "http://[::1]/",
        "https://api.internal.example/",
        "http://203.0.113.9/",
    ] {
        assert!(rule.direct(&url(direct)), "{direct}");
    }
    for proxied in ["https://relay.mydia.dev/", "http://8.8.8.8/"] {
        assert!(!rule.direct(&url(proxied)), "{proxied}");
    }

    // NO_PROXY applies when `proxy.bypass` is unset.
    let rule = ProxyRule::from_config(
        &config(
            &db,
            &[("MYDIA_PROXY_URL", proxied), ("NO_PROXY", ".mydia.dev")],
        )
        .await,
    )
    .unwrap();
    assert!(rule.direct(&url("https://relay.mydia.dev/")));

    // `proxy.other` off: the rule exists but sends the other category direct.
    let rule = ProxyRule::from_config(
        &config(
            &db,
            &[("MYDIA_PROXY_URL", proxied), ("MYDIA_PROXY_OTHER", "off")],
        )
        .await,
    )
    .unwrap();
    assert!(!rule.category_enabled(Egress::Other));
    assert!(rule.category_enabled(Egress::Indexers));
    let public = url("https://relay.mydia.dev/");
    assert!(!rule.proxies(Egress::Other, &public));
    assert!(rule.proxies(Egress::Indexers, &public));

    // No proxy at all, or an unusable URL: no rule (direct).
    for env in [
        &[][..],
        &[("MYDIA_PROXY_URL", "socks5://127.0.0.1:1080")][..],
    ] {
        assert!(
            ProxyRule::from_config(&config(&db, env).await).is_none(),
            "{env:?}"
        );
    }

    // The VPN target without a VPN refuses rather than going direct.
    let client = Client::new(&config(&db, &[("MYDIA_PROXY_TARGET", "vpn")]).await);
    let refused = client
        .get_json("https://relay.mydia.dev/client-config", TIMEOUT)
        .await;
    assert!(
        matches!(refused, Err(NetError::ProxyUnavailable)),
        "{refused:?}"
    );
}

#[test]
fn proxy_settings_match_elixir_schema() {
    let defs = mydia_net::proxy_settings();
    let find = |key: &str| defs.iter().find(|d| d.key == key).unwrap();

    let url = find("proxy.url");
    assert_eq!(url.category, "proxy");
    assert_eq!(url.kind, SettingKind::String);
    assert_eq!(url.env, &["MYDIA_PROXY_URL"]);
    assert_eq!(url.default, None);

    let bypass = find("proxy.bypass");
    assert_eq!(bypass.env, &["MYDIA_PROXY_BYPASS"]);
    assert_eq!(bypass.default, None);

    let target = find("proxy.target");
    assert_eq!(target.kind, SettingKind::Select(&["url", "vpn"]));
    assert_eq!(target.env, &["MYDIA_PROXY_TARGET"]);
    assert_eq!(target.default, Some("url"));

    for (key, env) in [
        ("proxy.indexers", "MYDIA_PROXY_INDEXERS"),
        ("proxy.metadata", "MYDIA_PROXY_METADATA"),
        ("proxy.other", "MYDIA_PROXY_OTHER"),
    ] {
        let def = find(key);
        assert_eq!(def.category, "proxy");
        assert_eq!(def.kind, SettingKind::Bool);
        assert_eq!(def.env, &[env]);
        assert_eq!(def.default, Some("true"));
    }
}

#[tokio::test]
async fn proxy_categories_route_independently() {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let proxy = serve(echo("proxy")).await;
    let proxy_url = format!("http://127.0.0.1:{proxy}");
    let cfg = config(
        &db,
        &[
            ("MYDIA_PROXY_URL", proxy_url.as_str()),
            ("MYDIA_PROXY_INDEXERS", "off"),
            ("MYDIA_PROXY_METADATA", "no"),
            ("MYDIA_PROXY_OTHER", "on"),
        ],
    )
    .await;
    let rule = ProxyRule::from_config(&cfg).unwrap();
    let public = Url::parse("http://media.example.test/x").unwrap();
    assert!(!rule.category_enabled(Egress::Indexers));
    assert!(!rule.category_enabled(Egress::Metadata));
    assert!(rule.category_enabled(Egress::Other));
    assert!(!rule.proxies(Egress::Indexers, &public));
    assert!(!rule.proxies(Egress::Metadata, &public));
    assert!(rule.proxies(Egress::Other, &public));

    let other = Client::for_category(Egress::Other, &cfg);
    let seen = other
        .get_json("http://media.example.test/other", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "proxy");
    assert_eq!(seen["uri"], "http://media.example.test/other");

    let metadata_cfg = config(
        &db,
        &[
            ("MYDIA_PROXY_URL", proxy_url.as_str()),
            ("MYDIA_PROXY_OTHER", "off"),
        ],
    )
    .await;
    let metadata = Client::for_category(Egress::Metadata, &metadata_cfg);
    let seen = metadata
        .get_json("http://media.example.test/metadata", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "proxy");
    assert_eq!(seen["uri"], "http://media.example.test/metadata");
}

#[tokio::test]
async fn proxy_target_vpn_follows_gate_readiness_and_credentials() {
    use mydia_net::vpn;
    let db = TestDb::migrated(Backend::Sqlite).await;
    let proxy = serve(echo("proxy")).await;
    let port = proxy.to_string();
    let cfg = config(
        &db,
        &[
            ("MYDIA_PROXY_TARGET", "vpn"),
            ("MYDIA_VPN_SERVICE_PROVIDER", "mullvad"),
            ("MYDIA_VPN_PROXY_PORT", port.as_str()),
        ],
    )
    .await;
    vpn::reset();

    // Configured VPN but the gate has not marked it ready: refused.
    let client = Client::new(&cfg);
    let refused = client
        .get_json("http://media.example.test/vpn", TIMEOUT)
        .await;
    assert!(
        matches!(refused, Err(NetError::ProxyUnavailable)),
        "{refused:?}"
    );

    // Ready without proxy credentials still refuses.
    vpn::put_proxy_ready(true);
    let refused = client
        .get_json("http://media.example.test/vpn", TIMEOUT)
        .await;
    assert!(
        matches!(refused, Err(NetError::ProxyUnavailable)),
        "{refused:?}"
    );

    // Once ready with credentials, the same long-lived client goes through
    // gluetun's proxy with its proxy-authorization header.
    vpn::put_proxy_headers(vec![(
        "proxy-authorization".to_owned(),
        "Basic bXlkaWE6cHc=".to_owned(),
    )]);
    let seen = client
        .get_json("http://media.example.test/vpn", TIMEOUT)
        .await
        .unwrap();
    assert_eq!(seen["via"], "proxy");
    assert_eq!(seen["uri"], "http://media.example.test/vpn");
    assert_eq!(seen["proxy_authorization"], "Basic bXlkaWE6cHc=");

    // A VPN target without a configured VPN refuses even if stale state says
    // ready.
    let unconfigured = config(&db, &[("MYDIA_PROXY_TARGET", "vpn")]).await;
    let refused = Client::new(&unconfigured)
        .get_json("http://media.example.test/vpn", TIMEOUT)
        .await;
    assert!(
        matches!(refused, Err(NetError::ProxyUnavailable)),
        "{refused:?}"
    );
    vpn::reset();
}
