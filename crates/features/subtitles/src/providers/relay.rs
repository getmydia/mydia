//! `Mydia.Subtitles.Provider.Relay` over `Mydia.Subtitles.Client.MetadataRelay`:
//! the metadata relay's subtitle API (`SubDL` behind it), no credentials.
//! Retries 429 (after `Retry-After`), 503, other 5xx and timeouts up to three
//! times with exponential backoff from one second.

use std::time::Duration;

use mydia_net::{NetError, RawReply, RawRequest};
use serde_json::Value;

use super::{
    FileId, ProviderCtx, ProviderError, SearchParams, SearchResult, blank_to_none, synthesize_hash,
};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_RETRIES: u32 = 3;

async fn sleep(ctx: &ProviderCtx, seconds: f64) {
    let scaled = seconds * ctx.endpoints.backoff_scale;
    if scaled > 0.0 {
        tokio::time::sleep(Duration::from_secs_f64(scaled)).await;
    }
}

fn timed_out(err: &NetError) -> bool {
    matches!(err, NetError::Request(text) if text.contains("timed out"))
}

/// One relay call with Elixir's retry ladder; returns the 200 body as JSON.
async fn call(ctx: &ProviderCtx, req: RawRequest) -> Result<Value, ProviderError> {
    let mut attempt = 0;
    loop {
        let reply: Result<RawReply, NetError> = ctx.client.raw(req.clone()).await;
        let retry_in = match reply {
            Ok(reply) => match reply.status {
                200 => {
                    return reply
                        .json()
                        .ok_or_else(|| ProviderError::Other(":invalid_search_response".into()));
                }
                429 => {
                    let after = reply
                        .header("retry-after")
                        .and_then(|v| v.trim().parse::<u32>().ok());
                    tracing::warn!(retry_after = ?after, attempt, "Metadata relay rate limited");
                    match after {
                        Some(seconds) if attempt < MAX_RETRIES => f64::from(seconds),
                        _ => {
                            let after = after.map_or_else(|| "nil".to_owned(), |s| s.to_string());
                            return Err(ProviderError::Other(format!(
                                "{{:rate_limited, {after}}}"
                            )));
                        }
                    }
                }
                401 => {
                    tracing::error!("Metadata relay authentication failed");
                    return Err(ProviderError::AuthenticationFailed);
                }
                404 => return Err(ProviderError::NotFound),
                503 if attempt < MAX_RETRIES => backoff(attempt),
                503 => return Err(ProviderError::ServiceUnavailable),
                status if status >= 500 && attempt < MAX_RETRIES => backoff(attempt),
                status => {
                    tracing::warn!(status, "Metadata relay request failed");
                    return Err(ProviderError::Http(status));
                }
            },
            Err(err) if timed_out(&err) && attempt < MAX_RETRIES => backoff(attempt),
            Err(err) if timed_out(&err) => return Err(ProviderError::Timeout),
            Err(err) => return Err(ProviderError::transport(err)),
        };
        sleep(ctx, retry_in).await;
        attempt += 1;
    }
}

/// `calculate_backoff/1`, in seconds.
fn backoff(attempt: u32) -> f64 {
    f64::from(2_u32.pow(attempt))
}

/// `normalize_subtitle/1` then `SearchResult.from_map/1`.
fn result(subtitle: &Value) -> Option<SearchResult> {
    let s = |k: &str| subtitle.get(k).and_then(Value::as_str);
    let file_id = FileId::from_json(subtitle.get("id"))?;
    let language = s("language").unwrap_or_default().to_owned();
    Some(SearchResult {
        subtitle_hash: synthesize_hash(&file_id, &language),
        file_id,
        format: s("format").map(str::to_owned),
        file_name: s("release").map(str::to_owned),
        rating: subtitle.get("rating").and_then(Value::as_f64),
        download_count: subtitle.get("download_count").and_then(Value::as_i64),
        hearing_impaired: subtitle
            .get("hearing_impaired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        moviehash_match: subtitle
            .get("moviehash_match")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        origin: blank_to_none(s("source")),
        language,
    })
}

pub async fn search(
    ctx: &ProviderCtx,
    params: &SearchParams,
) -> Result<Vec<SearchResult>, ProviderError> {
    let url = format!("{}/api/v1/subtitles/search", ctx.relay_url());
    let body = serde_json::to_value(params).map_err(|e| ProviderError::Other(e.to_string()))?;
    let reply = call(ctx, RawRequest::post_json(url, body, TIMEOUT)).await?;
    match reply.get("subtitles").and_then(Value::as_array) {
        Some(subs) => Ok(subs.iter().filter_map(result).collect()),
        None => Err(ProviderError::Other(":invalid_search_response".into())),
    }
}

pub async fn download(ctx: &ProviderCtx, file_id: &FileId) -> Result<Vec<u8>, ProviderError> {
    let url = format!(
        "{}/api/v1/subtitles/download-url/{file_id}",
        ctx.relay_url()
    );
    let body = match call(ctx, RawRequest::get(url, TIMEOUT)).await {
        Ok(body) => body,
        Err(ProviderError::Http(406)) => return Err(ProviderError::QuotaExceeded),
        Err(e) => return Err(e),
    };
    let Some(url) = body.get("download_url").and_then(Value::as_str) else {
        return Err(ProviderError::Other(
            "{:invalid_download_response, _}".into(),
        ));
    };
    let reply = ctx
        .client
        .raw(RawRequest::get(url, TIMEOUT))
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200 => Ok(reply.body),
        status => Err(ProviderError::Http(status)),
    }
}
