//! Jackett Torznab adapter (`Mydia.Indexers.Adapter.Jackett`).

use mydia_net::{Client, RawRequest};

use super::newznab::retry_after_ms;
use super::xml::{
    RssItem, normalize_imdb_id, parse_caps, parse_i32, parse_i64, parse_items, parse_rss_datetime,
};
use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, SearchCapabilities,
    SearchMode, SearchOptions,
};
use crate::error::IndexerError;
use crate::model::{SearchResult, TrackerTerms};

const TORZNAB_PATH: &str = "/api/v2.0/indexers/all/results/torznab/api";

fn endpoint(config: &AdapterConfig) -> String {
    config.url(TORZNAB_PATH)
}

pub async fn test_connection(
    net: &Client,
    config: &AdapterConfig,
) -> Result<ConnectionInfo, IndexerError> {
    let mut req = RawRequest::get(endpoint(config), config.connect_timeout());
    if let Some(key) = config.api_key.as_deref() {
        req = req.query("apikey", key);
    }
    req = req.query("t", "caps");
    let reply = net.raw(req).await.map_err(map_net_error)?;
    match reply.status {
        200 => {
            let body = String::from_utf8_lossy(&reply.body);
            let (name, version, _) = parse_caps(&body, "Jackett");
            Ok(ConnectionInfo {
                name: if name == "Jackett" || !name.is_empty() {
                    name
                } else {
                    "Jackett".to_owned()
                },
                version,
                app_name: Some("Jackett".to_owned()),
                r#type: None,
                language: None,
                indexer_id: None,
            })
        }
        403 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

pub async fn get_capabilities(
    net: &Client,
    config: &AdapterConfig,
) -> Result<Capabilities, IndexerError> {
    let _ = test_connection(net, config).await?;
    let mut req = RawRequest::get(endpoint(config), config.connect_timeout());
    if let Some(key) = config.api_key.as_deref() {
        req = req.query("apikey", key);
    }
    req = req.query("t", "caps");
    let reply = net.raw(req).await.map_err(map_net_error)?;
    if reply.status != 200 {
        return Err(IndexerError::ConnectionFailed(format!(
            "HTTP {}",
            reply.status
        )));
    }
    let body = String::from_utf8_lossy(&reply.body);
    let (_, _, categories) = parse_caps(&body, "Jackett");
    Ok(Capabilities {
        searching: SearchCapabilities {
            search: SearchMode {
                available: true,
                supported_params: vec!["q".to_owned()],
            },
            tv_search: SearchMode {
                available: true,
                supported_params: vec![
                    "q".to_owned(),
                    "season".to_owned(),
                    "ep".to_owned(),
                    "tvdbid".to_owned(),
                ],
            },
            movie_search: SearchMode {
                available: true,
                supported_params: vec!["q".to_owned(), "imdbid".to_owned()],
            },
        },
        categories: categories
            .into_iter()
            .map(|(id, name)| CapabilitiesCategory { id, name })
            .collect(),
    })
}

pub async fn search(
    net: &Client,
    config: &AdapterConfig,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchResult>, IndexerError> {
    let mut req = RawRequest::get(endpoint(config), config.search_timeout());
    if let Some(key) = config.api_key.as_deref() {
        req = req.query("apikey", key);
    }
    req = req
        .query("t", "search")
        .query("q", query)
        .query("limit", opts.limit.unwrap_or(100).to_string());
    let categories = if opts.categories.is_empty() {
        &config.categories
    } else {
        &opts.categories
    };
    if !categories.is_empty() {
        req = req.query(
            "cat",
            categories
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    let reply = net.raw(req).await.map_err(map_net_error)?;
    match reply.status {
        200 => {
            let body = String::from_utf8_lossy(&reply.body);
            parse_search_response(&body, &config.name)
        }
        403 => Err(IndexerError::ConnectionFailed(
            "Authentication failed".to_owned(),
        )),
        429 => Err(IndexerError::rate_limited(
            "Rate limit exceeded",
            retry_after_ms(reply.header("retry-after")),
            None,
            None,
        )),
        status => Err(IndexerError::search_failed_status(
            format!("HTTP {status}"),
            status,
        )),
    }
}

fn parse_search_response(
    body: &str,
    indexer_name: &str,
) -> Result<Vec<SearchResult>, IndexerError> {
    let items = parse_items(body)
        .map_err(|_| IndexerError::ParseError("Failed to parse search results XML".to_owned()))?;
    Ok(items
        .into_iter()
        .filter_map(|item| parse_result_item(item, indexer_name))
        .collect())
}

fn parse_result_item(item: RssItem, indexer_name: &str) -> Option<SearchResult> {
    let title = item.title.trim().to_owned();
    let size = if item.enclosure_length.is_empty() {
        0
    } else {
        parse_i64(&item.enclosure_length).unwrap_or(0)
    };
    let seeders = if item.attr("seeders").is_empty() {
        0
    } else {
        parse_i64(item.attr("seeders")).unwrap_or(0)
    };
    let leechers = if item.attr("peers").is_empty() {
        0
    } else {
        parse_i64(item.attr("peers")).unwrap_or(0)
    };
    let magnet = item.attr("magneturl");
    let download_url = if !magnet.is_empty() {
        magnet.to_owned()
    } else if !item.attr("downloadurl").is_empty() {
        item.attr("downloadurl").to_owned()
    } else if !item.enclosure_url.is_empty() {
        item.enclosure_url.clone()
    } else {
        item.link.clone()
    };
    if download_url.is_empty() {
        return None;
    }
    let info_url = details_url(&item);
    let indexer = if item.jackett_indexer.is_empty() {
        indexer_name.to_owned()
    } else {
        item.jackett_indexer.clone()
    };
    let category = (!item.attr("category").is_empty())
        .then(|| parse_i32(item.attr("category")))
        .flatten();
    let published_at = parse_rss_datetime(&item.pub_date);
    let tmdb_id = (!item.attr("tmdbid").is_empty())
        .then(|| parse_i32(item.attr("tmdbid")))
        .flatten();
    let tvdb_id = (!item.attr("tvdbid").is_empty())
        .then(|| parse_i32(item.attr("tvdbid")))
        .flatten();
    let imdb_id = normalize_imdb_id(item.attr("imdbid"));
    let guid = if !item.guid.is_empty() {
        Some(item.guid.clone())
    } else if !item.comments.is_empty() {
        Some(item.comments.clone())
    } else {
        None
    };
    let mut result = SearchResult::new(
        title.clone(),
        size,
        Some(seeders),
        Some(leechers),
        download_url,
        indexer,
    );
    result.info_url = info_url;
    result.category = category;
    result.published_at = published_at;
    result.quality = Some(mydia_quality::parse_release_quality(&title));
    result.tmdb_id = tmdb_id;
    result.tvdb_id = tvdb_id;
    result.imdb_id = imdb_id;
    result.guid = guid;
    result.terms = TrackerTerms::from_torznab(&item.attrs);
    Some(result)
}

fn details_url(item: &RssItem) -> Option<String> {
    if !item.comments.is_empty() {
        return Some(item.comments.clone());
    }
    if item.guid.is_empty() {
        return None;
    }
    let direct: Vec<&str> = [
        item.attr("magneturl"),
        item.attr("downloadurl"),
        item.enclosure_url.as_str(),
    ]
    .into_iter()
    .filter(|v| !v.is_empty())
    .collect();
    let download_urls: Vec<&str> = if direct.is_empty() {
        vec![item.link.as_str()]
    } else {
        direct
    };
    if download_urls.contains(&item.guid.as_str()) {
        None
    } else {
        Some(item.guid.clone())
    }
}

fn map_net_error(error: mydia_net::NetError) -> IndexerError {
    let text = error.to_string();
    if text.contains("timed out") || text.contains("timeout") {
        IndexerError::ConnectionFailed("Request timeout".to_owned())
    } else {
        IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
    }
}
