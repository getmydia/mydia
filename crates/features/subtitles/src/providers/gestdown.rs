//! `Mydia.Subtitles.Provider.Gestdown`: api.gestdown.info (Addic7ed),
//! television only, keyed on a TVDB id, no credentials.

use std::fmt::Write as _;
use std::time::Duration;

use mydia_net::RawRequest;
use serde_json::Value;

use super::{FileId, ProviderCtx, ProviderError, SearchParams, SearchResult};

const TIMEOUT: Duration = Duration::from_secs(10);

/// `Gestdown.Languages.@to_name`.
const TO_NAME: &[(&str, &str)] = &[
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("eu", "Euskera"),
    ("fa", "Persian"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("gl", "Galician"),
    ("he", "Hebrew"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("it", "Italian"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("nl", "Dutch"),
    ("no", "Norwegian"),
    ("pl", "Polish"),
    ("pt", "Portuguese"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("sk", "Slovak"),
    ("sl", "Slovenian"),
    ("sr", "Serbian"),
    ("sv", "Swedish"),
    ("th", "Thai"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("vi", "Vietnamese"),
    ("zh", "Chinese (Simplified)"),
];

/// `Languages.to_name/1`: the Gestdown name of an ISO 639-1 code.
pub fn language_name(code: &str) -> Option<&'static str> {
    let code = code.to_lowercase();
    TO_NAME.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// `URI.encode/1` for a language name: spaces and non-ASCII escaped.
fn encode(name: &str) -> String {
    let mut out = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

enum Got {
    Json(Value),
    NotFound,
}

async fn get(ctx: &ProviderCtx, path: &str) -> Result<Got, ProviderError> {
    let url = format!("{}{path}", ctx.endpoints.gestdown);
    let reply = ctx
        .client
        .raw(RawRequest::get(url, TIMEOUT))
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200 => reply
            .json()
            .map(Got::Json)
            .ok_or_else(|| ProviderError::Other("%Jason.DecodeError{}".into())),
        404 => Ok(Got::NotFound),
        429 => Err(ProviderError::RateLimited),
        status => Err(ProviderError::Http(status)),
    }
}

pub async fn search(
    ctx: &ProviderCtx,
    params: &SearchParams,
) -> Result<Vec<SearchResult>, ProviderError> {
    let tvdb = params
        .tvdb_id
        .ok_or(ProviderError::InsufficientSearchCriteria)?;
    let (Some(season), Some(episode)) = (params.season_number, params.episode_number) else {
        return Err(ProviderError::InsufficientSearchCriteria);
    };
    let show = match get(ctx, &format!("/shows/external/tvdb/{tvdb}")).await? {
        Got::Json(body) => body
            .get("shows")
            .and_then(Value::as_array)
            .and_then(|s| s.first())
            .and_then(|s| s.get("id"))
            .and_then(|id| FileId::from_json(Some(id))),
        Got::NotFound => None,
    };
    let Some(show) = show else {
        return Ok(Vec::new());
    };
    let languages: Vec<(String, &str)> = params
        .languages
        .split(',')
        .map(str::trim)
        .filter(|c| !c.is_empty())
        .filter_map(|code| {
            let name = language_name(code);
            if name.is_none() {
                tracing::debug!(code, "Gestdown has no name for language");
            }
            name.map(|name| (code.to_owned(), name))
        })
        .collect();
    let mut out = Vec::new();
    for (code, name) in languages {
        let path = format!("/subtitles/get/{show}/{season}/{episode}/{}", encode(name));
        match get(ctx, &path).await {
            Ok(Got::Json(body)) => {
                if let Some(subs) = body.get("matchingSubtitles").and_then(Value::as_array) {
                    out.extend(
                        subs.iter()
                            .filter(|s| s.get("completed") != Some(&Value::Bool(false)))
                            .filter_map(|s| result(s, &code)),
                    );
                }
            }
            Ok(Got::NotFound) => {}
            Err(ProviderError::VpnUnavailable) => return Err(ProviderError::VpnUnavailable),
            Err(reason) => {
                tracing::warn!(language = code, %reason, "Gestdown language search failed");
            }
        }
    }
    Ok(out)
}

fn result(subtitle: &Value, code: &str) -> Option<SearchResult> {
    let id = FileId::from_json(subtitle.get("subtitleId"))?;
    Some(SearchResult {
        subtitle_hash: id.to_string(),
        file_id: id,
        language: code.to_owned(),
        format: Some("srt".into()),
        file_name: subtitle
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned),
        rating: None,
        download_count: Some(
            subtitle
                .get("downloadCount")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        ),
        hearing_impaired: subtitle
            .get("hearingImpaired")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        moviehash_match: false,
        origin: None,
    })
}

pub async fn download(ctx: &ProviderCtx, file_id: &FileId) -> Result<Vec<u8>, ProviderError> {
    let url = format!("{}/subtitles/download/{file_id}", ctx.endpoints.gestdown);
    let reply = ctx
        .client
        .raw(RawRequest::get(url, TIMEOUT))
        .await
        .map_err(ProviderError::transport)?;
    match reply.status {
        200 => Ok(reply.body),
        404 => Err(ProviderError::NotFound),
        status => Err(ProviderError::Http(status)),
    }
}
