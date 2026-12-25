//! Adapter tests against in-process fake HTTP servers: Newznab, Jackett,
//! Prowlarr and the built-in Cardigann engine, plus category mapping,
//! ranking/dedup and template/filter behaviour.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    clippy::items_after_statements,
    clippy::field_reassign_with_default,
    clippy::float_cmp,
    clippy::unreadable_literal,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::TimeZone as _;
use common::FakeServer;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_indexers::adapters::cardigann::{
    CardigannConfig, DEFAULT_USER_AGENT, request_timeout_ms, search_defined,
};
use mydia_indexers::adapters::{
    AdapterConfig, DEFAULT_SEARCH_TIMEOUT_MS, SearchOptions, jackett, newznab, prowlarr,
};
use mydia_indexers::cardigann;
use mydia_indexers::cardigann::template::{TemplateContext, render, render_encoded};
use mydia_indexers::category;
use mydia_indexers::entities::cardigann_definitions;
use mydia_indexers::model::SearchResult;
use mydia_indexers::ranking;
use mydia_net::Client;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _, Set};
use serde_json::json;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

fn adapter(kind: &str, base: &str) -> AdapterConfig {
    let url = url::Url::parse(base).unwrap();
    AdapterConfig {
        kind: kind.to_owned(),
        name: "TestIndexer".to_owned(),
        host: url.host_str().unwrap().to_owned(),
        port: url.port().unwrap(),
        use_ssl: false,
        api_key: Some("test-key".to_owned()),
        base_path: String::new(),
        api_path: "/api".to_owned(),
        indexer_ids: vec!["3".to_owned(), "7".to_owned(), "bad".to_owned()],
        categories: vec![2000],
        timeout_ms: 5_000,
    }
}

const NEWZNAB_CAPS: &str = r#"<?xml version="1.0"?>
<caps><server appname="NZBHydra2" version="2.0"/><categories><category id="2000" name="Movies"/><category id="5000" name="TV"/></categories></caps>"#;

const NEWZNAB_RESULTS: &str = r#"<?xml version="1.0"?>
<rss xmlns:newznab="http://www.newznab.com/DTD/2010/feeds/attributes/"><channel>
<item>
  <title>Movie.Name.2023.1080p.BluRay.x264-GRP</title>
  <link>http://example.test/details/1</link>
  <guid>http://example.test/guid/1</guid>
  <comments>http://example.test/comments/1</comments>
  <pubDate>Mon, 02 Jan 2023 15:04:05 +0000</pubDate>
  <enclosure url="http://example.test/dl/1.nzb" length="123456"/>
  <newznab:attr name="category" value="2040"/>
  <newznab:attr name="tmdbid" value="42"/>
  <newznab:attr name="imdbid" value="1234567"/>
  <newznab:attr name="usenetdate" value="Mon, 02 Jan 2023 15:04:05 +0000"/>
  <newznab:attr name="completion" value="95"/>
  <newznab:attr name="grabs" value="7"/>
  <newznab:attr name="downloadvolumefactor" value="0"/>
  <newznab:attr name="minimumratio" value="1.5"/>
  <newznab:attr name="minimumseedtime" value="60"/>
</item>
<item>
  <title>No.Download</title>
  <guid>http://example.test/guid/2</guid>
</item>
</channel></rss>"#;

#[tokio::test]
async fn newznab_caps_and_search() {
    let server = FakeServer::start(FakeServer::handler(|req| match req.query_value("t") {
        Some("caps") => common::xml_response(200, NEWZNAB_CAPS),
        Some("search") => common::xml_response(200, NEWZNAB_RESULTS),
        _ => FakeServer::text(404, "not found"),
    }))
    .await;
    let config = adapter("newznab", &server.base);
    let net = Client::direct();

    let info = newznab::test_connection(&net, &config).await.unwrap();
    assert_eq!(info.name, "NZBHydra2");
    assert_eq!(info.version, "2.0");

    let caps = newznab::get_capabilities(&net, &config).await.unwrap();
    assert_eq!(caps.categories.len(), 2);
    assert_eq!(caps.categories[0].id, 2000);
    assert!(caps.searching.tv_search.available);

    let results = newznab::search(
        &net,
        &config,
        "Movie Name",
        &SearchOptions {
            categories: vec![2040],
            limit: Some(25),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.title, "Movie.Name.2023.1080p.BluRay.x264-GRP");
    assert_eq!(result.size, 123_456);
    assert_eq!(result.seeders, None);
    assert_eq!(result.leechers, None);
    assert_eq!(result.download_url, "http://example.test/dl/1.nzb");
    assert_eq!(
        result.info_url.as_deref(),
        Some("http://example.test/comments/1")
    );
    assert_eq!(result.category, Some(2040));
    assert_eq!(result.download_protocol.as_deref(), Some("nzb"));
    assert_eq!(result.tmdb_id, Some(42));
    assert_eq!(result.imdb_id.as_deref(), Some("tt1234567"));
    assert_eq!(result.nzb_grabs, Some(7));
    assert_eq!(result.nzb_completion, Some(0.95));
    assert_eq!(result.guid.as_deref(), Some("http://example.test/guid/1"));
    assert_eq!(
        result.quality.as_ref().unwrap().resolution.as_deref(),
        Some("1080p")
    );
    let terms = result.terms.as_ref().unwrap();
    assert_eq!(terms.download_volume_factor, Some(0.0));
    assert_eq!(terms.minimum_ratio, Some(1.5));
    assert_eq!(terms.minimum_seed_time, Some(60));

    let search_req = server.last_request();
    assert_eq!(search_req.path, "/api");
    assert_eq!(search_req.query_value("apikey"), Some("test-key"));
    assert_eq!(search_req.query_value("q"), Some("Movie Name"));
    assert_eq!(search_req.query_value("cat"), Some("2040"));
    assert_eq!(search_req.query_value("limit"), Some("25"));
}

const JACKETT_RESULTS: &str = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel>
<item>
  <title>Show.S01E02.720p.WEB-DL.x264</title>
  <link>http://jackett.test/details/9</link>
  <guid>http://jackett.test/guid/9</guid>
  <pubDate>Tue, 03 Jan 2023 10:00:00 +0000</pubDate>
  <enclosure url="http://jackett.test/dl/9.torrent" length="2000"/>
  <jackettindexer>MyTracker</jackettindexer>
  <torznab:attr name="seeders" value="12"/>
  <torznab:attr name="peers" value="3"/>
  <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"/>
  <torznab:attr name="category" value="5040"/>
  <torznab:attr name="tvdbid" value="99"/>
  <torznab:attr name="downloadvolumefactor" value="0.5"/>
</item>
</channel></rss>"#;

#[tokio::test]
async fn jackett_caps_and_search() {
    let server = FakeServer::start(FakeServer::handler(|req| match req.query_value("t") {
        Some("caps") => common::xml_response(
            200,
            r#"<caps server="Jackett" version="0.21"><categories><category id="5000" name="TV"/></categories></caps>"#,
        ),
        Some("search") => common::xml_response(200, JACKETT_RESULTS),
        _ => FakeServer::text(404, "no"),
    }))
    .await;
    let config = adapter("jackett", &server.base);
    let net = Client::direct();
    let info = jackett::test_connection(&net, &config).await.unwrap();
    assert_eq!(info.name, "Jackett");
    assert_eq!(info.version, "0.21");
    let caps = jackett::get_capabilities(&net, &config).await.unwrap();
    assert_eq!(caps.categories[0].id, 5000);

    let results = jackett::search(&net, &config, "show", &SearchOptions::default())
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.indexer, "MyTracker");
    assert_eq!(result.seeders, Some(12));
    assert_eq!(result.leechers, Some(3));
    assert_eq!(
        result.download_url,
        "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert_eq!(
        result.info_url.as_deref(),
        Some("http://jackett.test/guid/9")
    );
    assert_eq!(result.category, Some(5040));
    assert_eq!(result.tvdb_id, Some(99));
    assert_eq!(
        result.terms.as_ref().unwrap().download_volume_factor,
        Some(0.5)
    );
    assert_eq!(
        server.last_request().path,
        "/api/v2.0/indexers/all/results/torznab/api"
    );
}

#[tokio::test]
async fn prowlarr_connection_search_privacy_and_paused() {
    let future = chrono::Utc::now() + chrono::Duration::hours(2);
    let future_text = future.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let future_status = future_text.clone();
    let server = FakeServer::start(FakeServer::handler(move |req| match req.path.as_str() {
        "/api/v1/system/status" => {
            FakeServer::json(200, &json!({"version": "1.2.3", "appName": "Prowlarr"}))
        }
        "/api/v1/indexer" => FakeServer::json(
            200,
            &json!([
                {"id": 1, "name": "PrivateTracker", "enable": true, "privacy": "private", "protocol": "torrent"},
                {"id": 2, "name": "PublicTracker", "enable": true, "privacy": "public", "protocol": "torrent"},
                {"id": 3, "name": "Disabled", "enable": false, "privacy": "public"}
            ]),
        ),
        "/api/v1/indexerstatus" => FakeServer::json(
            200,
            &json!([{"indexerId": 1, "disabledTill": future_status}]),
        ),
        "/api/v1/search" => FakeServer::json(
            200,
            &json!([
                {
                    "title": "Movie.2024.2160p.WEB-DL.DDP5.1.HDR.x265-GRP",
                    "size": 999,
                    "seeders": 50,
                    "leechers": 4,
                    "infoHash": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB",
                    "downloadUrl": "http://prowlarr.test/download/1",
                    "infoUrl": "http://prowlarr.test/details/1",
                    "indexer": "PrivateTracker",
                    "indexerId": 1,
                    "categoryId": 2045,
                    "publishDate": "2024-01-02T03:04:05Z",
                    "downloadProtocol": "torrent",
                    "indexerFlags": ["freeleech"],
                    "guid": "prowlarr-guid-1"
                },
                {
                    "title": "Movie.2024.1080p.WEB-DL.x264-NZB",
                    "size": 500,
                    "indexer": "PublicTracker",
                    "indexerId": 2,
                    "categoryId": 2040,
                    "publishDate": "2024-01-03T03:04:05Z",
                    "downloadProtocol": "usenet",
                    "downloadUrl": "http://prowlarr.test/download/2.nzb",
                    "infoUrl": "http://prowlarr.test/details/2",
                    "completion": 90,
                    "grabs": 12,
                    "guid": "prowlarr-guid-2"
                }
            ]),
        ),
        _ => FakeServer::text(404, "not found"),
    }))
    .await;
    let config = adapter("prowlarr", &server.base);
    let net = Client::direct();

    let info = prowlarr::test_connection(&net, &config).await.unwrap();
    assert_eq!(info.name, "Prowlarr");
    assert_eq!(info.version, "1.2.3");
    assert_eq!(
        server
            .last_request()
            .headers
            .get("x-api-key")
            .map(String::as_str),
        Some("test-key")
    );

    let results = prowlarr::search(
        &net,
        &config,
        "Movie",
        &SearchOptions {
            categories: vec![2000],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(results.len(), 2);
    let torrent = &results[0];
    assert!(torrent.download_url.starts_with("magnet:?xt=urn:btih:bbbb"));
    assert!(torrent.download_url.contains("bbbb"));
    assert_eq!(torrent.seeders, Some(50));
    assert_eq!(torrent.leechers, Some(4));
    assert_eq!(torrent.indexer, "PrivateTracker");
    assert_eq!(torrent.category, Some(2045));
    assert_eq!(torrent.terms.as_ref().unwrap().private, Some(true));
    assert_eq!(
        torrent.terms.as_ref().unwrap().download_volume_factor,
        Some(0.0)
    );
    let nzb = &results[1];
    assert_eq!(nzb.seeders, None);
    assert_eq!(nzb.leechers, None);
    assert_eq!(nzb.nzb_grabs, Some(12));
    assert_eq!(nzb.nzb_completion, Some(0.9));
    assert_eq!(nzb.download_protocol.as_deref(), Some("nzb"));
    assert_eq!(nzb.usenet_date, nzb.published_at);
    assert_eq!(nzb.terms.as_ref().unwrap().private, Some(false));

    // Repeated query params and integer indexerIds (invalid "bad" dropped).
    let search_requests: Vec<_> = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.path == "/api/v1/search")
        .cloned()
        .collect();
    let req = search_requests.last().unwrap();
    assert_eq!(
        req.query.get("indexerIds"),
        Some(&vec!["3".to_owned(), "7".to_owned()])
    );
    assert_eq!(req.query.get("categories"), Some(&vec!["2000".to_owned()]));

    let indexers = prowlarr::list_indexers(&net, &config).await.unwrap();
    assert_eq!(indexers.len(), 3);
    assert_eq!(indexers[0].name, "Disabled");
    let mut paused_config = config.clone();
    paused_config.indexer_ids = vec!["1".to_owned(), "bad".to_owned()];
    let paused = prowlarr::list_paused_indexers(&net, &paused_config)
        .await
        .unwrap();
    assert_eq!(paused.len(), 1);
    assert_eq!(paused[0].name, "PrivateTracker");
    assert_eq!(paused[0].id, 1);
}

#[tokio::test]
async fn prowlarr_retest_indexer_posts_resource_and_surfaces_errors() {
    let resource = json!({
        "id": 7,
        "name": "Amber Tracker",
        "fields": [{"name": "baseUrl", "value": "https://tracker.invalid"}]
    });
    let server_resource = resource.clone();
    let server = FakeServer::start(FakeServer::handler(move |req| {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/v1/indexer/7") => FakeServer::json(200, &server_resource),
            ("POST", "/api/v1/indexer/test") => FakeServer::text(200, ""),
            _ => FakeServer::text(404, "not found"),
        }
    }))
    .await;
    let config = adapter("prowlarr", &server.base);
    let net = Client::direct();

    prowlarr::retest_indexer(&net, &config, 7).await.unwrap();
    let post = server
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|req| req.method == "POST")
        .cloned()
        .unwrap();
    assert_eq!(post.path, "/api/v1/indexer/test");
    assert_eq!(post.query_value("forceTest"), Some("true"));
    assert_eq!(
        post.headers.get("x-api-key").map(String::as_str),
        Some("test-key")
    );
    let body: serde_json::Value = serde_json::from_str(&post.body).unwrap();
    assert_eq!(body, resource);

    // A failed test answers 400 with Prowlarr's validation failures.
    let failed = FakeServer::start(FakeServer::handler(|req| match req.path.as_str() {
        "/api/v1/indexer/7" => FakeServer::json(200, &json!({"id": 7})),
        "/api/v1/indexer/test" => FakeServer::json(
            400,
            &json!([
                {"propertyName": "", "errorMessage": "Unable to connect to indexer"},
                {"propertyName": "", "errorMessage": "second failure"}
            ]),
        ),
        _ => FakeServer::text(404, "not found"),
    }))
    .await;
    let error = prowlarr::retest_indexer(&Client::direct(), &adapter("prowlarr", &failed.base), 7)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), "Unable to connect to indexer");

    // Prowlarr no longer knows the indexer.
    let missing = FakeServer::start(FakeServer::handler(|_| FakeServer::text(404, ""))).await;
    let error = prowlarr::retest_indexer(&Client::direct(), &adapter("prowlarr", &missing.base), 7)
        .await
        .unwrap_err();
    assert_eq!(error.kind_name(), "not_found");
    assert_eq!(error.to_string(), "Indexer not found in Prowlarr");
}

fn cardigann_yaml(base: &str) -> String {
    format!(
        r#"---
id: fake
name: FakeTracker
description: A fake tracker
language: en-US
type: private
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
    - {{id: "20", cat: "TV/HD", desc: "TV HD"}}
  modes:
    search: [q]
    movie-search: [q]
settings:
  - name: sort
    type: select
    default: seeders
search:
  paths:
    - path: "search/{{{{ .Keywords }}}}/{{{{ if eq .Config.sort \"seeders\" }}}}seed{{{{ else }}}}date{{{{ end }}}}"
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    details:
      selector: td.title a
      attribute: href
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
    leechers:
      selector: td.leech
    date:
      selector: td.date
      filters:
        - name: dateparse
          args: "yyyy-MM-dd HH:mm:ss"
    infohash:
      selector: td.hash
      optional: true
    downloadvolumefactor:
      text: "0"
"#
    )
}

const HTML_PAGE: &str = r#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/1">The Matrix 1999 1080p BluRay x264</a></td>
  <td class="dl"><a href="/download/1.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">42</td>
  <td class="leech">5</td>
  <td class="date">2023-05-06 07:08:09</td>
  <td class="hash">aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</td>
</tr>
<tr class="row">
  <td class="cat">20</td>
  <td class="title"><a href="/details/2">Some Show S01E01 720p</a></td>
  <td class="dl"><a href="/download/2.torrent">dl</a></td>
  <td class="size">512 MB</td>
  <td class="seed">7</td>
  <td class="leech">1</td>
  <td class="date">2023-05-07 07:08:09</td>
  <td class="hash"></td>
</tr>
</table></body></html>"#;

#[tokio::test]
async fn cardigann_html_search_template_filters_and_failover() {
    let dead = FakeServer::start(FakeServer::handler(|_| FakeServer::text(404, "gone"))).await;
    let good = FakeServer::start(FakeServer::handler(|req| {
        let _ = req;
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    // The first link is dead; the second answers, so the search promotes it.
    let yaml = cardigann_yaml(&good.base).replace(
        &format!("  - {}/", good.base),
        &format!("  - {}/\n  - {}/", dead.base, good.base),
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    assert_eq!(parsed.id, "fake");
    assert_eq!(parsed.kind, "private");
    assert_eq!(parsed.caps.category_mappings.len(), 2);
    assert_eq!(parsed.default_config().get("sort"), Some(&json!("seeders")));

    let config = CardigannConfig::new("FakeTracker", Some(json!({})));
    let net = Client::direct();
    let outcome = search_defined(
        &net,
        &parsed,
        &config,
        "The Matrix",
        &SearchOptions {
            limit: Some(100),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.promoted_link.as_deref(), Some(good.base.as_str()));
    assert_eq!(outcome.results.len(), 2);
    let first = &outcome.results[0];
    assert_eq!(first.title, "The Matrix 1999 1080p BluRay x264");
    assert_eq!(first.indexer, "FakeTracker");
    assert_eq!(first.category, Some(2040));
    assert_eq!(first.size, 1_610_612_736);
    assert_eq!(first.seeders, Some(42));
    assert_eq!(first.leechers, Some(5));
    assert_eq!(
        first.info_url.as_deref(),
        Some(format!("{}/details/1", good.base).as_str())
    );
    assert!(first.download_url.starts_with("magnet:?xt=urn:btih:"));
    assert_eq!(
        first
            .metadata
            .as_ref()
            .unwrap()
            .source_download_url
            .as_deref(),
        Some(format!("{}/download/1.torrent", good.base).as_str())
    );
    assert_eq!(first.download_protocol.as_deref(), Some("torrent"));
    assert_eq!(first.terms.as_ref().unwrap().private, Some(true));
    assert_eq!(
        first.terms.as_ref().unwrap().download_volume_factor,
        Some(0.0)
    );
    assert_eq!(
        first.published_at.unwrap().to_rfc3339(),
        "2023-05-06T07:08:09+00:00"
    );
    let second = &outcome.results[1];
    assert_eq!(second.category, Some(5040));
    assert_eq!(second.size, 536_870_912);
    assert_eq!(
        second.download_url,
        format!("{}/download/2.torrent", good.base)
    );
    assert_eq!(
        second.info_url.as_deref(),
        Some(format!("{}/details/2", good.base).as_str())
    );

    // Rendered path: template if/else and config default.
    let req = good.last_request();
    assert_eq!(req.path, "/search/The%20Matrix/seed");
    assert_eq!(req.query_value("q"), Some("The Matrix"));

    // Capabilities expose mapped categories.
    let caps = mydia_indexers::adapters::cardigann::capabilities(&parsed);
    assert_eq!(caps.categories.len(), 2);
    assert_eq!(caps.categories[0].id, 10);
    assert!(caps.searching.movie_search.available);
}

#[tokio::test]
async fn cardigann_search_tries_at_most_three_candidates() {
    let dead_links = [
        FakeServer::start(FakeServer::handler(|_| FakeServer::text(404, "gone"))).await,
        FakeServer::start(FakeServer::handler(|_| FakeServer::text(404, "gone"))).await,
        FakeServer::start(FakeServer::handler(|_| FakeServer::text(404, "gone"))).await,
    ];
    let good = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    // The fourth link answers, but a search only tries the first three mirrors.
    let yaml = cardigann_yaml(&good.base).replace(
        &format!("  - {}/", good.base),
        &format!(
            "  - {}/\n  - {}/\n  - {}/\n  - {}/",
            dead_links[0].base, dead_links[1].base, dead_links[2].base, good.base
        ),
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    assert_eq!(parsed.links.len(), 4);

    let config = CardigannConfig::new("FakeTracker", Some(json!({})));
    let error = search_defined(
        &Client::direct(),
        &parsed,
        &config,
        "The Matrix",
        &SearchOptions {
            limit: Some(100),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    for dead in &dead_links {
        assert_eq!(dead.requests.lock().unwrap().len(), 1);
    }
    assert!(good.requests.lock().unwrap().is_empty());
}

/// A tracker that accepts the connection and never answers, so a search ends
/// when its request timeout fires. Time is paused for the request, so the wait
/// costs no wall clock.
#[tokio::test]
async fn cardigann_stored_definition_request_timeout_is_capped_at_thirty_seconds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((connection, _)) = listener.accept().await {
            held.push(connection);
        }
    });
    let env = common::test_env(mydia_db::Backend::Sqlite, &[], "").await;
    let now = chrono::Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    cardigann_definitions::ActiveModel {
        id: Set(DbUuid(uuid::Uuid::new_v4())),
        indexer_id: Set("fake".to_owned()),
        name: Set("FakeTracker".to_owned()),
        description: Set(None),
        language: Set(Some("en-US".to_owned())),
        r#type: Set("private".to_owned()),
        encoding: Set(Some("UTF-8".to_owned())),
        links: Set(json!({"default": format!("http://{addr}/")}).to_string()),
        capabilities: Set(json!({}).to_string()),
        definition: Set(cardigann_yaml(&format!("http://{addr}"))),
        schema_version: Set("v11".to_owned()),
        enabled: Set(true),
        config: Set(None),
        last_synced_at: Set(Some(UtcSeconds::new(now))),
        inserted_at: Set(UtcSeconds::new(now)),
        updated_at: Set(UtcSeconds::new(now)),
        health_status: Set(Some("unknown".to_owned())),
        last_health_check_at: Set(None),
        last_successful_query_at: Set(None),
        consecutive_failures: Set(Some(0)),
        flaresolverr_required: Set(Some(false)),
        flaresolverr_enabled: Set(Some(false)),
        active_link: Set(None),
        link_status: Set(None),
        in_library: Set(true),
    }
    .insert(env.db.db().conn())
    .await
    .unwrap();
    let model = cardigann_definitions::Entity::find()
        .one(env.db.db().conn())
        .await
        .unwrap()
        .unwrap();
    let parsed = cardigann::parse_definition(&model.definition).unwrap();
    let config = CardigannConfig::for_stored_definition(&model, &env.config, Vec::new());

    // A stored definition searches with the 100 s indexer timeout, but Elixir
    // caps one Cardigann request at 30 s (`SearchRequest.receive_timeout/1`).
    assert_eq!(config.timeout_ms, DEFAULT_SEARCH_TIMEOUT_MS);
    assert_eq!(config.timeout_ms, 100_000);
    assert_eq!(config.request_timeout(), Duration::from_secs(30));
    // A smaller timeout is the one the request gets.
    assert_eq!(request_timeout_ms(5_000), 5_000);

    let started = tokio::time::Instant::now();
    tokio::time::pause();
    let error = search_defined(
        &Client::direct(),
        &parsed,
        &config,
        "The Matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind_name(), "timeout");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(30) && elapsed < Duration::from_secs(31),
        "the request must end at Elixir's 30 s receive cap, not the 100 s search timeout: {elapsed:?}"
    );
}

fn cardigann_pages_yaml(base: &str) -> String {
    format!(
        r#"---
id: pages
name: pages
description: test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
    - {{id: "20", cat: "TV/HD", desc: "TV HD"}}
  modes:
    search: [q]
search:
  paths:
    - path: 'page1'
      response:
        type: html
    - path: 'page2'
      response:
        type: html
    - path: 'page3'
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#
    )
}

/// A tracker that answers page 1 and never answers page 2. The paging budget
/// caps page 2's request at the time it has left, and page 1's rows come back
/// when that runs out (`Adapter.Cardigann.@paging_budget_ms`,
/// `SearchPages.collect/7`).
#[tokio::test]
async fn cardigann_paging_budget_caps_a_later_page_and_keeps_page_one() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requested = Arc::new(Mutex::new(Vec::<String>::new()));
    let page_two = Arc::new(tokio::sync::Notify::new());
    {
        let requested = requested.clone();
        let page_two = page_two.clone();
        tokio::spawn(async move {
            while let Ok((mut connection, _)) = listener.accept().await {
                let requested = requested.clone();
                let page_two = page_two.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !head.contains(&b'\n') {
                        let Ok(read) = connection.read(&mut buf).await else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        head.extend_from_slice(&buf[..read]);
                    }
                    let text = String::from_utf8_lossy(&head).into_owned();
                    let path = text
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_owned();
                    requested.lock().unwrap().push(path.clone());
                    if path.starts_with("/page1") {
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                             Connection: close\r\n\r\n{HTML_PAGE}",
                            HTML_PAGE.len()
                        );
                        let _ = connection.write_all(response.as_bytes()).await;
                        let _ = connection.shutdown().await;
                    } else {
                        page_two.notify_one();
                        // The connection stays open without an answer, so only
                        // the page's own timeout ends the wait.
                        std::future::pending::<()>().await;
                    }
                });
            }
        });
    }

    let parsed =
        cardigann::parse_definition(&cardigann_pages_yaml(&format!("http://{addr}"))).unwrap();
    let config = CardigannConfig::new("pages", None);
    let opts = SearchOptions::default();
    let net = Client::direct();
    let started = tokio::time::Instant::now();
    // Time runs while page 1 is fetched, then pauses once page 2's request is in
    // flight, so the page's capped timeout is the only thing that can end it.
    let (outcome, ()) = tokio::join!(
        search_defined(&net, &parsed, &config, "The Matrix", &opts),
        async {
            page_two.notified().await;
            tokio::time::pause();
        }
    );
    let elapsed = started.elapsed();
    let outcome = outcome.unwrap();
    let titles: Vec<&str> = outcome
        .results
        .iter()
        .map(|result| result.title.as_str())
        .collect();
    assert_eq!(
        titles,
        vec!["The Matrix 1999 1080p BluRay x264", "Some Show S01E01 720p"]
    );
    // Page 2 spent the budget, so page 3 was never requested.
    let requested = requested.lock().unwrap().clone();
    assert_eq!(requested.len(), 2, "{requested:?}");
    assert!(requested[0].starts_with("/page1"), "{requested:?}");
    assert!(requested[1].starts_with("/page2"), "{requested:?}");
    // Without the budget, page 2 would have held the search for the 30 s
    // receive timeout cap.
    assert!(
        elapsed >= Duration::from_secs(14) && elapsed < Duration::from_secs(20),
        "page 2 must be capped at the 15 s paging budget: {elapsed:?}"
    );
}

fn cardigann_json_yaml(base: &str) -> String {
    format!(
        r#"---
id: fakejson
name: FakeJSON
description: JSON tracker
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: 45, cat: Movies/HD, desc: "HD"}}
  modes:
    search: [q]
    movie-search: [q]
settings: []
search:
  paths:
    - path: api/movies
      response:
        type: json
  inputs:
    query_term: "{{{{ .Keywords }}}}"
  rows:
    selector: data.movies
    attribute: torrents
  fields:
    _quality:
      selector: quality
    category:
      selector: quality
      case:
        "720p": 45
        "*": 45
    title:
      selector: title
    details:
      selector: ..url
    download:
      selector: url
    infohash:
      selector: hash
    size:
      selector: size_bytes
    seeders:
      selector: seeds
    leechers:
      selector: peers
    date:
      selector: date_uploaded_unix
"#
    )
}

#[tokio::test]
async fn cardigann_json_rows_attribute_and_parent_selectors() {
    let body = json!({
        "data": {
            "movie_count": 1,
            "movies": [{
                "title": "Parent Movie",
                "url": "http://json.test/movie/1",
                "torrents": [{
                    "title": "Parent Movie 2023 720p",
                    "quality": "720p",
                    "url": "/download/1.torrent",
                    "hash": "cccccccccccccccccccccccccccccccccccccccc",
                    "size_bytes": 1000,
                    "seeds": 3,
                    "peers": 1,
                    "date_uploaded_unix": 1700000000
                }]
            }]
        }
    });
    let server =
        FakeServer::start(FakeServer::handler(move |_| FakeServer::json(200, &body))).await;
    let parsed = cardigann::parse_definition(&cardigann_json_yaml(&server.base)).unwrap();
    let outcome = search_defined(
        &Client::direct(),
        &parsed,
        &CardigannConfig::new("FakeJSON", None),
        "Parent Movie",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 1);
    let result = &outcome.results[0];
    assert_eq!(result.title, "Parent Movie 2023 720p");
    assert_eq!(result.category, Some(2040));
    assert_eq!(result.size, 1000);
    assert_eq!(result.seeders, Some(3));
    assert_eq!(result.leechers, Some(1));
    assert_eq!(result.info_url.as_deref(), Some("http://json.test/movie/1"));
    assert!(result.download_url.starts_with("magnet:?"));
    assert_eq!(result.terms.as_ref().unwrap().private, Some(false));
    assert_eq!(result.published_at.unwrap().timestamp(), 1_700_000_000);
}

#[tokio::test]
async fn cardigann_xml_rows_and_fields() {
    let xml = r#"<?xml version="1.0"?>
<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item>
  <raw_title>Some Show S01E01 1080p</raw_title>
  <link>https://xml.test/item/1</link>
  <pubDate>Sat, 03 Jan 2026 01:27:58 GMT</pubDate>
  <torznab:attr name="category" value="2"/>
</item></channel></rss>"#;
    let server =
        FakeServer::start(FakeServer::handler(move |_| common::xml_response(200, xml))).await;
    let yaml = format!(
        r#"---
id: fakexml
name: FakeXML
description: XML tracker
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
caps:
  categorymappings:
    - {{id: 2, cat: TV/HD, desc: "HD"}}
  modes:
    search: [q]
settings: []
search:
  paths:
    - path: /feed
      response:
        type: xml
  rows:
    selector: rss > channel > item
  fields:
    title:
      selector: raw_title
    details:
      selector: link
    download:
      selector: link
    category:
      selector: "[name=category]"
      attribute: value
    size:
      text: "512 MB"
    date:
      selector: pubDate
      filters:
        - name: replace
          args: ["GMT", "+00:00"]
        - name: dateparse
          args: "ddd, dd MMM yyyy HH:mm:ss zzz"
"#,
        base = server.base
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &Client::direct(),
        &parsed,
        &CardigannConfig::new("FakeXML", None),
        "query",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 1);
    let result = &outcome.results[0];
    assert_eq!(result.title, "Some Show S01E01 1080p");
    assert_eq!(result.category, Some(5040));
    assert_eq!(result.size, 536_870_912);
    assert_eq!(result.download_url, "https://xml.test/item/1");
    assert_eq!(result.info_url.as_deref(), Some("https://xml.test/item/1"));
    assert!(result.published_at.is_some());
}

#[test]
fn cardigann_template_and_filters() {
    let mut ctx = TemplateContext::default();
    ctx.keywords = "the matrix".to_owned();
    ctx.config.insert("sort".to_owned(), json!("seeders"));
    ctx.query.insert("season".to_owned(), "2".to_owned());
    ctx.categories = vec![2000, 5000];
    ctx.result.insert("a".to_owned(), "hello".to_owned());
    ctx.result.insert("empty".to_owned(), String::new());
    assert_eq!(
        render(
            "{{ if .Keywords }}{{ .Keywords }}|{{ .Query.Season }}{{ else }}none{{ end }}",
            &ctx
        ),
        "the matrix|2"
    );
    assert_eq!(
        render(
            "{{ if eq .Config.sort \"seeders\" }}seed{{ else }}date{{ end }}",
            &ctx
        ),
        "seed"
    );
    assert_eq!(
        render("{{ or (.Result.empty) (.Result.a) }}", &ctx),
        "hello"
    );
    assert_eq!(render("{{ join .Categories \",\" }}", &ctx), "2000,5000");
    assert_eq!(
        render("{{ re_replace .Keywords \"[^a-z]+\" \"_\" }}", &ctx),
        "the_matrix"
    );
    assert_eq!(render("{{ .True }}-{{ .False }}", &ctx), "true-false");

    use cardigann::filters::apply;
    assert_eq!(
        apply("replace", &["a".into(), "b".into()], "banana"),
        "bbnbnb"
    );
    assert_eq!(
        apply("re_replace", &[r"\d+".into(), "X".into()], "a12b"),
        "aXb"
    );
    assert_eq!(apply("regexp", &[r"(\w+)-(\d+)".into()], "abc-123"), "abc");
    assert_eq!(apply("append", &["!".into()], "hi"), "hi!");
    assert_eq!(apply("prepend", &[">".into()], "hi"), ">hi");
    assert_eq!(apply("trim", &[], "  hi  "), "hi");
    assert_eq!(apply("split", &["=".into(), "-1".into()], "a=b=c"), "c");
    assert_eq!(apply("tolower", &[], "AbC"), "abc");
    assert_eq!(apply("toupper", &[], "AbC"), "ABC");
    assert_eq!(apply("urlencode", &[], "a b"), "a+b");
    assert_eq!(apply("urldecode", &[], "a%20b+c"), "a b c");
    assert_eq!(apply("htmldecode", &[], "a &amp; &#39;b&#39;"), "a & 'b'");
    assert_eq!(
        apply("querystring", &["x".into()], "http://h/p?x=1&y=2"),
        "1"
    );
    assert_eq!(
        apply(
            "jsonjoinarray",
            &["$.a".into(), ",".into()],
            r#"{"a":[1,2]}"#
        ),
        "1,2"
    );
    assert!(
        apply(
            "dateparse",
            &["yyyy-MM-dd HH:mm:ss".into()],
            "2023-01-02 03:04:05"
        )
        .starts_with("2023-01-02T03:04:05")
    );
    assert!(apply("timeago", &[], "2 hours ago").starts_with("20"));
}

#[test]
fn category_mapping_matches_elixir_examples() {
    assert_eq!(
        category::categories_for_type("movies"),
        vec![2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060, 2070, 2080]
    );
    assert_eq!(category::category_name(3040), "Audio/Lossless");
    assert_eq!(category::category_name(1080), "Console/PS3");
    assert_eq!(category::category_name(9999), "Unknown (9999)");
    assert_eq!(category::type_for_category(2040), "movies");
    assert_eq!(category::type_for_category(3000), "other");
    assert_eq!(category::category_id_from_name("Movies/HD"), Some(2040));
    assert_eq!(category::category_id_from_name("TV/WebDL"), Some(5010));
    assert_eq!(category::category_id_from_name("PC/Games"), Some(4050));
    // Prowlarr's names that Elixir's table lacks.
    assert_eq!(category::category_id_from_name("Movies/WEB-DL"), Some(2080));
    assert_eq!(category::category_name(2080), "Movies/WEB-DL");
    assert_eq!(category::category_id_from_name("Books/Mags"), Some(7040));
    assert_eq!(category::category_id_from_name("XXX/Other"), Some(6070));
    assert_eq!(category::category_id_from_name("Unknown"), None);
    let mappings = vec![
        category::CategoryMappingEntry {
            id: Some("42".to_owned()),
            cat: Some("Movies/HD".to_owned()),
            desc: Some("Movies/HD".to_owned()),
        },
        category::CategoryMappingEntry {
            id: Some("7".to_owned()),
            cat: Some("TV/Anime".to_owned()),
            desc: Some("Anime".to_owned()),
        },
    ];
    assert_eq!(
        category::map_site_category_to_torznab("42", &mappings),
        Some(2040)
    );
    assert_eq!(
        category::map_site_category_to_torznab("999", &mappings),
        None
    );
    assert_eq!(
        category::map_site_category_desc_to_torznab(Some("anime"), &mappings),
        Some(5070)
    );
    // An entry whose Torznab name is unknown does not hide a later usable one.
    let unknown_first = [
        category::CategoryMappingEntry {
            id: Some("films".to_owned()),
            cat: Some("Movies/Nowhere".to_owned()),
            desc: None,
        },
        category::CategoryMappingEntry {
            id: Some("Films".to_owned()),
            cat: Some("Movies".to_owned()),
            desc: None,
        },
    ];
    assert_eq!(
        category::map_site_category_to_torznab("films", &unknown_first),
        Some(2000)
    );
    let catalog = category::all_categories();
    assert_eq!(catalog.len(), 49 + 23);
    assert!(
        catalog
            .iter()
            .any(|entry| entry.id == 2080 && entry.name == "Movies/WEB-DL")
    );
}

#[test]
fn dedup_ranking_and_scoring() {
    let mut a = SearchResult::new(
        "Movie.Name.2023.1080p.BluRay.x264",
        1000,
        Some(5),
        Some(1),
        "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "TrackerA",
    );
    a.download_protocol = Some("torrent".to_owned());
    a.quality = Some(mydia_quality::parse_release_quality(&a.title));
    a.info_url = Some("https://a.example/details/1".to_owned());
    let mut b = SearchResult::new(
        "Movie.Name.2023.1080p.BluRay.x264",
        1000,
        Some(50),
        Some(2),
        "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "TrackerB",
    );
    b.download_protocol = Some("torrent".to_owned());
    b.quality = Some(mydia_quality::parse_release_quality(&b.title));
    b.info_url = Some("https://b.example/details/2".to_owned());
    let mut nzb = SearchResult::new(
        "Movie.Name.2023.1080p.BluRay.x264",
        1000,
        None,
        None,
        "https://nzb.example/1.nzb",
        "NZB",
    );
    nzb.download_protocol = Some("nzb".to_owned());
    nzb.nzb_completion = Some(0.9);
    nzb.nzb_grabs = Some(10);
    nzb.quality = Some(mydia_quality::parse_release_quality(&nzb.title));

    let deduped = ranking::deduplicate(vec![a.clone(), b.clone(), nzb.clone()]);
    // Torrent and NZB copies stay separate; the torrent duplicates merge.
    assert_eq!(deduped.len(), 2);
    let merged = deduped
        .iter()
        .find(|r| r.download_protocol.as_deref() == Some("torrent"))
        .unwrap();
    assert_eq!(merged.indexer, "TrackerB");
    assert_eq!(merged.sources.len(), 2);
    assert_eq!(merged.sources[0].indexer, "TrackerA");
    assert_eq!(merged.sources[1].indexer, "TrackerB");

    let ranked = ranking::rank_and_dedupe(vec![a, b, nzb], "Movie Name", 0, 100, true);
    assert_eq!(ranked.len(), 2);
    // The NZB with 90% completion + grabs ranks above the 50-seeder torrent.
    assert_eq!(ranked[0].indexer, "NZB");

    let filtered = ranking::rank_and_dedupe(
        vec![SearchResult::new("T", 1, Some(1), None, "m", "X")],
        "T",
        5,
        100,
        true,
    );
    assert!(filtered.is_empty());

    // Title match bonus favours the title matching the query.
    assert!(ranking::score_title_match("The Matrix 1999 1080p", Some("The Matrix")) > 4.0);
    assert!(ranking::score_title_match("Completely Different", Some("The Matrix")) < 1.0);
    assert_eq!(ranking::score_title_match("Anything", None), 0.0);
}

#[tokio::test]
async fn cardigann_post_search_sends_form_body() {
    let server = FakeServer::start(FakeServer::handler(|req| {
        if req.method == "POST" && req.path.starts_with("/search/") {
            common::xml_response(200, HTML_PAGE)
        } else {
            FakeServer::text(404, "not found")
        }
    }))
    .await;
    let yaml = cardigann_yaml(&server.base).replace(
        "      response:\n        type: html",
        "      method: post\n      response:\n        type: html",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let config = CardigannConfig::new("FakeTracker", Some(json!({"sort": "seeders"})));
    let net = Client::direct();
    let outcome = search_defined(&net, &parsed, &config, "matrix", &SearchOptions::default())
        .await
        .unwrap();
    assert_eq!(outcome.results.len(), 2);
    let req = server.last_request();
    assert_eq!(req.method, "POST");
    assert!(req.query.is_empty(), "{:?}", req.query);
    assert!(req.body.contains("q=matrix"), "{}", req.body);
    assert_eq!(
        req.headers.get("content-type").map(String::as_str),
        Some("application/x-www-form-urlencoded")
    );
}

fn cardigann_simple_yaml(
    base: &str,
    id: &str,
    path: &str,
    extra_root: &str,
    extra_search: &str,
) -> String {
    format!(
        r#"---
id: {id}
name: {id}
description: test
language: en-US
type: public
encoding: UTF-8
links:
  - {base}/
{extra_root}caps:
  categorymappings:
    - {{id: "10", cat: "Movies/HD", desc: "HD"}}
    - {{id: "20", cat: "TV/HD", desc: "TV HD"}}
  modes:
    search: [q]
search:
  paths:
    - path: '{path}'
      response:
        type: html
  inputs:
    q: "{{{{ .Keywords }}}}"
{extra_search}  rows:
    selector: "table tr.row"
  fields:
    category:
      selector: td.cat
    title:
      selector: td.title
    download:
      selector: td.dl a
      attribute: href
    size:
      selector: td.size
    seeders:
      selector: td.seed
"#
    )
}

#[tokio::test]
async fn cardigann_path_template_values_are_url_encoded() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    let yaml = cardigann_simple_yaml(
        &server.base,
        "encoded",
        r#"search/{{ or .Keywords "none" }}/1/"#,
        "",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &Client::direct(),
        &parsed,
        &CardigannConfig::new("encoded", None),
        "What If...? /: &",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
    let req = server.last_request();
    assert_eq!(req.path, "/search/What%20If...%3F%20%2F%3A%20%26/1/");
    // Query parameters are rendered raw and let the HTTP client encode them.
    assert_eq!(req.query_value("q"), Some("What If...? /: &"));
    assert_eq!(
        percent_encode_unreserved("What If...? /: &"),
        "What%20If...%3F%20%2F%3A%20%26"
    );
    assert_eq!(
        render_encoded("{{ .Keywords }}", &ctx_for("What If...? /: &")),
        "What%20If...%3F%20%2F%3A%20%26"
    );
}

#[tokio::test]
async fn cardigann_windows_1251_definition_transcodes_request_and_response() {
    let mut body = Vec::new();
    body.extend_from_slice(
        br#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title">"#,
    );
    body.extend_from_slice(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]);
    body.extend_from_slice(
        br#" 2026 1080p</td>
  <td class="dl"><a href="/download/1.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">42</td>
</tr>
</table></body></html>"#,
    );
    let server = FakeServer::start(FakeServer::handler(move |_| {
        (
            200,
            vec![(
                "content-type".to_owned(),
                "text/html; charset=windows-1251".to_owned(),
            )],
            body.clone(),
        )
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "cp1251", "search/{{ .Keywords }}/", "", "")
        .replace("encoding: UTF-8", "encoding: windows-1251");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &Client::direct(),
        &parsed,
        &CardigannConfig::new("CP1251", None),
        "Привет",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].title, "Привет 2026 1080p");

    let req = server.last_request();
    assert_eq!(req.path, "/search/%CF%F0%E8%E2%E5%F2/");
    assert_eq!(req.raw_query.as_deref(), Some("q=%CF%F0%E8%E2%E5%F2"));
}

fn ctx_for(keywords: &str) -> TemplateContext {
    let mut ctx = TemplateContext::default();
    keywords.clone_into(&mut ctx.keywords);
    ctx
}

fn percent_encode_unreserved(value: &str) -> String {
    cardigann::template::percent_encode_unreserved(value)
}

const INVALID_ROWS_PAGE: &str = r#"<html><body><table>
<tr class="row">
  <td class="cat">10</td>
  <td class="title"><a href="/details/ok">Valid Release 1080p</a></td>
  <td class="dl"><a href="/download/ok.torrent">dl</a></td>
  <td class="size">1.5 GB</td>
  <td class="seed">42</td>
</tr>
<tr class="row">
  <td class="cat">unmapped</td>
  <td class="title"><a href="/details/nocat">Unmapped Category</a></td>
  <td class="dl"><a href="/download/nocat.torrent">dl</a></td>
  <td class="size">512 MB</td>
  <td class="seed">50</td>
</tr>
<tr class="row">
  <td class="cat">20</td>
  <td class="title"><a href="/details/nosize">No Size</a></td>
  <td class="dl"><a href="/download/nosize.torrent">dl</a></td>
  <td class="size"></td>
  <td class="seed">50</td>
</tr>
</table></body></html>"#;

#[tokio::test]
async fn cardigann_search_drops_invalid_releases_unless_interactive() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, INVALID_ROWS_PAGE)
    }))
    .await;
    let yaml = cardigann_simple_yaml(
        &server.base,
        "invalidfilter",
        "search/{{ .Keywords }}",
        "",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let net = Client::direct();
    let config = CardigannConfig::new("Fake", None);

    let outcome = search_defined(&net, &parsed, &config, "valid", &SearchOptions::default())
        .await
        .unwrap();
    assert_eq!(outcome.results.len(), 1);
    assert_eq!(outcome.results[0].title, "Valid Release 1080p");

    let interactive = search_defined(
        &net,
        &parsed,
        &config,
        "valid",
        &SearchOptions {
            interactive: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(interactive.results.len(), 3);
}

/// An indexer whose releases are all dropped says so once, not on every
/// search, and again only after it returned something in between.
#[tokio::test]
async fn a_search_that_drops_everything_warns_once_until_it_recovers() {
    let unmapped = INVALID_ROWS_PAGE.replace(r#"<td class="cat">10</td>"#, "<td>none</td>");
    let page = Arc::new(Mutex::new(unmapped.clone()));
    let answer = page.clone();
    let server = FakeServer::start(FakeServer::handler(move |_| {
        common::xml_response(200, answer.lock().unwrap().clone())
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "warnonce", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let net = Client::direct();
    let config = CardigannConfig::new("Warn Once", None);
    let search = async || {
        let (found, log) = common::capture_logs(search_defined(
            &net,
            &parsed,
            &config,
            "valid",
            &SearchOptions::default(),
        ))
        .await;
        let warnings = log
            .lines()
            .filter(|line| line.contains("WARN") && line.contains("Warn Once dropped"))
            .count();
        (found.unwrap().results.len(), warnings)
    };

    assert_eq!(search().await, (0, 1));
    assert_eq!(search().await, (0, 0));
    INVALID_ROWS_PAGE.clone_into(&mut page.lock().unwrap());
    assert_eq!(search().await, (1, 0), "a partial drop is no warning");
    *page.lock().unwrap() = unmapped;
    assert_eq!(search().await, (0, 1));

    // Another definition with the same name has its own state.
    let mut twin = parsed.clone();
    twin.id = "warntwin".to_owned();
    let (_, log) = common::capture_logs(search_defined(
        &net,
        &twin,
        &config,
        "valid",
        &SearchOptions::default(),
    ))
    .await;
    assert!(log.contains("WARN") && log.contains("Warn Once dropped all"));
}

#[tokio::test]
async fn cardigann_search_applies_seed_size_and_limit_filters() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "filters", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let net = Client::direct();
    let config = CardigannConfig::new("Fake", None);

    let by_seeders = search_defined(
        &net,
        &parsed,
        &config,
        "matrix",
        &SearchOptions {
            min_seeders: Some(10),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_seeders.results.len(), 1);
    assert_eq!(by_seeders.results[0].seeders, Some(42));

    let by_max_size = search_defined(
        &net,
        &parsed,
        &config,
        "matrix",
        &SearchOptions {
            max_size: Some(1_000_000_000),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_max_size.results.len(), 1);
    assert_eq!(by_max_size.results[0].size, 536_870_912);

    let by_min_size = search_defined(
        &net,
        &parsed,
        &config,
        "matrix",
        &SearchOptions {
            min_size: Some(1_000_000_000),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_min_size.results.len(), 1);
    assert_eq!(by_min_size.results[0].size, 1_610_612_736);

    let by_limit = search_defined(
        &net,
        &parsed,
        &config,
        "matrix",
        &SearchOptions {
            limit: Some(1),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(by_limit.results.len(), 1);
    assert_eq!(
        by_limit.results[0].title,
        "The Matrix 1999 1080p BluRay x264"
    );
}

#[tokio::test]
async fn cardigann_cloudflare_detection_is_status_specific_and_fingerprints_block_pages() {
    let net = Client::direct();
    let config = |name: &'static str| CardigannConfig::new(name, None);

    // A normal 200 result page mentioning Cloudflare in a footer still parses.
    let body = format!("{HTML_PAGE}<footer>Protected by Cloudflare (cf_clearance)</footer>");
    let server = FakeServer::start(FakeServer::handler(move |_| {
        common::xml_response(200, body.clone())
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "footer", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &net,
        &parsed,
        &config("footer"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);

    // A 200 interstitial challenge title is rejected.
    let server = FakeServer::start(FakeServer::handler(|_| {
        FakeServer::text(
            200,
            "<html><head><title>Just a moment...</title></head><body>checking</body></html>",
        )
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "challenge", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let error = search_defined(
        &net,
        &parsed,
        &config("challenge"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("Cloudflare protection detected"),
        "{error}"
    );

    // 200 text mentioning "just a moment" is not a title match.
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, format!("{HTML_PAGE}<p>just a moment...</p>"))
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "moment", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &net,
        &parsed,
        &config("moment"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);

    // 403 with a Cloudflare indicator is rejected.
    let server = FakeServer::start(FakeServer::handler(|_| {
        FakeServer::text(403, "<html><body>cf_clearance required</body></html>")
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "forbidden", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let error = search_defined(
        &net,
        &parsed,
        &config("forbidden"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("Cloudflare protection detected"),
        "{error}"
    );

    // A 200 block/parked page with no matching rows is rejected.
    let server = FakeServer::start(FakeServer::handler(|_| {
        FakeServer::text(
            200,
            "<html><head><title>This website is blocked</title></head><body>ISP notice</body></html>",
        )
    }))
    .await;
    let yaml = cardigann_simple_yaml(&server.base, "blocked", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let error = search_defined(
        &net,
        &parsed,
        &config("blocked"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Blocked page: This website is blocked"),
        "{error}"
    );

    // A matching row selector means the block title alone is not enough.
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(
            200,
            HTML_PAGE.replace(
                "<html><body>",
                "<html><head><title>This website is blocked</title></head><body>",
            ),
        )
    }))
    .await;
    let yaml = cardigann_simple_yaml(
        &server.base,
        "blockedrows",
        "search/{{ .Keywords }}",
        "",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &net,
        &parsed,
        &config("blockedrows"),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
}

#[tokio::test]
async fn cardigann_default_user_agent_and_definition_override() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    let net = Client::direct();

    let yaml = cardigann_simple_yaml(&server.base, "ua_default", "search/{{ .Keywords }}", "", "");
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("ua_default", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        server
            .last_request()
            .headers
            .get("user-agent")
            .map(String::as_str),
        Some(DEFAULT_USER_AGENT)
    );

    let yaml = cardigann_simple_yaml(
        &server.base,
        "ua_override",
        "search/{{ .Keywords }}",
        "",
        "  headers:\n    User-Agent: [\"CustomUA/1.0\"]\n",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("ua_override", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        server
            .last_request()
            .headers
            .get("user-agent")
            .map(String::as_str),
        Some("CustomUA/1.0")
    );
}

#[tokio::test]
async fn cardigann_request_delay_throttles_requests() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    let yaml = cardigann_simple_yaml(
        &server.base,
        "throttled",
        "search/{{ .Keywords }}",
        "requestDelay: 0.2\n",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    assert_eq!(parsed.request_delay_ms, Some(200));
    let milliseconds = cardigann::parse_definition(&cardigann_simple_yaml(
        &server.base,
        "throttled_ms",
        "search/{{ .Keywords }}",
        "requestDelay: 250\n",
        "",
    ))
    .unwrap();
    assert_eq!(milliseconds.request_delay_ms, Some(250));

    let net = Client::direct();
    let config = CardigannConfig::new("throttled", None);
    search_defined(&net, &parsed, &config, "matrix", &SearchOptions::default())
        .await
        .unwrap();
    let started = std::time::Instant::now();
    search_defined(&net, &parsed, &config, "matrix", &SearchOptions::default())
        .await
        .unwrap();
    assert!(
        started.elapsed() >= Duration::from_millis(100),
        "second request should wait for requestDelay, took {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn cardigann_allow_empty_inputs_and_failed_render_are_omitted() {
    let server = FakeServer::start(FakeServer::handler(|_| {
        common::xml_response(200, HTML_PAGE)
    }))
    .await;
    let inputs = "    year: \"{{ .Query.Season }}\"\n    broken: \"{{ .Keywords\"\n";
    let yaml = cardigann_simple_yaml(
        &server.base,
        "empty_omitted",
        "search/{{ .Keywords }}",
        "",
        inputs,
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let net = Client::direct();
    search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("empty_omitted", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    let req = server.last_request();
    assert_eq!(req.query_value("q"), Some("matrix"));
    assert_eq!(req.query_value("year"), None);
    assert_eq!(req.query_value("broken"), None);

    let extra_search = format!("{inputs}  allowEmptyInputs: true\n");
    let yaml = cardigann_simple_yaml(
        &server.base,
        "empty_kept",
        "search/{{ .Keywords }}",
        "",
        &extra_search,
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("empty_kept", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    let req = server.last_request();
    assert_eq!(req.query_value("q"), Some("matrix"));
    assert_eq!(req.query_value("year"), Some(""));
    assert_eq!(req.query_value("broken"), None);
}

#[tokio::test]
async fn cardigann_follow_redirect_respects_definition_and_path_flags() {
    let server = FakeServer::start(FakeServer::handler(|req| {
        if req.path == "/final" {
            common::xml_response(200, HTML_PAGE)
        } else {
            (
                302,
                vec![("location".to_owned(), "/final".to_owned())],
                Vec::new(),
            )
        }
    }))
    .await;
    let net = Client::direct();

    let yaml = cardigann_simple_yaml(
        &server.base,
        "no_redirect",
        "search/{{ .Keywords }}",
        "followredirect: false\n",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let before = server.requests.lock().unwrap().len();
    let error = search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("no_redirect", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Redirected (HTTP 302) to /final"),
        "{error}"
    );
    assert_eq!(server.requests.lock().unwrap().len(), before + 1);

    let yaml = cardigann_simple_yaml(
        &server.base,
        "follow_default",
        "search/{{ .Keywords }}",
        "",
        "",
    );
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    let outcome = search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("follow_default", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);

    let path_redirect_yaml = |id: &str, follow: bool| {
        cardigann_simple_yaml(&server.base, id, "search/{{ .Keywords }}", "", "").replace(
            "      response:\n        type: html\n",
            &format!("      followredirect: {follow}\n      response:\n        type: html\n"),
        )
    };
    let parsed =
        cardigann::parse_definition(&path_redirect_yaml("path_no_redirect", false)).unwrap();
    let before = server.requests.lock().unwrap().len();
    assert!(
        search_defined(
            &net,
            &parsed,
            &CardigannConfig::new("path_no_redirect", None),
            "matrix",
            &SearchOptions::default(),
        )
        .await
        .is_err()
    );
    assert_eq!(server.requests.lock().unwrap().len(), before + 1);

    let parsed =
        cardigann::parse_definition(&path_redirect_yaml("path_follow_override", true)).unwrap();
    let outcome = search_defined(
        &net,
        &parsed,
        &CardigannConfig::new("path_follow_override", None),
        "matrix",
        &SearchOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.results.len(), 2);
}

#[test]
fn cardigann_query_id_aliases_resolve() {
    let parsed = cardigann::parse_definition(&cardigann_simple_yaml(
        "http://example.test",
        "aliases",
        "search/{{ .Keywords }}",
        "",
        "",
    ))
    .unwrap();
    let ctx = cardigann::build_context(
        &parsed,
        "Query",
        &json!({}),
        Some(2),
        Some(3),
        Some("tt1234567"),
        Some(42),
        Some(99),
        &[],
        None,
    );
    assert_eq!(render("{{ .Query.IMDB }}", &ctx), "tt1234567");
    assert_eq!(render("{{ .Query.IMDBIDShort }}", &ctx), "1234567");
    assert_eq!(render("{{ .Query.TMDB }}", &ctx), "42");
    assert_eq!(render("{{ .Query.TMDBID }}", &ctx), "42");
    assert_eq!(render("{{ .Query.TVDB }}", &ctx), "99");
    assert_eq!(render("{{ .Query.TVDBID }}", &ctx), "99");
    assert_eq!(render("{{ .Query.Season }}", &ctx), "2");
    assert_eq!(render("{{ .Query.Episode }}", &ctx), "3");
    assert_eq!(render("{{ .Query.Series }}", &ctx), "Query");
}
