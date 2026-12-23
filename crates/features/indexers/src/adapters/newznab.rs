//! Newznab protocol adapter (`Mydia.Indexers.Adapter.Newznab`).

use std::collections::HashMap;

use mydia_net::{Client, RawRequest};

use super::xml::{
    RssItem, normalize_imdb_id, parse_caps, parse_completion, parse_i32, parse_i64, parse_items,
    parse_rss_datetime,
};
use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, SearchCapabilities,
    SearchMode, SearchOptions,
};
use crate::error::IndexerError;
use crate::model::{SearchResult, TrackerTerms};

fn endpoint(config: &AdapterConfig) -> String {
    let base = config.base_path.trim_end_matches('/');
    let api = format!("/{}", config.api_path.trim_start_matches('/'));
    format!("{}{}{}", config.base_url(), base, api)
}

pub async fn test_connection(
    net: &Client,
    config: &AdapterConfig,
) -> Result<ConnectionInfo, IndexerError> {
    let url = endpoint(config);
    let mut req = RawRequest::get(url, config.connect_timeout());
    if let Some(key) = config.api_key.as_deref() {
        req = req.query("apikey", key);
    }
    req = req.query("t", "caps");
    let reply = net.raw(req).await.map_err(map_net_error)?;
    match reply.status {
        200 => {
            let body = String::from_utf8_lossy(&reply.body);
            let (name, version, _) = parse_caps(&body, "Newznab");
            Ok(ConnectionInfo {
                name,
                version,
                app_name: Some("Newznab".to_owned()),
                r#type: None,
                language: None,
                indexer_id: None,
            })
        }
        401 => Err(IndexerError::AuthenticationFailed(
            "Invalid API key".to_owned(),
        )),
        403 => Err(IndexerError::AuthenticationFailed(
            "Access forbidden - check API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

pub async fn get_capabilities(
    net: &Client,
    config: &AdapterConfig,
) -> Result<Capabilities, IndexerError> {
    let _ = test_connection(net, config).await?;
    let url = endpoint(config);
    let mut req = RawRequest::get(url, config.connect_timeout());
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
    let (_, _, categories) = parse_caps(&body, "Newznab");
    if body.trim().is_empty() {
        return Err(IndexerError::ParseError(
            "Failed to parse capabilities XML".to_owned(),
        ));
    }
    Ok(capabilities(categories))
}

fn capabilities(categories: Vec<(i32, String)>) -> Capabilities {
    Capabilities {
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
                    "rid".to_owned(),
                ],
            },
            movie_search: SearchMode {
                available: true,
                supported_params: vec!["q".to_owned(), "imdbid".to_owned(), "tmdbid".to_owned()],
            },
        },
        categories: categories
            .into_iter()
            .map(|(id, name)| CapabilitiesCategory { id, name })
            .collect(),
    }
}

pub async fn search(
    net: &Client,
    config: &AdapterConfig,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchResult>, IndexerError> {
    let url = endpoint(config);
    let mut req = RawRequest::get(url, config.search_timeout());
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
        401 => Err(IndexerError::AuthenticationFailed(
            "Invalid API key".to_owned(),
        )),
        403 => Err(IndexerError::AuthenticationFailed(
            "Access forbidden".to_owned(),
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
    let size = if !item.attr("size").is_empty() {
        parse_i64(item.attr("size")).unwrap_or(0)
    } else if !item.enclosure_length.is_empty() {
        parse_i64(&item.enclosure_length).unwrap_or(0)
    } else {
        0
    };
    let download_url = if item.enclosure_url.is_empty() {
        item.link.clone()
    } else {
        item.enclosure_url.clone()
    };
    if download_url.is_empty() {
        return None;
    }
    let info_url = details_url(&item);
    let indexer = if item.attr("indexer").is_empty() {
        indexer_name.to_owned()
    } else {
        item.attr("indexer").to_owned()
    };
    let category = (!item.attr("category").is_empty())
        .then(|| parse_i32(item.attr("category")))
        .flatten();
    let published_at = parse_rss_datetime(&item.pub_date);
    let usenet_date = (!item.attr("usenetdate").is_empty())
        .then(|| parse_rss_datetime(item.attr("usenetdate")))
        .flatten();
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
    let mut result = SearchResult::new(title.clone(), size, None, None, download_url, indexer);
    result.info_url = info_url;
    result.category = category;
    result.published_at = published_at;
    result.quality = Some(mydia_quality::parse_release_quality(&title));
    result.tmdb_id = tmdb_id;
    result.tvdb_id = tvdb_id;
    result.imdb_id = imdb_id;
    result.download_protocol = Some("nzb".to_owned());
    result.usenet_date = usenet_date;
    result.nzb_completion = if item.attr("completion").is_empty() {
        None
    } else {
        parse_completion(item.attr("completion"))
    };
    result.nzb_grabs = if item.attr("grabs").is_empty() {
        None
    } else {
        parse_i64(item.attr("grabs"))
    };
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
    if item.enclosure_url.is_empty() && !item.link.is_empty() && item.guid == item.link {
        return None;
    }
    if !item.enclosure_url.is_empty() && item.guid == item.enclosure_url {
        return None;
    }
    Some(item.guid.clone())
}

pub fn retry_after_ms(header: Option<&str>) -> Option<u64> {
    let value = header?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.saturating_mul(1000));
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let delta = date.with_timezone(&chrono::Utc) - chrono::Utc::now();
    (delta.num_milliseconds() > 0).then_some(delta.num_milliseconds() as u64)
}

fn map_net_error(error: mydia_net::NetError) -> IndexerError {
    match error {
        mydia_net::NetError::ProxyUnavailable => {
            IndexerError::ConnectionFailed("the outbound proxy is unavailable".to_owned())
        }
        other => {
            let text = other.to_string();
            if text.contains("timed out") || text.contains("timeout") {
                IndexerError::Timeout("Request timeout".to_owned())
            } else {
                IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
            }
        }
    }
}

#[allow(dead_code, reason = "used by tests and shared with other adapters")]
fn attrs_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}
