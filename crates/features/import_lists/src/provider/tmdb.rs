//! TMDB import list provider (`Mydia.ImportLists.Provider.TMDB`), fetching
//! curated lists and user lists through the metadata relay.

use std::time::Duration;

use mydia_config::Config;
use mydia_net::{Client, NetError, RawReply, RawRequest};
use serde_json::Value;

use crate::domain::{config_list_url, extract_tmdb_list_id};
use crate::provider::ProviderItem;
use crate::settings::relay_url;

const SUPPORTED_TYPES: &[&str] = &[
    "tmdb_trending",
    "tmdb_popular",
    "tmdb_upcoming",
    "tmdb_now_playing",
    "tmdb_on_the_air",
    "tmdb_airing_today",
    "tmdb_list",
];

const MAX_PAGES: u32 = 5;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const MAX_TRANSIENT_RETRIES: u32 = 3;

fn transient_status(status: u16) -> bool {
    matches!(status, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

/// Elixir's `Req` client (`retry: :transient, max_retries: 3`): retries
/// transient 5xx/408/429 answers and network failures with exponential backoff.
async fn raw_with_retry(net: &Client, req: &RawRequest) -> Result<RawReply, NetError> {
    let mut attempt: u32 = 0;
    loop {
        let result = net.raw(req.clone()).await;
        let retry = match &result {
            Ok(reply) => transient_status(reply.status),
            Err(NetError::Request(_)) => true,
            Err(_) => false,
        };
        if !retry || attempt >= MAX_TRANSIENT_RETRIES {
            return result;
        }
        tokio::time::sleep(Duration::from_millis(100 * (1u64 << attempt))).await;
        attempt += 1;
    }
}

/// Returns true if the TMDB provider handles `list_type`.
pub fn supports(list_type: &str) -> bool {
    SUPPORTED_TYPES.contains(&list_type)
}

/// Maps `(list_type, media_type)` to its metadata-relay endpoint path.
pub fn build_endpoint(list_type: &str, media_type: &str) -> Result<&'static str, String> {
    match (list_type, media_type) {
        ("tmdb_trending", "movie") => Ok("/tmdb/movies/trending"),
        ("tmdb_trending", "tv_show") => Ok("/tmdb/tv/trending"),
        ("tmdb_popular", "movie") => Ok("/tmdb/movies/popular"),
        ("tmdb_popular", "tv_show") => Ok("/tmdb/tv/popular"),
        ("tmdb_upcoming", "movie") => Ok("/tmdb/movies/upcoming"),
        ("tmdb_now_playing", "movie") => Ok("/tmdb/movies/now_playing"),
        ("tmdb_on_the_air", "tv_show") => Ok("/tmdb/tv/on_the_air"),
        ("tmdb_airing_today", "tv_show") => Ok("/tmdb/tv/airing_today"),
        _ => Err(format!(
            "Invalid TMDB list type/media_type combination: {list_type:?} does not support media_type {media_type:?}"
        )),
    }
}

/// Fetches items from TMDB via the configured metadata relay.
pub async fn fetch_items(
    net: &Client,
    config: &Config,
    list_type: &str,
    media_type: &str,
    list_config: Option<&Value>,
) -> Result<Vec<ProviderItem>, String> {
    let base = relay_url(config);
    if list_type == "tmdb_list" {
        let Some(raw_url) = config_list_url(list_config) else {
            return Err("No list ID configured".to_owned());
        };
        let Some(list_id) = extract_tmdb_list_id(&raw_url) else {
            return Err("No list ID configured".to_owned());
        };
        return fetch_user_list(net, &base, &list_id, media_type).await;
    }

    let endpoint = build_endpoint(list_type, media_type)?;
    let results = fetch_paginated(net, &base, endpoint, "results", false, None).await?;
    Ok(results
        .iter()
        .filter_map(|entry| parse_result(entry, media_type))
        .collect())
}

async fn fetch_user_list(
    net: &Client,
    base: &str,
    list_id: &str,
    media_type: &str,
) -> Result<Vec<ProviderItem>, String> {
    let endpoint = format!("/tmdb/list/{list_id}");
    let items = fetch_paginated(net, base, &endpoint, "items", true, Some(list_id)).await?;
    Ok(items
        .iter()
        .filter(|entry| matches_media_type(entry, media_type))
        .filter_map(|entry| parse_result(entry, media_type))
        .collect())
}

fn matches_media_type(entry: &Value, expected: &str) -> bool {
    match entry.get("media_type") {
        None | Some(Value::Null) => true,
        Some(Value::String(mt)) => matches!(
            (mt.as_str(), expected),
            ("movie", "movie") | ("tv", "tv_show")
        ),
        _ => false,
    }
}

async fn fetch_paginated(
    net: &Client,
    base: &str,
    endpoint: &str,
    results_key: &str,
    require_metadata: bool,
    not_found_list_id: Option<&str>,
) -> Result<Vec<Value>, String> {
    let mut acc: Vec<Value> = Vec::new();
    let mut prev_count: Option<usize> = None;

    for page in 1..=MAX_PAGES {
        let url = format!("{base}{endpoint}");
        let req = RawRequest::get(url, REQUEST_TIMEOUT)
            .header("accept", "application/json")
            .query("language", "en-US")
            .query("page", page.to_string());

        let reply = match raw_with_retry(net, &req).await {
            Ok(reply) => reply,
            Err(err) => {
                if page == 1 {
                    return Err(format!("Request failed: {err}"));
                }
                tracing::warn!(
                    page,
                    error = %err,
                    "TMDB pagination request failed; returning items gathered so far"
                );
                return Ok(acc);
            }
        };

        if reply.status != 200 {
            let reason = if reply.status == 404
                && let Some(id) = not_found_list_id
            {
                format!("TMDB list not found (ID: {id})")
            } else {
                let snippet = String::from_utf8_lossy(&reply.body);
                format!("API returned status {}: {snippet}", reply.status)
            };
            if page == 1 {
                return Err(reason);
            }
            tracing::warn!(
                page,
                reason = %reason,
                "TMDB pagination request failed; returning items gathered so far"
            );
            return Ok(acc);
        }

        let Some(body) = reply.json() else {
            tracing::warn!(endpoint, "Unexpected TMDB response format (non-JSON body)");
            return Ok(acc);
        };

        let Some(items) = body.get(results_key).and_then(Value::as_array) else {
            tracing::warn!(endpoint, "Unexpected TMDB response format");
            return Ok(acc);
        };

        if items.is_empty() {
            return Ok(acc);
        }

        let count = items.len();
        acc.extend(items.iter().cloned());

        if let Some(prev) = prev_count
            && count < prev
        {
            return Ok(acc);
        }

        let total_pages = body
            .get("total_pages")
            .and_then(Value::as_u64)
            .and_then(|tp| u32::try_from(tp).ok());

        if let Some(tp) = total_pages
            && page >= tp
        {
            return Ok(acc);
        }

        if total_pages.is_none() && require_metadata {
            return Ok(acc);
        }

        prev_count = Some(count);
    }

    Ok(acc)
}

fn parse_result(entry: &Value, media_type: &str) -> Option<ProviderItem> {
    let tmdb_id = entry
        .get("id")
        .and_then(Value::as_i64)
        .and_then(|n| i32::try_from(n).ok())?;
    let title = entry
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| entry.get("name").and_then(Value::as_str))
        .unwrap_or("Unknown")
        .to_owned();
    let year = extract_year(entry);
    let poster_path = entry
        .get("poster_path")
        .and_then(Value::as_str)
        .map(str::to_owned);

    Some(ProviderItem {
        tmdb_id,
        title,
        year,
        poster_path,
        media_type: media_type.to_owned(),
    })
}

fn extract_year(entry: &Value) -> Option<i32> {
    for key in ["release_date", "first_air_date"] {
        if let Some(date) = entry.get(key).and_then(Value::as_str)
            && date.len() >= 4
            && let Ok(year) = date[..4].parse::<i32>()
        {
            return Some(year);
        }
    }
    None
}
