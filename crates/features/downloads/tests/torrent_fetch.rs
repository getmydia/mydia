//! `TorrentFetch` parity: indexer egress, redirects, cookies, magnet
//! extraction, tracker enrichment, `FlareSolverr` and blacklisted info hashes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup or assertion failure must fail the test"
)]

use crate::common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::{ctx, ctx_with_env, spawn_router};
use mydia_core::clock::Clock as _;
use mydia_db::harness::backends;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_downloads::blacklist::BanOptions;
use mydia_downloads::model::{ClientConfigInput, TorrentInput};
use mydia_indexers::entities::{cardigann_definitions, cardigann_search_sessions};
use mydia_indexers::model::SearchResult;
use sea_orm::{ActiveModelTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

const MAGNET_HASH: &str = "0123456789abcdef0123456789abcdef01234567";
const TORRENT_BODY: &[u8] = b"d4:infod4:name1:aee";

type RouteSpec<'a> = (&'a str, u16, &'a [(&'a str, &'a str)], &'a [u8]);

#[derive(Clone)]
struct MockRoute {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

#[derive(Clone, Default)]
struct MockSite {
    routes: Arc<HashMap<String, MockRoute>>,
    cookies: Arc<Mutex<Vec<Option<String>>>>,
    flare_requests: Arc<Mutex<Vec<Value>>>,
}

impl MockSite {
    fn new(routes: &[RouteSpec<'_>]) -> Self {
        let map = routes
            .iter()
            .map(|(path, status, headers, body)| {
                (
                    (*path).to_owned(),
                    MockRoute {
                        status: *status,
                        headers: headers
                            .iter()
                            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                            .collect(),
                        body: body.to_vec(),
                    },
                )
            })
            .collect();
        Self {
            routes: Arc::new(map),
            cookies: Arc::new(Mutex::new(Vec::new())),
            flare_requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn cookie_headers(&self) -> Vec<Option<String>> {
        self.cookies.lock().unwrap().clone()
    }
}

async fn site_handler(
    State(site): State<MockSite>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    site.cookies.lock().unwrap().push(
        headers
            .get("cookie")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned),
    );
    let Some(route) = site.routes.get(uri.path()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let status = StatusCode::from_u16(route.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = if method == Method::HEAD {
        Response::builder()
            .status(status)
            .body(Body::empty())
            .unwrap()
    } else {
        Response::builder()
            .status(status)
            .body(Body::from(route.body.clone()))
            .unwrap()
    };
    for (name, value) in &route.headers {
        if let Ok(header_name) = axum::http::header::HeaderName::from_bytes(name.as_bytes())
            && let Ok(header_value) = axum::http::header::HeaderValue::from_str(value)
        {
            response.headers_mut().insert(header_name, header_value);
        }
    }
    response
}

async fn spawn_site(site: MockSite) -> String {
    let app = Router::new().fallback(site_handler).with_state(site);
    spawn_router(app).await
}

async fn flare_handler(State(site): State<MockSite>, Json(body): Json<Value>) -> Response {
    site.flare_requests.lock().unwrap().push(body);
    let response = json!({
        "status": "ok",
        "solution": {"response": String::from_utf8_lossy(TORRENT_BODY)}
    });
    Json(response).into_response()
}

async fn spawn_flare(site: MockSite) -> String {
    let app = Router::new()
        .route("/v1", post(flare_handler))
        .with_state(site);
    spawn_router(app).await
}

fn definition_yaml(id: &str, name: &str, link: &str, download: &str) -> String {
    format!(
        r"id: {id}
name: {name}
description: test
language: en-US
type: public
encoding: UTF-8
links:
  - {link}
caps:
  modes:
    search: [q]
search:
  path: /search
  rows:
    selector: tr
  fields:
    title:
      selector: a
{download}"
    )
}

async fn insert_definition(
    ctx: &common::Ctx,
    name: &str,
    links: &[String],
    yaml: &str,
    flaresolverr_enabled: bool,
) -> Uuid {
    let id = Uuid::new_v4();
    let now = UtcSeconds::new(ctx.clock.now());
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(id)),
        indexer_id: Set(format!("idx-{name}")),
        name: Set(name.to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("public".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(serde_json::to_string(links).unwrap()),
        capabilities: Set("{}".to_owned()),
        definition: Set(yaml.to_owned()),
        schema_version: Set("1".to_owned()),
        enabled: Set(true),
        config: Set(Some("{}".to_owned())),
        last_synced_at: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
        health_status: Set(None),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(None),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(flaresolverr_enabled)),
        active_link: Set(None),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(ctx.db.db().conn())
    .await
    .unwrap();
    id
}

async fn insert_session(ctx: &common::Ctx, definition_id: Uuid, cookies: &str) {
    let now = ctx.clock.now();
    cardigann_search_sessions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        cardigann_definition_id: Set(DbUuid(definition_id)),
        cookies: Set(cookies.to_owned()),
        expires_at: Set(Some(UtcSeconds::new(now + chrono::Duration::hours(1)))),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
    }
    .insert(ctx.db.db().conn())
    .await
    .unwrap();
}

fn sample_magnet() -> String {
    format!("magnet:?xt=urn:btih:{MAGNET_HASH}&dn=Movie")
}

#[tokio::test]
async fn direct_magnet_gets_public_trackers() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let prepared = ctx
            .service
            .prepare_torrent_input(&sample_magnet(), Some("Unknown"))
            .await
            .unwrap();
        let TorrentInput::Magnet(result) = prepared.input else {
            panic!("expected magnet");
        };
        assert!(result.starts_with(&sample_magnet()), "{backend:?}");
        assert!(
            result.contains("&tr=udp%3A%2F%2Ftracker.opentrackr.org"),
            "{backend:?}"
        );

        let with_tracker = format!("{}&tr=udp://tracker.example:69/announce", sample_magnet());
        let prepared = ctx
            .service
            .prepare_torrent_input(&with_tracker, Some("Unknown"))
            .await
            .unwrap();
        let TorrentInput::Magnet(kept) = prepared.input else {
            panic!("expected magnet");
        };
        assert_eq!(kept, with_tracker, "{backend:?}");
    }
}

#[tokio::test]
async fn torrent_fetch_downloads_bytes_with_cookies_and_ensures_trackers() {
    for backend in backends() {
        let site = MockSite::new(&[(
            "/torrent",
            200,
            &[("content-type", "application/x-bittorrent")],
            TORRENT_BODY,
        )]);
        let url = spawn_site(site.clone()).await;
        let ctx = ctx(backend).await;
        let definition_id = insert_definition(
            &ctx,
            "CookieSite",
            &[format!("{url}/")],
            &definition_yaml("cookie-site", "CookieSite", &format!("{url}/"), ""),
            false,
        )
        .await;
        insert_session(&ctx, definition_id, r#"["session=secret"]"#).await;

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{url}/torrent"), Some("CookieSite"))
            .await
            .unwrap();
        let TorrentInput::File(bytes) = prepared.input else {
            panic!("expected file input");
        };
        assert_eq!(
            prepared.detected_type,
            Some(mydia_downloads::model::Protocol::Torrent)
        );
        // Trackerless torrent gains announce/announce-list, info hash intact.
        assert!(
            bytes.starts_with(b"d8:announce"),
            "{}",
            String::from_utf8_lossy(&bytes[..80.min(bytes.len())])
        );
        assert!(bytes.windows(6).any(|w| w == b"4:info"));
        assert_eq!(
            mydia_downloads::clients::torrent_hash::extract_file(&bytes, true).unwrap(),
            mydia_downloads::clients::torrent_hash::extract_file(TORRENT_BODY, true).unwrap()
        );
        let cookies = site.cookie_headers();
        assert!(
            cookies
                .iter()
                .any(|cookie| cookie.as_deref() == Some("session=secret")),
            "{backend:?} {cookies:?}"
        );
    }
}

#[tokio::test]
async fn torrent_fetch_follows_magnet_redirects_and_scrapes_html_magnets() {
    for backend in backends() {
        let magnet = sample_magnet();
        let site = MockSite::new(&[
            ("/redirect", 302, &[("location", magnet.as_str())], b""),
            (
                "/page",
                200,
                &[("content-type", "text/html")],
                br#"<html><body><a class="dl" href="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&amp;dn=Scraped">dl</a></body></html>"#,
            ),
        ]);
        let url = spawn_site(site).await;
        let ctx = ctx(backend).await;
        insert_definition(
            &ctx,
            "PlainSite",
            &[format!("{url}/")],
            &definition_yaml("plain-site", "PlainSite", &format!("{url}/"), ""),
            false,
        )
        .await;

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{url}/redirect"), Some("PlainSite"))
            .await
            .unwrap();
        let TorrentInput::Magnet(magnet) = prepared.input else {
            panic!("expected magnet from redirect");
        };
        assert!(magnet.starts_with(&sample_magnet()), "{magnet}");
        assert!(magnet.contains("&tr="), "{backend:?}");

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{url}/page"), Some("PlainSite"))
            .await
            .unwrap();
        let TorrentInput::Magnet(scraped) = prepared.input else {
            panic!("expected magnet scraped from HTML");
        };
        assert!(scraped.contains("dn=Scraped"), "{scraped}");
        assert!(!scraped.contains("&amp;"), "{scraped}");
        assert!(scraped.contains("&tr="), "{backend:?}");
    }
}

#[tokio::test]
async fn session_cookies_are_withheld_from_another_origin_on_redirect() {
    for backend in backends() {
        let other_site = MockSite::new(&[(
            "/torrent",
            200,
            &[("content-type", "application/x-bittorrent")],
            TORRENT_BODY,
        )]);
        let other_url = spawn_site(other_site.clone()).await;
        let trusted_site = MockSite::new(&[(
            "/redirect",
            302,
            &[("location", &format!("{other_url}/torrent"))],
            b"",
        )]);
        let trusted_url = spawn_site(trusted_site).await;
        let ctx = ctx(backend).await;
        let definition_id = insert_definition(
            &ctx,
            "ScopedSite",
            &[format!("{trusted_url}/")],
            &definition_yaml("scoped-site", "ScopedSite", &format!("{trusted_url}/"), ""),
            false,
        )
        .await;
        insert_session(&ctx, definition_id, r#"["session=secret"]"#).await;

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{trusted_url}/redirect"), Some("ScopedSite"))
            .await
            .unwrap();
        assert!(
            matches!(prepared.input, TorrentInput::File(_)),
            "{backend:?}"
        );
        let cookies = other_site.cookie_headers();
        assert!(!cookies.is_empty(), "{backend:?}");
        assert!(
            cookies.iter().all(Option::is_none),
            "cookie leaked cross-origin: {cookies:?}"
        );
    }
}

#[tokio::test]
async fn cardigann_download_block_resolves_a_magnet_from_the_metadata_api() {
    for backend in backends() {
        let metadata = format!(
            r#"{{"result": [{{"name": "Ted.Lasso.S04E02.mkv", "info_hash": "{MAGNET_HASH}"}}], "ret": 0}}"#
        );
        let site = MockSite::new(&[
            (
                "/api/json_info",
                200,
                &[("content-type", "application/json")],
                metadata.as_bytes(),
            ),
            (
                "/info/24845983",
                200,
                &[("content-type", "text/html")],
                b"<html><body>landing page with no magnet</body></html>",
            ),
        ]);
        let url = spawn_site(site).await;
        let ctx = ctx(backend).await;
        let download_block = r#"download:
  before:
    path: api/json_info
    inputs:
      hashes: "{{ re_replace .DownloadUri.AbsolutePath \"/info/\" \"\" }}"
  infohash:
    usebeforeresponse: true
    hash:
      selector: :root
      filters:
        - name: regexp
          args: ([A-Fa-f0-9]{40})
    title:
      selector: result[0].name
"#;
        insert_definition(
            &ctx,
            "MagnetDownload",
            &[format!("{url}/")],
            &definition_yaml(
                "magnetdownload",
                "MagnetDownload",
                &format!("{url}/"),
                download_block,
            ),
            false,
        )
        .await;

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{url}/info/24845983"), Some("MagnetDownload"))
            .await
            .unwrap();
        let TorrentInput::Magnet(magnet) = prepared.input else {
            panic!("expected magnet from download block");
        };
        assert!(
            magnet.contains(&format!("xt=urn:btih:{MAGNET_HASH}")),
            "{magnet}"
        );
        assert!(magnet.contains("dn=Ted.Lasso.S04E02.mkv"), "{magnet}");
    }
}

#[tokio::test]
async fn flaresolverr_download_uses_the_solved_body_and_passes_cookies() {
    for backend in backends() {
        let flare_site = MockSite::default();
        let flare_url = spawn_flare(flare_site.clone()).await;
        let indexer_site = MockSite::new(&[(
            "/landing",
            200,
            &[("content-type", "text/html")],
            b"<html>should not be fetched directly</html>",
        )]);
        let indexer_url = spawn_site(indexer_site).await;
        let ctx = ctx_with_env(
            backend,
            &[
                ("FLARESOLVERR_ENABLED", "true"),
                ("FLARESOLVERR_URL", &flare_url),
            ],
        )
        .await;
        let definition_id = insert_definition(
            &ctx,
            "FlareSite",
            &[format!("{indexer_url}/")],
            &definition_yaml("flare-site", "FlareSite", &format!("{indexer_url}/"), ""),
            true,
        )
        .await;
        insert_session(&ctx, definition_id, r#"["session=secret"]"#).await;

        let prepared = ctx
            .service
            .prepare_torrent_input(&format!("{indexer_url}/landing"), Some("FlareSite"))
            .await
            .unwrap();
        let TorrentInput::File(bytes) = prepared.input else {
            panic!("expected file from FlareSolverr");
        };
        assert!(bytes.starts_with(b"d8:announce"), "{backend:?}");
        let requests = flare_site.flare_requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1, "{backend:?}");
        assert_eq!(requests[0]["cmd"], "request.get");
        assert_eq!(requests[0]["url"], format!("{indexer_url}/landing"));
        assert_eq!(requests[0]["cookies"], json!(["session=secret"]));
    }
}

#[tokio::test]
async fn banned_info_hash_refuses_automatic_grabs_and_aliases_the_ban() {
    for backend in backends() {
        let ctx = ctx(backend).await;
        let hash = MAGNET_HASH.to_owned();
        ctx.service
            .add_blacklist(
                "OtherTracker",
                "other-guid",
                "Movie",
                "no_peers",
                &BanOptions {
                    info_hash: Some(hash.clone()),
                    ..BanOptions::default()
                },
            )
            .await
            .unwrap();
        let mut result = SearchResult::new(
            "Movie Release",
            1000,
            Some(5),
            Some(1),
            sample_magnet(),
            "MyIndexer",
        );
        result.guid = Some("my-guid".to_owned());
        let input = TorrentInput::Magnet(sample_magnet());

        let error = ctx
            .service
            .refuse_banned_info_hash(&input, &result, true)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "blacklisted", "{backend:?}");
        let rows = ctx.service.list_blacklist(None, 20, 0).await.unwrap();
        assert!(
            rows.iter().any(|row| {
                row.indexer == "myindexer"
                    && row.guid == "my-guid"
                    && row.failure_reason == "no_peers"
                    && row.info_hash.as_deref() == Some(hash.as_str())
            }),
            "{rows:?}"
        );

        // A manual grab skips enforcement.
        ctx.service
            .refuse_banned_info_hash(&input, &result, false)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn adapter_config_carries_the_indexers_egress_client() {
    for backend in backends() {
        let ctx = ctx_with_env(backend, &[("MYDIA_PROXY_URL", "http://proxy.example:8080")]).await;
        let config = ctx
            .service
            .create_client_config(ClientConfigInput {
                name: Some("qbit-proxy".to_owned()),
                client_type: Some("qbittorrent".to_owned()),
                host: Some("qbit.lan".to_owned()),
                port: Some(8080),
                ..ClientConfigInput::default()
            })
            .await
            .unwrap();
        let adapter = ctx.service.adapter_config(&config);
        let debug = format!("{:?}", adapter.indexer_net());
        assert!(debug.contains("proxied: true"), "{backend:?} {debug}");
        assert!(debug.contains("Indexers"), "{backend:?} {debug}");
    }
}
