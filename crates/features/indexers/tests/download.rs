//! Cardigann `download:` block tests ported from Elixir's
//! `cardigann_download_test.exs` and `cardigann_download_resolution_test.exs`,
//! plus fixtures for each block shape (before/infohash/selectors, GET/POST)
//! and every shipped definition that carries a download block.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::field_reassign_with_default,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::path::{Path, PathBuf};

use chrono::Utc;
use common::{FakeHandler, FakeServer, RequestRecord};
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_indexers::IndexerError;
use mydia_indexers::download::{self, CardigannDownloadResolution, ResolvedDownload};
use mydia_indexers::entities::{cardigann_definitions, cardigann_search_sessions};
use mydia_net::Client;
use sea_orm::{ActiveModelTrait as _, Set};
use serde_json::{Value, json};
use uuid::Uuid;

const INFO_HASH: &str = "d2e202a5d71ea60b26203f2a9003a1e569382096";
const TITLE: &str = "Ted.Lasso.S04E02.1080p.10bit.WEBRip.6CH.x265.HEVC-PSA.mkv";

const LANDING_PAGE: &str = r#"<html><body>
  <h1>Ted.Lasso.S04E02.1080p.10bit.WEBRip.6CH.x265.HEVC-PSA.mkv</h1>
  <a class="other" href="/info/1">details</a>
  <a class="download-link" href="/get/24845983.torrent">download</a>
</body></html>"#;

fn json_info() -> String {
    format!(
        r#"{{"result": [{{"category": "video", "name": "{TITLE}", "info_hash": "{INFO_HASH}", "length": 576012298, "id": 24845983}}], "ret": 0}}"#
    )
}

fn respond(body: impl Into<String>) -> FakeHandler {
    let body = body.into().into_bytes();
    std::sync::Arc::new(move |_| (200, Vec::new(), body.clone()))
}

fn respond_bytes(body: Vec<u8>) -> FakeHandler {
    std::sync::Arc::new(move |_| (200, Vec::new(), body.clone()))
}

async fn resolve(
    db: &TestDb,
    name: &str,
    url: &str,
) -> Result<CardigannDownloadResolution, IndexerError> {
    let net = Client::direct();
    download::resolve_download(&net, db.db(), name, url).await
}

async fn store_definition(
    db: &TestDb,
    name: &str,
    yaml: &str,
    config: Value,
    active_link: Option<&str>,
) -> DbUuid {
    let now = UtcSeconds::new(Utc::now());
    let id = DbUuid(Uuid::new_v4());
    cardigann_definitions::ActiveModel {
        id: Set(id),
        indexer_id: Set(name.to_lowercase()),
        name: Set(name.to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("public".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!([]).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(yaml.to_owned()),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(Some(config.to_string())),
        last_synced_at: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
        health_status: Set(None),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(None),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(false)),
        active_link: Set(active_link.map(str::to_owned)),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(db.db().conn())
    .await
    .unwrap();
    id
}

async fn store_session(db: &TestDb, definition: DbUuid, cookies: &[&str]) {
    let now = UtcSeconds::new(Utc::now());
    cardigann_search_sessions::ActiveModel {
        id: Set(DbUuid(Uuid::new_v4())),
        cardigann_definition_id: Set(definition),
        cookies: Set(serde_json::to_string(cookies).unwrap()),
        expires_at: Set(None),
        inserted_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db.db().conn())
    .await
    .unwrap();
}

fn definition_yaml(id: &str, name: &str, base: &str, settings: &str, download: &str) -> String {
    format!(
        r"---
id: {id}
name: {name}
description: Cardigann download test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
{settings}{download}
caps:
  modes:
    search: [q]
search:
  paths:
    - path: search
  rows:
    selector: tr
  fields:
    title:
      selector: a
    download:
      selector: a
      attribute: href
"
    )
}

fn requests(server: &FakeServer) -> Vec<RequestRecord> {
    server.requests.lock().unwrap().clone()
}

fn magnet_of(resolution: CardigannDownloadResolution) -> String {
    match resolution {
        CardigannDownloadResolution::Resolved(ResolvedDownload::Magnet(magnet)) => magnet,
        other => panic!("expected a magnet, got {other:?}"),
    }
}

fn link_of(resolution: CardigannDownloadResolution) -> String {
    match resolution {
        CardigannDownloadResolution::Resolved(ResolvedDownload::Link(link)) => link,
        other => panic!("expected a link, got {other:?}"),
    }
}

fn error_of(result: Result<CardigannDownloadResolution, IndexerError>) -> String {
    match result {
        Err(error) => error.to_string(),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn before_request_and_infohash_block_builds_a_magnet() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(json_info())).await;
        let yaml = definition_yaml(
            "magnetdownload",
            "MagnetDownload",
            &tracker.base,
            "",
            r#"download:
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
          args: ([A-F|a-f|0-9]{40})
    title:
      selector: result[0].name
"#,
        );
        store_definition(&env.db, "MagnetDownload", &yaml, json!({}), None).await;
        let magnet = magnet_of(
            resolve(
                &env.db,
                "MagnetDownload",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert!(
            magnet.contains(&format!("xt=urn:btih:{INFO_HASH}")),
            "{magnet}"
        );
        assert!(magnet.contains("Ted.Lasso.S04E02"), "{magnet}");

        let before = tracker.last_request();
        assert_eq!(before.method, "GET");
        assert_eq!(before.path, "/api/json_info");
        assert_eq!(before.query_value("hashes"), Some("24845983"));
    }
}

#[tokio::test]
async fn hash_selector_that_matches_nothing_is_an_error() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(r#"{"result": [], "ret": 1}"#)).await;
        let yaml = definition_yaml(
            "magnetdownload",
            "MagnetDownload",
            &tracker.base,
            "",
            r"download:
  before:
    path: api/json_info
  infohash:
    usebeforeresponse: true
    hash:
      selector: :root
      filters:
        - name: regexp
          args: ([A-F|a-f|0-9]{40})
",
        );
        store_definition(&env.db, "MagnetDownload", &yaml, json!({}), None).await;
        let message = error_of(
            resolve(
                &env.db,
                "MagnetDownload",
                &format!("{}/info/24845983", tracker.base),
            )
            .await,
        );
        assert!(message.contains("hash"), "{message}");
    }
}

#[tokio::test]
async fn failing_title_selector_still_builds_the_magnet() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(format!(
            r#"{{"info_hash": "{INFO_HASH}", "ret": 0}}"#
        )))
        .await;
        let yaml = definition_yaml(
            "magnetdownload",
            "MagnetDownload",
            &tracker.base,
            "",
            r"download:
  before:
    path: api/json_info
  infohash:
    usebeforeresponse: true
    hash:
      selector: :root
      filters:
        - name: regexp
          args: ([A-F|a-f|0-9]{40})
    title:
      selector: result[0].name
",
        );
        store_definition(&env.db, "MagnetDownload", &yaml, json!({}), None).await;
        let magnet = magnet_of(
            resolve(
                &env.db,
                "MagnetDownload",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert!(
            magnet.contains(&format!("xt=urn:btih:{INFO_HASH}")),
            "{magnet}"
        );
    }
}

#[tokio::test]
async fn infohash_block_reads_the_landing_page_without_use_before_response() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(format!(
            "<html><body><h1>{TITLE}</h1><p>{INFO_HASH}</p></body></html>"
        )))
        .await;
        let yaml = definition_yaml(
            "directhash",
            "DirectHash",
            &tracker.base,
            "",
            r"download:
  infohash:
    usebeforeresponse: false
    hash:
      selector: :root
      filters:
        - name: regexp
          args: ([a-f0-9]{40})
    title:
      selector: :root
      filters:
        - name: regexp
          args: <h1>(.+?)</h1>
",
        );
        store_definition(&env.db, "DirectHash", &yaml, json!({}), None).await;
        let magnet = magnet_of(
            resolve(
                &env.db,
                "DirectHash",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert!(
            magnet.contains(&format!("xt=urn:btih:{INFO_HASH}")),
            "{magnet}"
        );
        assert!(magnet.contains("dn=Ted.Lasso.S04E02"), "{magnet}");
        assert_eq!(tracker.last_request().path, "/info/24845983");
    }
}

#[tokio::test]
async fn selectors_block_returns_the_selector_link_made_absolute() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(LANDING_PAGE)).await;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            "",
            r"download:
  selectors:
    - selector: a.download-link
      attribute: href
",
        );
        store_definition(&env.db, "Selector Test", &yaml, json!({}), None).await;
        let link = link_of(
            resolve(
                &env.db,
                "Selector Test",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert_eq!(link, format!("{}/get/24845983.torrent", tracker.base));
    }
}

#[tokio::test]
async fn selectors_pointing_at_a_magnet_return_a_magnet_not_a_link() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let page = format!(
            r#"<html><body><a href="magnet:?xt=urn:btih:{INFO_HASH}&amp;dn=Ted.Lasso">magnet</a></body></html>"#
        );
        let tracker = FakeServer::start(respond(page)).await;
        let yaml = definition_yaml(
            "magnetselectortest",
            "Magnet Selector Test",
            &tracker.base,
            "",
            r#"download:
  selectors:
    - selector: a[href^="magnet:?xt="]
      attribute: href
"#,
        );
        store_definition(&env.db, "Magnet Selector Test", &yaml, json!({}), None).await;
        let magnet = magnet_of(
            resolve(
                &env.db,
                "Magnet Selector Test",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert!(
            magnet.contains(&format!("xt=urn:btih:{INFO_HASH}")),
            "{magnet}"
        );
        assert!(magnet.contains("dn=Ted.Lasso"), "{magnet}");
    }
}

#[tokio::test]
async fn contains_selector_matches_the_landing_page() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(LANDING_PAGE)).await;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            "",
            r#"download:
  selectors:
    - selector: a:contains("download")
      attribute: href
"#,
        );
        store_definition(&env.db, "Selector Test", &yaml, json!({}), None).await;
        let link = link_of(
            resolve(
                &env.db,
                "Selector Test",
                &format!("{}/info/1", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert_eq!(link, format!("{}/get/24845983.torrent", tracker.base));
    }
}

#[tokio::test]
async fn windows_1251_download_page_is_decoded_before_matching() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let mut page = Vec::new();
        page.extend_from_slice(b"<html><body><a href=\"/get/1.torrent\">");
        page.extend_from_slice(&[0xD1, 0xEA, 0xE0, 0xF7, 0xE0, 0xF2, 0xFC]);
        page.extend_from_slice(b"</a></body></html>");
        let tracker = FakeServer::start(respond_bytes(page)).await;
        let yaml = definition_yaml(
            "cp1251selectortest",
            "CP1251 Selector Test",
            &tracker.base,
            "",
            r#"download:
  selectors:
    - selector: a:contains("Скачать")
      attribute: href
"#,
        )
        .replace("encoding: UTF-8", "encoding: windows-1251");
        store_definition(&env.db, "CP1251 Selector Test", &yaml, json!({}), None).await;
        let link = link_of(
            resolve(
                &env.db,
                "CP1251 Selector Test",
                &format!("{}/info/1", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert_eq!(link, format!("{}/get/1.torrent", tracker.base));
    }
}

#[tokio::test]
async fn selector_uses_config_setting_default_and_operator_override() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(LANDING_PAGE)).await;
        let settings = "settings:\n  - name: pick\n    type: select\n    default: /get/\n";
        let download = r#"download:
  selectors:
    - selector: a[href*="{{ .Config.pick }}"]
      attribute: href
"#;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            settings,
            download,
        );
        store_definition(&env.db, "Selector Default", &yaml, json!({}), None).await;
        let link = link_of(
            resolve(
                &env.db,
                "Selector Default",
                &format!("{}/info/1", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert_eq!(link, format!("{}/get/24845983.torrent", tracker.base));

        store_definition(
            &env.db,
            "Selector Override",
            &yaml,
            json!({"pick": "/nowhere/"}),
            None,
        )
        .await;
        let message = error_of(
            resolve(
                &env.db,
                "Selector Override",
                &format!("{}/info/1", tracker.base),
            )
            .await,
        );
        assert!(message.contains("download selector"), "{message}");
    }
}

#[tokio::test]
async fn selector_config_does_not_expose_session_cookies() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(LANDING_PAGE)).await;
        let settings = "settings:\n  - name: pick\n    type: select\n    default: /get/\n";
        let download = r#"download:
  selectors:
    - selector: a[href*="{{ .Config.pick }}"]
      attribute: href
"#;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            settings,
            download,
        );
        let definition = store_definition(
            &env.db,
            "Selector Config",
            &yaml,
            json!({"pick": "/get/"}),
            None,
        )
        .await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let link = link_of(
            resolve(
                &env.db,
                "Selector Config",
                &format!("{}/info/1", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert_eq!(link, format!("{}/get/24845983.torrent", tracker.base));

        let credential_download = r#"download:
  selectors:
    - selector: a[href*="{{ .Config.cookie }}"]
      attribute: href
"#;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            settings,
            credential_download,
        );
        let definition = store_definition(
            &env.db,
            "Selector Credential",
            &yaml,
            json!({"pick": "/get/"}),
            None,
        )
        .await;
        store_session(&env.db, definition, &["session=secret"]).await;
        assert!(
            resolve(
                &env.db,
                "Selector Credential",
                &format!("{}/info/1", tracker.base)
            )
            .await
            .is_err()
        );
    }
}

#[tokio::test]
async fn invalid_selector_error_names_the_definition_and_label() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(LANDING_PAGE)).await;
        let yaml = definition_yaml(
            "selectortest",
            "Selector Test",
            &tracker.base,
            "",
            r#"download:
  selectors:
    - selector: "a["
      attribute: href
"#,
        );
        store_definition(&env.db, "Selector Test", &yaml, json!({}), None).await;
        let message = error_of(
            resolve(
                &env.db,
                "Selector Test",
                &format!("{}/info/1", tracker.base),
            )
            .await,
        );
        assert!(message.contains("Invalid selector"), "{message}");
        assert!(message.contains("selectortest"), "{message}");
        assert!(message.contains(r#"invalid selector "a[""#), "{message}");
        assert!(
            !message.contains("no download selector matched"),
            "{message}"
        );
    }
}

#[tokio::test]
async fn definitions_without_a_download_block_are_not_applicable() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let yaml = definition_yaml("plain", "Plain", "https://plain.example", "", "");
        store_definition(&env.db, "Plain", &yaml, json!({}), None).await;
        assert_eq!(
            resolve(&env.db, "Plain", "https://plain.example/info/1")
                .await
                .unwrap(),
            CardigannDownloadResolution::NotApplicable
        );

        let empty_download = definition_yaml(
            "emptydownload",
            "Empty Download",
            "https://plain.example",
            "",
            "download:\n  method: get\n",
        );
        store_definition(&env.db, "Empty Download", &empty_download, json!({}), None).await;
        assert_eq!(
            resolve(&env.db, "Empty Download", "https://plain.example/info/1")
                .await
                .unwrap(),
            CardigannDownloadResolution::NotApplicable
        );
    }
}

#[tokio::test]
async fn active_link_is_used_instead_of_the_first_site_link() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let tracker = FakeServer::start(respond(
            r#"<html><body><a href="magnet:?xt=urn:btih:VIALIVE">m</a></body></html>"#,
        ))
        .await;
        let yaml = definition_yaml(
            "base-url-test",
            "Base URL Test",
            "http://127.0.0.1:1",
            "",
            r#"download:
  selectors:
    - selector: a[href^="magnet:"]
      attribute: href
"#,
        );
        store_definition(
            &env.db,
            "Base URL Test",
            &yaml,
            json!({}),
            Some(&tracker.base),
        )
        .await;
        let magnet = magnet_of(resolve(&env.db, "Base URL Test", "/dl/1").await.unwrap());
        assert!(magnet.contains("VIALIVE"), "{magnet}");
        assert_eq!(tracker.last_request().path, "/dl/1");
    }
}

#[tokio::test]
async fn download_url_redirecting_to_a_magnet_resolves_to_that_magnet() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let magnet = format!("magnet:?xt=urn:btih:{INFO_HASH}&dn=Harbour.Lights.S01");
        let location = magnet.clone();
        let tracker = FakeServer::start(std::sync::Arc::new(move |_| {
            (
                302,
                vec![("location".to_owned(), location.clone())],
                Vec::new(),
            )
        }))
        .await;
        let yaml = definition_yaml(
            "dl-magnet-redirect",
            "DL Magnet Redirect",
            &tracker.base,
            "",
            r"download:
  selectors:
    - selector: a.dl
      attribute: href
",
        );
        store_definition(&env.db, "DL Magnet Redirect", &yaml, json!({}), None).await;
        let resolved = resolve(
            &env.db,
            "DL Magnet Redirect",
            &format!("{}/dl/1", tracker.base),
        )
        .await
        .unwrap();
        assert_eq!(
            resolved,
            CardigannDownloadResolution::Resolved(ResolvedDownload::Magnet(magnet))
        );
    }
}

#[tokio::test]
async fn redirect_to_a_landing_page_still_runs_download_selectors() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let magnet = format!("magnet:?xt=urn:btih:{INFO_HASH}&dn=Harbour.Lights.S01");
        let page = format!(
            r#"<html><body><a class="dl" href="magnet:?xt=urn:btih:{INFO_HASH}&amp;dn=Harbour.Lights.S01">get</a></body></html>"#
        );
        let tracker = FakeServer::start(std::sync::Arc::new(move |request: &RequestRecord| {
            if request.path == "/dl/2" {
                (
                    302,
                    vec![("location".to_owned(), "/page/2".to_owned())],
                    Vec::new(),
                )
            } else {
                (200, Vec::new(), page.clone().into_bytes())
            }
        }))
        .await;
        let yaml = definition_yaml(
            "dl-page-redirect",
            "DL Page Redirect",
            &tracker.base,
            "",
            r"download:
  selectors:
    - selector: a.dl
      attribute: href
",
        );
        store_definition(&env.db, "DL Page Redirect", &yaml, json!({}), None).await;
        let resolved = resolve(
            &env.db,
            "DL Page Redirect",
            &format!("{}/dl/2", tracker.base),
        )
        .await
        .unwrap();
        assert_eq!(
            resolved,
            CardigannDownloadResolution::Resolved(ResolvedDownload::Magnet(magnet))
        );
    }
}

#[tokio::test]
async fn session_cookie_is_not_carried_onto_a_cross_host_redirect() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let foreign = FakeServer::start(respond(
            r#"<html><a class="dl" href="/x.torrent">get</a></html>"#,
        ))
        .await;
        let foreign_base = foreign.base.clone();
        let site = FakeServer::start(std::sync::Arc::new(move |_| {
            (
                302,
                vec![("location".to_owned(), format!("{foreign_base}/get.torrent"))],
                Vec::new(),
            )
        }))
        .await;
        let yaml = definition_yaml(
            "dl-redirect-scope",
            "DL Redirect Scope",
            &site.base,
            "",
            r"download:
  selectors:
    - selector: a.dl
      attribute: href
",
        );
        let definition =
            store_definition(&env.db, "DL Redirect Scope", &yaml, json!({}), None).await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let _ = resolve(&env.db, "DL Redirect Scope", &format!("{}/dl/3", site.base)).await;
        let foreign_requests = requests(&foreign);
        assert_eq!(foreign_requests.len(), 1);
        assert!(
            !foreign_requests[0].headers.contains_key("cookie"),
            "{:?}",
            foreign_requests[0].headers
        );
    }
}

#[tokio::test]
async fn credential_scope_withholds_the_session_from_a_foreign_host() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let site = FakeServer::start(respond("d8:announce")).await;
        let foreign = FakeServer::start(respond("d8:announce")).await;
        let yaml = definition_yaml(
            "dl-scope",
            "DL Scope",
            &site.base,
            "",
            r"download:
  selectors:
    - selector: a.dl
      attribute: href
",
        );
        let definition = store_definition(&env.db, "DL Scope", &yaml, json!({}), None).await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let _ = resolve(
            &env.db,
            "DL Scope",
            &format!("{}/get.torrent", foreign.base),
        )
        .await;
        let foreign_requests = requests(&foreign);
        assert_eq!(foreign_requests.len(), 1);
        assert!(
            !foreign_requests[0].headers.contains_key("cookie"),
            "{:?}",
            foreign_requests[0].headers
        );
    }
}

#[tokio::test]
async fn credential_scope_sends_the_session_to_the_site_host() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let site = FakeServer::start(respond("d8:announce")).await;
        let yaml = definition_yaml(
            "dl-scope-ok",
            "DL Scope OK",
            &site.base,
            "",
            r"download:
  selectors:
    - selector: a.dl
      attribute: href
",
        );
        let definition = store_definition(&env.db, "DL Scope OK", &yaml, json!({}), None).await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let _ = resolve(&env.db, "DL Scope OK", "/get.torrent").await;
        let site_requests = requests(&site);
        assert_eq!(site_requests.len(), 1);
        assert_eq!(
            site_requests[0].headers.get("cookie").map(String::as_str),
            Some("session=secret")
        );
    }
}

#[tokio::test]
async fn credential_scope_trusts_an_operator_configured_api_host() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        let site = FakeServer::start(respond("d8:announce")).await;
        let api = FakeServer::start(respond("d8:announce")).await;
        let settings = "settings:\n  - name: apiurl\n    type: text\n    default: unused.invalid\n";
        let yaml = format!(
            r#"---
id: dl-scope-apiurl
name: DL Scope Apiurl
description: download host named by the operator's apiurl setting
language: en-US
type: private
encoding: UTF-8
links:
  - {site}/
{settings}caps:
  modes:
    search: [q]
search:
  paths:
    - path: "http://{{{{ .Config.apiurl }}}}/search"
  rows:
    selector: tr
  fields:
    title:
      selector: a
    download:
      selector: a
      attribute: href
download:
  selectors:
    - selector: a.dl
      attribute: href
"#,
            site = site.base
        );
        let api_host = api.base.trim_start_matches("http://").to_owned();
        let definition = store_definition(
            &env.db,
            "DL Scope Apiurl",
            &yaml,
            json!({"apiurl": api_host}),
            None,
        )
        .await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let _ = resolve(
            &env.db,
            "DL Scope Apiurl",
            &format!("{}/get.torrent", api.base),
        )
        .await;
        let api_requests = requests(&api);
        assert_eq!(api_requests.len(), 1);
        assert_eq!(
            api_requests[0].headers.get("cookie").map(String::as_str),
            Some("session=secret")
        );
    }
}

#[tokio::test]
async fn unknown_definition_and_download_config_read_the_stored_row() {
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        assert_eq!(
            resolve(&env.db, "Nonexistent", "https://example.test/info/1")
                .await
                .unwrap(),
            CardigannDownloadResolution::NotApplicable
        );

        let tracker = FakeServer::start(respond(json_info())).await;
        let yaml = definition_yaml(
            "magnetdownload",
            "MagnetDownload",
            &tracker.base,
            "",
            r"download:
  before:
    path: api/json_info
  infohash:
    usebeforeresponse: true
    hash:
      selector: :root
      filters:
        - name: regexp
          args: ([A-Fa-f0-9]{40})
",
        );
        let definition = store_definition(&env.db, "MagnetDownload", &yaml, json!({}), None).await;
        store_session(&env.db, definition, &["session=secret"]).await;
        let config = download::download_config(env.db.db(), "MagnetDownload", Utc::now())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(config.cookies, vec!["session=secret".to_owned()]);
        assert!(!config.flaresolverr_enabled);

        let magnet = magnet_of(
            resolve(
                &env.db,
                "MagnetDownload",
                &format!("{}/info/24845983", tracker.base),
            )
            .await
            .unwrap(),
        );
        assert!(
            magnet.contains(&format!("xt=urn:btih:{INFO_HASH}")),
            "{magnet}"
        );
    }
}

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

fn read_fixture(dir: &Path, names: &[&str]) -> String {
    names
        .iter()
        .find_map(|name| {
            std::fs::read(dir.join(name))
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        })
        .unwrap_or_else(|| panic!("fixture {} has no response file", dir.display()))
}

enum Expected {
    Magnet {
        hash: &'static str,
        title: Option<&'static str>,
    },
    Link {
        path: &'static str,
    },
    AbsoluteLink(&'static str),
}

fn assert_resolution(resolution: CardigannDownloadResolution, base: &str, expected: &Expected) {
    match expected {
        Expected::Magnet { hash, title } => {
            let magnet = magnet_of(resolution);
            assert!(magnet.contains(&format!("xt=urn:btih:{hash}")), "{magnet}");
            if let Some(title) = title {
                assert!(magnet.contains(&format!("dn={title}")), "{magnet}");
            }
        }
        Expected::Link { path } => {
            assert_eq!(link_of(resolution), format!("{base}{path}"));
        }
        Expected::AbsoluteLink(link) => {
            assert_eq!(link_of(resolution), *link);
        }
    }
}

#[tokio::test]
async fn download_fixtures_cover_each_block_shape() {
    let root = fixture_root().join("download");
    let cases: &[(&str, &str, &str, Expected)] = &[
        (
            "before_infohash",
            "response.json",
            "/info/24845983",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Fixture.Release.1080p.mkv"),
            },
        ),
        (
            "before_infohash_post",
            "response.json",
            "/info/24845983",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Posted.Release.mkv"),
            },
        ),
        (
            "infohash_direct",
            "response.html",
            "/info/24845983",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Direct.Release.mkv"),
            },
        ),
        (
            "before_selectors",
            "response.html",
            "/details?id=42",
            Expected::Link {
                path: "/get/1.torrent",
            },
        ),
        (
            "selectors_link",
            "response.html",
            "/info/24845983",
            Expected::Link {
                path: "/get/24845983.torrent",
            },
        ),
        (
            "selectors_magnet",
            "response.html",
            "/info/24845983",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Ted.Lasso"),
            },
        ),
        (
            "selectors_filters",
            "response.html",
            "/info/24845983",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Ted.Lasso"),
            },
        ),
    ];
    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        for (shape, response_file, path, expected) in cases {
            let dir = root.join(shape);
            let yaml = std::fs::read_to_string(dir.join("definition.yml"))
                .unwrap_or_else(|error| panic!("{shape} definition: {error}"));
            let body = read_fixture(&dir, &[response_file]);
            let tracker = FakeServer::start(respond(body)).await;
            store_definition(&env.db, shape, &yaml, json!({}), Some(&tracker.base)).await;
            let resolution = resolve(&env.db, shape, &format!("{}{path}", tracker.base))
                .await
                .unwrap_or_else(|error| panic!("{shape} failed: {error}"));
            assert_resolution(resolution, &tracker.base, expected);
            let seen = requests(&tracker);
            match *shape {
                "before_infohash" => {
                    assert_eq!(seen.len(), 1, "{shape}");
                    assert_eq!(seen[0].path, "/api/json_info");
                    assert_eq!(seen[0].query_value("hashes"), Some("24845983"));
                }
                "before_infohash_post" => {
                    assert_eq!(seen.len(), 1, "{shape}");
                    assert_eq!(seen[0].method, "POST");
                    assert_eq!(seen[0].path, "/api/json_info");
                    assert!(seen[0].body.contains("path="), "{}", seen[0].body);
                }
                "before_selectors" => {
                    assert_eq!(seen.len(), 1, "{shape}");
                    assert_eq!(seen[0].path, "/api/links");
                    assert_eq!(seen[0].query_value("id"), Some("42"));
                }
                _ => assert_eq!(seen.len(), 1, "{shape}"),
            }
        }
    }
}

#[tokio::test]
async fn shipped_definitions_download_blocks_resolve() {
    let root = fixture_root().join("cardigann");
    let cases: &[(&str, Expected)] = &[
        (
            "1337x",
            Expected::AbsoluteLink(
                "http://itorrents.org/torrent/1111111111111111111111111111111111111111.torrent",
            ),
        ),
        (
            "blueroms",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Blue.Roms"),
            },
        ),
        (
            "byrutor",
            Expected::Link {
                path: "/download/1.torrent",
            },
        ),
        (
            "crackingpatching",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Cracking.Patching"),
            },
        ),
        (
            "ebookbay",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some(TITLE),
            },
        ),
        (
            "limetorrents",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Lime.Torrents"),
            },
        ),
        (
            "magnetdownload",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Magnet.Download.Release.mkv"),
            },
        ),
        (
            "torrentdownloads",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Torrent.Downloads"),
            },
        ),
        (
            "torrentgalaxyclone",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Torrent.Galaxy"),
            },
        ),
        (
            "torrentproject2",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("Torrent.Project"),
            },
        ),
        (
            "world-torrent",
            Expected::Magnet {
                hash: INFO_HASH,
                title: Some("World.Torrent"),
            },
        ),
    ];
    assert_eq!(cases.len(), 11);

    for backend in backends() {
        let env = common::test_env(backend, &[], "").await;
        for (definition, expected) in cases {
            let dir = root.join(definition);
            let yaml = std::fs::read_to_string(dir.join("definition.yml")).unwrap();
            let parsed = mydia_indexers::cardigann::parse_definition(&yaml).unwrap();
            assert!(
                parsed.download.is_some(),
                "{definition} has no download block"
            );
            let body = read_fixture(&dir, &["download.html", "download.json"]);
            let tracker = FakeServer::start(respond(body)).await;
            let name = format!("shipped-{definition}");
            store_definition(&env.db, &name, &yaml, json!({}), Some(&tracker.base)).await;
            let resolution = resolve(&env.db, &name, &format!("{}/info/24845983", tracker.base))
                .await
                .unwrap_or_else(|error| panic!("{definition} failed: {error}"));
            assert_resolution(resolution, &tracker.base, expected);
            let seen = requests(&tracker);
            assert_eq!(seen.len(), 1, "{definition} made {} requests", seen.len());
        }
    }
}

/// These errors are logged, and links carry passkeys. The HTTP client
/// follows every other redirect status itself.
#[tokio::test]
async fn redirect_errors_name_the_site_and_not_the_link() {
    let block = "download:\n  selectors:\n    - selector: a.dl\n      attribute: href\n";
    let stay = format!("followredirect: false\n{block}");
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    for (name, location, download, expected) in [
        (
            "Endless",
            Some("/dl/2?passkey=hush"),
            block,
            "Too many redirects",
        ),
        ("Lost", None, block, "Redirect with no Location header"),
        (
            "Unfollowed",
            Some("/dl/2?passkey=hush"),
            stay.as_str(),
            "the redirect was not followed",
        ),
    ] {
        let tracker = FakeServer::start(std::sync::Arc::new(move |_| {
            let location = location.map(|to| ("location".to_owned(), to.to_owned()));
            (300, location.into_iter().collect(), Vec::new())
        }))
        .await;
        let id = name.to_lowercase();
        let yaml = definition_yaml(&id, name, &tracker.base, "", download);
        store_definition(&env.db, name, &yaml, json!({}), None).await;
        let link = format!("{}/dl/1?passkey=hush", tracker.base);
        let error = resolve(&env.db, name, &link).await.unwrap_err().to_string();
        let site = tracker.base.trim_start_matches("http://");
        assert!(error.contains(expected) && error.contains(site), "{error}");
        assert!(
            !error.contains("hush") && !error.contains("/dl/"),
            "{error}"
        );
    }
}
