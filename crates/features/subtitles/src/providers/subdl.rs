//! `Mydia.Subtitles.Provider.SubDL`: api.subdl.com with the operator's API
//! key. Downloads are ZIP archives, unwrapped here.

use std::time::Duration;

use mydia_net::RawRequest;
use serde_json::Value;

use super::archive;
use super::{FileId, ProviderCtx, ProviderError, SearchParams, SearchResult};
use crate::provider_configs::ProviderConfig;

const TIMEOUT: Duration = Duration::from_secs(10);

fn present(v: Option<&str>) -> Option<&str> {
    v.filter(|s| !s.is_empty())
}

/// `build_query/2`.
fn query(
    config: &ProviderConfig,
    params: &SearchParams,
    url: String,
) -> Result<RawRequest, ProviderError> {
    let languages = if params.languages.is_empty() {
        "en"
    } else {
        params.languages.as_str()
    };
    let languages: Vec<String> = languages
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.trim().to_uppercase())
        .collect();
    let mut req = RawRequest::get(url, TIMEOUT)
        .query("api_key", config.api_key.clone().unwrap_or_default())
        .query("languages", languages.join(","))
        .query("subs_per_page", "30");
    if let Some(tmdb) = params.tmdb_id {
        req = req.query("tmdb_id", tmdb.to_string());
    } else if let Some(imdb) = present(params.imdb_id.as_deref()) {
        let imdb = if imdb.starts_with("tt") {
            imdb.to_owned()
        } else {
            format!("tt{imdb}")
        };
        req = req.query("imdb_id", imdb);
    } else if let Some(q) = present(params.query.as_deref()) {
        req = req.query("film_name", q);
    } else {
        return Err(ProviderError::InsufficientSearchCriteria);
    }
    match params.media_type.as_deref() {
        Some("episode") => {
            req = req.query("type", "tv");
            if let Some(s) = params.season_number {
                req = req.query("season_number", s.to_string());
            }
            if let Some(e) = params.episode_number {
                req = req.query("episode_number", e.to_string());
            }
        }
        Some("movie") => req = req.query("type", "movie"),
        _ => {}
    }
    Ok(req)
}

fn language(value: Option<&str>) -> String {
    match value {
        None => "en".into(),
        Some(l) => l.chars().take(2).collect::<String>().to_lowercase(),
    }
}

fn result(subtitle: &Value) -> SearchResult {
    let s = |k: &str| subtitle.get(k).and_then(Value::as_str);
    let url = s("url").unwrap_or_default().to_owned();
    SearchResult {
        file_id: FileId::Text(url.clone()),
        language: language(s("language").or_else(|| s("lang"))),
        format: Some("srt".into()),
        subtitle_hash: url,
        file_name: s("release_name").or_else(|| s("name")).map(str::to_owned),
        rating: None,
        download_count: None,
        hearing_impaired: subtitle.get("hi").and_then(Value::as_bool).unwrap_or(false),
        moviehash_match: false,
        origin: None,
    }
}

pub async fn search(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    params: &SearchParams,
) -> Result<Vec<SearchResult>, ProviderError> {
    let req = query(
        config,
        params,
        format!("{}/api/v1/subtitles", ctx.endpoints.subdl),
    )?;
    let reply = ctx
        .client
        .raw(req)
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200 => {}
        401 | 403 => return Err(ProviderError::InvalidCredentials),
        429 => return Err(ProviderError::RateLimited),
        status => return Err(ProviderError::Http(status)),
    }
    let Some(body) = reply.json() else {
        return Err(ProviderError::Other("%Jason.DecodeError{}".into()));
    };
    if let Some(subs) = body.get("subtitles").and_then(Value::as_array) {
        return Ok(subs.iter().map(result).collect());
    }
    if body.get("status") == Some(&Value::Bool(false)) {
        return Ok(Vec::new());
    }
    Err(ProviderError::Other(":invalid_search_response".into()))
}

/// `absolute_download_url/2`.
fn download_url(ctx: &ProviderCtx, file_id: &str) -> String {
    let host = &ctx.endpoints.subdl_download;
    if file_id.starts_with("http") {
        file_id.to_owned()
    } else if file_id.starts_with('/') {
        format!("{host}{file_id}")
    } else {
        format!("{host}/{file_id}")
    }
}

pub async fn download(ctx: &ProviderCtx, file_id: &FileId) -> Result<Vec<u8>, ProviderError> {
    let url = download_url(ctx, &file_id.to_string());
    let reply = ctx
        .client
        .raw(RawRequest::get(url, TIMEOUT))
        .await
        .map_err(ProviderError::transport)?;
    let body = match reply.status {
        200 => reply.body,
        404 => return Err(ProviderError::NotFound),
        status => return Err(ProviderError::Http(status)),
    };
    if archive::is_zip(&body) {
        archive::extract_subtitle(&body)
            .map(|(_, content)| content)
            .map_err(|e| ProviderError::Other(e.inspect().into()))
    } else {
        Ok(body)
    }
}
