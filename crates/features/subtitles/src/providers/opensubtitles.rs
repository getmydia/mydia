//! `Mydia.Subtitles.Provider.OpenSubtitles`: api.opensubtitles.com with the
//! operator's own account (API key, then a JWT from `/login`).

use std::time::Duration;

use mydia_net::{RawReply, RawRequest};
use serde_json::{Value, json};

use super::{FileId, ProviderCtx, ProviderError, SearchParams, SearchResult, synthesize_hash};
use crate::provider_configs::ProviderConfig;

const TIMEOUT: Duration = Duration::from_secs(30);

fn headers(config: &ProviderConfig, req: RawRequest) -> RawRequest {
    req.header("Api-Key", config.api_key.clone().unwrap_or_default())
        .header("Content-Type", "application/json")
}

/// Exchanges username and password for a token. Only the status decides,
/// never the body.
async fn login(ctx: &ProviderCtx, config: &ProviderConfig) -> Result<String, ProviderError> {
    let url = format!("{}/api/v1/login", ctx.endpoints.opensubtitles);
    let body = json!({"username": config.username, "password": config.password});
    let reply = ctx
        .client
        .raw(headers(config, RawRequest::post_json(url, body, TIMEOUT)))
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200 => reply
            .json()
            .and_then(|v| v.get("token").and_then(Value::as_str).map(str::to_owned))
            .ok_or_else(|| ProviderError::Other("{:login_failed, 200}".into())),
        401 => Err(ProviderError::AuthenticationFailed),
        status => Err(ProviderError::Other(format!("{{:login_failed, {status}}}"))),
    }
}

/// An authenticated request; a 2xx body is returned, other statuses map to
/// the shared errors (406 is the exhausted daily quota).
async fn request(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    token: &str,
    req: RawRequest,
) -> Result<Option<Value>, ProviderError> {
    let req = headers(config, req).header("Authorization", format!("Bearer {token}"));
    let reply = ctx
        .client
        .raw(req)
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200..=299 => Ok(reply.json()),
        401 => Err(ProviderError::AuthenticationFailed),
        406 => Err(ProviderError::QuotaExceeded),
        429 => Err(ProviderError::RateLimited),
        status => Err(ProviderError::Http(status)),
    }
}

/// The query string (`build_query/1`).
fn query(params: &SearchParams, mut req: RawRequest) -> RawRequest {
    req = req.query("languages", params.languages.clone());
    if let Some(v) = &params.imdb_id {
        req = req.query("imdb_id", v.clone());
    }
    if let Some(v) = params.tmdb_id {
        req = req.query("tmdb_id", v.to_string());
    }
    if let Some(v) = params.season_number {
        req = req.query("season_number", v.to_string());
    }
    if let Some(v) = params.episode_number {
        req = req.query("episode_number", v.to_string());
    }
    if let Some(v) = &params.query {
        req = req.query("query", v.clone());
    }
    if let Some(v) = params.file_hash.as_deref().filter(|s| !s.is_empty()) {
        req = req.query("moviehash", v);
    }
    if let Some(v) = params.file_size {
        req = req.query("moviebytesize", v.to_string());
    }
    if let Some(t @ ("movie" | "episode")) = params.media_type.as_deref() {
        req = req.query("type", t);
    }
    req
}

/// `extract_result/1`.
fn result(entry: &Value) -> Option<SearchResult> {
    let empty = Value::Object(serde_json::Map::new());
    let attrs = entry.get("attributes").unwrap_or(&empty);
    let file = attrs
        .get("files")
        .and_then(Value::as_array)
        .and_then(|files| files.first())
        .filter(|f| f.get("file_id").is_some());
    let file_id = FileId::from_json(file.and_then(|f| f.get("file_id")).filter(|v| !v.is_null()))
        .or_else(|| FileId::from_json(entry.get("id")))?;
    let language = attrs
        .get("language")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let file_name = file
        .and_then(|f| f.get("file_name"))
        .and_then(Value::as_str)
        .or_else(|| attrs.get("release").and_then(Value::as_str))
        .map(str::to_owned);
    Some(SearchResult {
        subtitle_hash: synthesize_hash(&file_id, &language),
        file_id,
        file_name,
        format: Some(
            attrs
                .get("format")
                .and_then(Value::as_str)
                .unwrap_or("srt")
                .to_owned(),
        ),
        rating: attrs.get("ratings").and_then(Value::as_f64),
        download_count: attrs.get("download_count").and_then(Value::as_i64),
        hearing_impaired: attrs
            .get("hearing_impaired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        moviehash_match: attrs
            .get("moviehash_match")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        language,
        origin: None,
    })
}

pub async fn search(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    params: &SearchParams,
) -> Result<Vec<SearchResult>, ProviderError> {
    let token = login(ctx, config).await?;
    let url = format!("{}/api/v1/subtitles", ctx.endpoints.opensubtitles);
    let body = request(
        ctx,
        config,
        &token,
        query(params, RawRequest::get(url, TIMEOUT)),
    )
    .await?;
    match body
        .as_ref()
        .and_then(|b| b.get("data"))
        .and_then(Value::as_array)
    {
        Some(data) => Ok(data.iter().filter_map(result).collect()),
        None => Err(ProviderError::Other("{:invalid_search_response, _}".into())),
    }
}

pub async fn download(
    ctx: &ProviderCtx,
    config: &ProviderConfig,
    file_id: &FileId,
) -> Result<Vec<u8>, ProviderError> {
    let token = login(ctx, config).await?;
    let url = format!("{}/api/v1/download", ctx.endpoints.opensubtitles);
    let body = request(
        ctx,
        config,
        &token,
        RawRequest::post_json(url, json!({ "file_id": file_id }), TIMEOUT),
    )
    .await?;
    let Some(link) = body
        .as_ref()
        .and_then(|b| b.get("link"))
        .and_then(Value::as_str)
    else {
        return Err(ProviderError::Other(
            "{:invalid_download_response, _}".into(),
        ));
    };
    let reply = ctx
        .client
        .raw(RawRequest::get(link, TIMEOUT))
        .await
        .map_err(ProviderError::transport)?;
    content(reply)
}

fn content(reply: RawReply) -> Result<Vec<u8>, ProviderError> {
    match reply.status {
        200 => Ok(reply.body),
        404 => Err(ProviderError::NotFound),
        status => {
            tracing::warn!(status, "OpenSubtitles subtitle content fetch failed");
            Err(ProviderError::Http(status))
        }
    }
}
