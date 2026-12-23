//! Prowlarr adapter (`Mydia.Indexers.Adapter.Prowlarr`).

use chrono::{DateTime, Utc};
use mydia_net::{Client, RawRequest};
use serde_json::Value;

use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, SearchCapabilities,
    SearchMode, SearchOptions,
};
use crate::error::IndexerError;
use crate::model::{PausedIndexer, ProwlarrIndexer, SearchResult, TrackerTerms};

const PUBLIC_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://tracker.dler.org:6969/announce",
    "udp://tracker.qu.ax:6969/announce",
    "udp://open.demonoid.ch:6969/announce",
];

pub fn build_url(config: &AdapterConfig, path: &str) -> String {
    config.url(path)
}

fn request(config: &AdapterConfig, path: &str) -> RawRequest {
    let mut req = RawRequest::get(build_url(config, path), config.connect_timeout())
        .header("Accept", "application/json");
    if let Some(key) = config.api_key.as_deref() {
        req = req.header("X-Api-Key", key);
    }
    req
}

pub async fn test_connection(
    net: &Client,
    config: &AdapterConfig,
) -> Result<ConnectionInfo, IndexerError> {
    let reply = net
        .raw(request(config, "/api/v1/system/status"))
        .await
        .map_err(map_net_error)?;
    match reply.status {
        200 => {
            let Some(body) = reply.json() else {
                return Err(IndexerError::ConnectionFailed(
                    "Unexpected response, check that the URL points at Prowlarr".to_owned(),
                ));
            };
            if !body.is_object() {
                return Err(IndexerError::ConnectionFailed(
                    "Unexpected response, check that the URL points at Prowlarr".to_owned(),
                ));
            }
            Ok(ConnectionInfo {
                name: "Prowlarr".to_owned(),
                version: body
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                app_name: body
                    .get("appName")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                r#type: None,
                language: None,
                indexer_id: None,
            })
        }
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

pub fn get_capabilities(
    _net: &Client,
    _config: &AdapterConfig,
) -> Result<Capabilities, IndexerError> {
    let categories = [
        (2000, "Movies"),
        (2010, "Movies/Foreign"),
        (2020, "Movies/Other"),
        (2030, "Movies/SD"),
        (2040, "Movies/HD"),
        (2045, "Movies/UHD"),
        (2050, "Movies/BluRay"),
        (2060, "Movies/3D"),
        (5000, "TV"),
        (5020, "TV/Foreign"),
        (5030, "TV/SD"),
        (5040, "TV/HD"),
        (5045, "TV/UHD"),
        (5050, "TV/Other"),
        (5060, "TV/Sport"),
        (5070, "TV/Anime"),
        (5080, "TV/Documentary"),
        (8000, "Other"),
        (8010, "Other/Misc"),
    ];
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
                supported_params: vec!["q".to_owned(), "imdbid".to_owned(), "tmdbid".to_owned()],
            },
        },
        categories: categories
            .into_iter()
            .map(|(id, name)| CapabilitiesCategory {
                id,
                name: name.to_owned(),
            })
            .collect(),
    })
}

pub async fn search(
    net: &Client,
    config: &AdapterConfig,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchResult>, IndexerError> {
    let mut req = RawRequest::get(build_url(config, "/api/v1/search"), config.search_timeout())
        .header("Accept", "application/json");
    if let Some(key) = config.api_key.as_deref() {
        req = req.header("X-Api-Key", key);
    }
    req = req
        .query("query", query)
        .query("limit", opts.limit.unwrap_or(100).to_string());
    let indexer_ids: Vec<i64> = config
        .indexer_ids
        .iter()
        .filter_map(|raw| raw.trim().parse::<i64>().ok())
        .collect();
    for id in indexer_ids {
        req = req.query("indexerIds", id.to_string());
    }
    let categories = if opts.categories.is_empty() {
        &config.categories
    } else {
        &opts.categories
    };
    for category in categories {
        req = req.query("categories", category.to_string());
    }
    let reply = net.raw(req).await.map_err(map_net_error)?;
    match reply.status {
        200 => {
            let body = reply.json().ok_or_else(|| {
                IndexerError::ParseError("Invalid response format - expected array".to_owned())
            })?;
            let items = body.as_array().ok_or_else(|| {
                IndexerError::ParseError("Invalid response format - expected array".to_owned())
            })?;
            let privacy = if items.is_empty() {
                std::collections::HashMap::new()
            } else {
                privacy_by_indexer_id(net, config).await
            };
            Ok(items
                .iter()
                .filter_map(|item| parse_result_item(item, &config.name, &privacy))
                .collect())
        }
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed".to_owned(),
        )),
        429 => Err(IndexerError::rate_limited(
            "Rate limit exceeded",
            None,
            None,
            None,
        )),
        status => {
            let message = reply
                .json()
                .and_then(|body| extract_error_message(&body))
                .unwrap_or_else(|| format!("HTTP {status}"));
            Err(IndexerError::search_failed_status(message, status))
        }
    }
}

fn extract_error_message(body: &Value) -> Option<String> {
    body.get("message")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(body.to_string()))
}

async fn privacy_by_indexer_id(
    net: &Client,
    config: &AdapterConfig,
) -> std::collections::HashMap<i64, bool> {
    let mut req = RawRequest::get(
        build_url(config, "/api/v1/indexer"),
        config.connect_timeout(),
    )
    .header("Accept", "application/json");
    if let Some(key) = config.api_key.as_deref() {
        req = req.header("X-Api-Key", key);
    }
    let Ok(reply) = net.raw(req).await else {
        return std::collections::HashMap::new();
    };
    if reply.status != 200 {
        return std::collections::HashMap::new();
    }
    let Some(body) = reply.json() else {
        return std::collections::HashMap::new();
    };
    let Some(items) = body.as_array() else {
        return std::collections::HashMap::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_i64()?;
            let privacy = item.get("privacy")?.as_str()?;
            matches!(privacy, "public" | "private" | "semiPrivate")
                .then_some((id, privacy != "public"))
        })
        .collect()
}

/// The declared protocol, else the one the item's links imply.
fn download_protocol(item: &Value) -> Option<&'static str> {
    match item
        .get("downloadProtocol")
        .or_else(|| item.get("protocol"))
        .and_then(Value::as_str)
    {
        Some("torrent") => Some("torrent"),
        Some("usenet") => Some("nzb"),
        _ => {
            if item
                .get("magnetUrl")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty())
            {
                Some("torrent")
            } else if item
                .get("downloadUrl")
                .and_then(Value::as_str)
                .is_some_and(|v| v.contains(".nzb"))
            {
                Some("nzb")
            } else {
                None
            }
        }
    }
}

fn parse_result_item(
    item: &Value,
    indexer_name: &str,
    privacy: &std::collections::HashMap<i64, bool>,
) -> Option<SearchResult> {
    let title = item.get("title")?.as_str()?.to_owned();
    let size = item.get("size").and_then(Value::as_i64).unwrap_or(0);
    let info_hash = item.get("infoHash").and_then(Value::as_str);
    let download_url = item
        .get("magnetUrl")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| info_hash.and_then(|hash| build_magnet(Some(hash), Some(&title))))
        .or_else(|| {
            item.get("downloadUrl")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            item.get("link")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let details = item
        .get("infoUrl")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or_else(|| details_guid(item));
    let indexer = item
        .get("indexer")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or(indexer_name)
        .to_owned();
    let category = item
        .get("categoryId")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok());
    let published_at = item
        .get("publishDate")
        .and_then(Value::as_str)
        .and_then(parse_datetime);
    let protocol = download_protocol(item);
    let (seeders, leechers, nzb_grabs) = match protocol {
        Some("nzb") => (None, None, parse_int_value(item.get("grabs"))),
        _ => (
            Some(item.get("seeders").and_then(Value::as_i64).unwrap_or(0)),
            Some(
                item.get("leechers")
                    .and_then(Value::as_i64)
                    .or_else(|| item.get("peers").and_then(Value::as_i64))
                    .unwrap_or(0),
            ),
            None,
        ),
    };
    let tmdb_id = extract_id(item, "tmdbId")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok());
    let tvdb_id = extract_id(item, "tvdbId")
        .and_then(|v| v.as_i64())
        .and_then(|v| i32::try_from(v).ok());
    let imdb_id = extract_imdb_id(item);
    let guid = item
        .get("guid")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .or_else(|| item.get("infoUrl").and_then(Value::as_str))
        .map(str::to_owned);
    let mut result = SearchResult::new(
        title.clone(),
        size,
        seeders,
        leechers,
        download_url,
        indexer,
    );
    result.info_url = details;
    result.category = category;
    result.published_at = published_at;
    result.quality = Some(mydia_quality::parse_release_quality(&title));
    result.tmdb_id = tmdb_id;
    result.tvdb_id = tvdb_id;
    result.imdb_id = imdb_id;
    result.download_protocol = protocol.map(str::to_owned);
    result.usenet_date = (protocol == Some("nzb")).then_some(published_at).flatten();
    result.nzb_completion = (protocol == Some("nzb"))
        .then(|| item.get("completion").and_then(parse_completion_value))
        .flatten();
    result.nzb_grabs = nzb_grabs;
    result.guid = guid;
    result.terms = terms(item, privacy);
    Some(result)
}

fn details_guid(item: &Value) -> Option<String> {
    let guid = item
        .get("guid")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())?;
    let direct: Vec<&str> = ["magnetUrl", "downloadUrl"]
        .into_iter()
        .filter_map(|key| item.get(key).and_then(Value::as_str))
        .filter(|v| !v.is_empty())
        .collect();
    let download_urls = if direct.is_empty() {
        item.get("link")
            .and_then(Value::as_str)
            .into_iter()
            .collect::<Vec<_>>()
    } else {
        direct
    };
    (!download_urls.contains(&guid)).then(|| guid.to_owned())
}

fn extract_id(item: &Value, key: &str) -> Option<Value> {
    if let Some(v) = item.get(key)
        && v.as_i64().is_some_and(|n| n > 0)
    {
        return Some(v.clone());
    }
    if let Some(v) = item.get("indexerFlags").and_then(|v| v.get(key))
        && v.as_i64().is_some_and(|n| n > 0)
    {
        return Some(v.clone());
    }
    find_custom_field(item, key)
}

fn extract_imdb_id(item: &Value) -> Option<String> {
    let raw = item
        .get("imdbId")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .or_else(|| {
            item.get("indexerFlags")
                .and_then(|v| v.get("imdbId"))
                .and_then(Value::as_str)
        })
        .map(str::to_owned)
        .or_else(|| {
            find_custom_field(item, "imdbId").and_then(|v| v.as_str().map(str::to_owned))
        })?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("tt") {
        Some(trimmed.to_owned())
    } else if trimmed.chars().all(|c| c.is_ascii_digit()) {
        Some(format!("tt{trimmed}"))
    } else {
        Some(trimmed.to_owned())
    }
}

fn find_custom_field(item: &Value, name: &str) -> Option<Value> {
    item.get("customFields")?
        .as_array()?
        .iter()
        .find(|field| field.get("name").and_then(Value::as_str) == Some(name))?
        .get("value")
        .cloned()
}

fn parse_int_value(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn parse_completion_value(value: &Value) -> Option<f64> {
    let n = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if n > 1.0 {
        Some((n / 100.0 * 10_000.0).round() / 10_000.0)
    } else if n >= 0.0 {
        Some((n * 10_000.0).round() / 10_000.0)
    } else {
        None
    }
}

fn parse_datetime(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn terms(item: &Value, privacy: &std::collections::HashMap<i64, bool>) -> Option<TrackerTerms> {
    let flags: Vec<String> = item
        .get("indexerFlags")
        .and_then(Value::as_array)
        .map(|flags| {
            flags
                .iter()
                .filter_map(|flag| {
                    flag.as_str().map(str::to_lowercase).or_else(|| {
                        flag.get("name")
                            .and_then(Value::as_str)
                            .map(str::to_lowercase)
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let parse_float = |value: Option<&Value>| -> Option<f64> {
        match value? {
            Value::Number(n) => n.as_f64().filter(|v| *v >= 0.0),
            Value::String(s) => crate::model::parse_float(s),
            _ => None,
        }
    };
    let parse_seconds = |value: Option<&Value>| -> Option<i64> {
        match value? {
            Value::Number(n) => n.as_f64().filter(|v| *v >= 0.0).map(|v| v as i64),
            Value::String(s) => crate::model::parse_seconds(s),
            _ => None,
        }
    };
    let download_factor = parse_float(item.get("downloadVolumeFactor")).or_else(|| {
        if flags
            .iter()
            .any(|f| f == "freeleech" || f == "neutralleech")
        {
            Some(0.0)
        } else if flags.iter().any(|f| f == "halfleech") {
            Some(0.5)
        } else {
            None
        }
    });
    let upload_factor = parse_float(item.get("uploadVolumeFactor")).or_else(|| {
        if flags.iter().any(|f| f == "neutralleech") {
            Some(0.0)
        } else if flags.iter().any(|f| f == "doubleupload") {
            Some(2.0)
        } else {
            None
        }
    });
    let private = item
        .get("indexerId")
        .and_then(Value::as_i64)
        .and_then(|id| privacy.get(&id).copied());
    TrackerTerms {
        private,
        minimum_ratio: parse_float(item.get("minimumRatio")),
        minimum_seed_time: parse_seconds(item.get("minimumSeedTime")),
        download_volume_factor: download_factor,
        upload_volume_factor: upload_factor,
    }
    .nil_if_empty()
}

pub async fn list_indexers(
    net: &Client,
    config: &AdapterConfig,
) -> Result<Vec<ProwlarrIndexer>, IndexerError> {
    let reply = net
        .raw(request(config, "/api/v1/indexer"))
        .await
        .map_err(map_net_error)?;
    match reply.status {
        200 => {
            let body = reply
                .json()
                .and_then(|v| v.as_array().cloned())
                .ok_or_else(|| {
                    IndexerError::ParseError("Unexpected response from Prowlarr".to_owned())
                })?;
            let mut out: Vec<ProwlarrIndexer> = body
                .iter()
                .filter_map(|item| {
                    Some(ProwlarrIndexer {
                        id: item.get("id")?.as_i64()?,
                        name: item.get("name")?.as_str()?.to_owned(),
                        enabled: item.get("enable").and_then(Value::as_bool).unwrap_or(false),
                        protocol: item
                            .get("protocol")
                            .and_then(Value::as_str)
                            .unwrap_or("torrent")
                            .to_owned(),
                    })
                })
                .collect();
            out.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(out)
        }
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

pub async fn list_paused_indexers(
    net: &Client,
    config: &AdapterConfig,
) -> Result<Vec<PausedIndexer>, IndexerError> {
    let now = Utc::now();
    let statuses = get_json_list(net, config, "/api/v1/indexerstatus").await?;
    let paused: std::collections::HashMap<i64, DateTime<Utc>> = statuses
        .iter()
        .filter_map(|item| {
            let id = item.get("indexerId")?.as_i64()?;
            let till = parse_utc(item.get("disabledTill")?.as_str()?)?;
            (till > now).then_some((id, till))
        })
        .collect();
    if paused.is_empty() {
        return Ok(Vec::new());
    }
    let indexers = get_json_list(net, config, "/api/v1/indexer").await?;
    let scope: Vec<i64> = config
        .indexer_ids
        .iter()
        .filter_map(|raw| raw.trim().parse::<i64>().ok())
        .collect();
    let mut out: Vec<PausedIndexer> = indexers
        .iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_i64()?;
            let enabled = item.get("enable").and_then(Value::as_bool).unwrap_or(false);
            if !enabled || !paused.contains_key(&id) {
                return None;
            }
            if !scope.is_empty() && !scope.contains(&id) {
                return None;
            }
            Some(PausedIndexer {
                id,
                name: item.get("name")?.as_str()?.to_owned(),
                disabled_till: *paused.get(&id)?,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `Adapter.Prowlarr.retest_indexer/2`: fetches the indexer resource and asks
/// Prowlarr to test it, exactly as its own Test button does
/// (`POST /api/v1/indexer/test?forceTest=true`).
pub async fn retest_indexer(
    net: &Client,
    config: &AdapterConfig,
    prowlarr_id: i64,
) -> Result<(), IndexerError> {
    let resource = fetch_indexer_resource(net, config, prowlarr_id).await?;
    let mut req = RawRequest::post_json(
        build_url(config, "/api/v1/indexer/test"),
        resource,
        config.search_timeout(),
    )
    .query("forceTest", "true")
    .header("Accept", "application/json");
    if let Some(key) = config.api_key.as_deref() {
        req = req.header("X-Api-Key", key);
    }
    let reply = net.raw(req).await.map_err(map_retest_net_error)?;
    match reply.status {
        200..=299 => Ok(()),
        400 => {
            let message = if let Some(body) = reply.json() {
                validation_message(&body)
            } else {
                let raw = String::from_utf8_lossy(&reply.body).into_owned();
                if raw.is_empty() {
                    "HTTP 400".to_owned()
                } else {
                    raw
                }
            };
            Err(IndexerError::search_failed(message))
        }
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

async fn fetch_indexer_resource(
    net: &Client,
    config: &AdapterConfig,
    prowlarr_id: i64,
) -> Result<Value, IndexerError> {
    let reply = net
        .raw(request(config, &format!("/api/v1/indexer/{prowlarr_id}")))
        .await
        .map_err(map_retest_net_error)?;
    match reply.status {
        200 => match reply.json() {
            Some(resource) if resource.is_object() => Ok(resource),
            _ => Err(IndexerError::ConnectionFailed("HTTP 200".to_owned())),
        },
        404 => Err(IndexerError::NotFound(
            "Indexer not found in Prowlarr".to_owned(),
        )),
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

/// A failed test answers 400 with a list of validation failures; surface the
/// first `errorMessage` like Elixir's `validation_message/1`.
fn validation_message(body: &Value) -> String {
    if let Some(items) = body.as_array()
        && let Some(message) = items
            .first()
            .and_then(|item| item.get("errorMessage"))
            .and_then(Value::as_str)
    {
        return message.to_owned();
    }
    extract_error_message(body).unwrap_or_else(|| body.to_string())
}

async fn get_json_list(
    net: &Client,
    config: &AdapterConfig,
    path: &str,
) -> Result<Vec<Value>, IndexerError> {
    let reply = net
        .raw(request(config, path))
        .await
        .map_err(map_net_error)?;
    match reply.status {
        200 => reply
            .json()
            .and_then(|v| v.as_array().cloned())
            .ok_or_else(|| {
                IndexerError::ParseError(format!("Unexpected response from Prowlarr at {path}"))
            }),
        401 => Err(IndexerError::ConnectionFailed(
            "Authentication failed - invalid API key".to_owned(),
        )),
        status => Err(IndexerError::ConnectionFailed(format!("HTTP {status}"))),
    }
}

fn parse_utc(value: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|d| d.with_timezone(&Utc))
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|n| DateTime::from_naive_utc_and_offset(n, Utc))
        })
}

pub fn build_magnet(info_hash: Option<&str>, title: Option<&str>) -> Option<String> {
    let hash = info_hash?.trim().to_lowercase();
    if hash.len() != 40 && hash.len() != 64 {
        return None;
    }
    if !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let title = title.unwrap_or("Unknown");
    let encoded = url::form_urlencoded::byte_serialize(title.as_bytes()).collect::<String>();
    let mut magnet = format!("magnet:?xt=urn:btih:{hash}&dn={encoded}");
    for tracker in PUBLIC_TRACKERS {
        let encoded = url::form_urlencoded::byte_serialize(tracker.as_bytes()).collect::<String>();
        magnet.push_str("&tr=");
        magnet.push_str(&encoded);
    }
    Some(magnet)
}

fn map_net_error(error: mydia_net::NetError) -> IndexerError {
    let text = error.to_string();
    if text.contains("timed out") || text.contains("timeout") {
        IndexerError::ConnectionFailed("Request timeout".to_owned())
    } else {
        IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
    }
}

fn map_retest_net_error(error: mydia_net::NetError) -> IndexerError {
    let text = error.to_string();
    if text.contains("timed out") || text.contains("timeout") {
        IndexerError::ConnectionFailed("Request timeout".to_owned())
    } else {
        IndexerError::ConnectionFailed(format!("Request failed: {text}"))
    }
}
