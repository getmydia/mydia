//! `MetadataRelay.SubDL.Handler`: translates between the relay's subtitle
//! contract (field names originally from `OpenSubtitles`, kept so deployed
//! Mydia installs need no upgrade) and `SubDL`'s API.

use mydia_core::error::{Classify, ErrorKind};
use serde_json::{Map, Value, json};

use super::archive::{self, ArchiveError};
use super::client::{self, Body, ClientError};
use super::file_id::{self, InvalidFileId};
use crate::AppState;

/// `@subs_per_page`.
const SUBS_PER_PAGE: &str = "30";

/// The handler's `{:error, reason}` terms, plus `Raise` for an input on which
/// the Elixir handler raises (rendered as Plug's 500).
#[derive(Debug, thiserror::Error)]
pub enum SubtitleError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("invalid file id")]
    InvalidFileId,
    #[error("insufficient search criteria")]
    InsufficientSearchCriteria,
    #[error("unexpected upstream response")]
    UnexpectedUpstreamResponse,
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("the Elixir handler raises on this input")]
    Raise,
}

impl From<InvalidFileId> for SubtitleError {
    fn from(_: InvalidFileId) -> Self {
        SubtitleError::InvalidFileId
    }
}

impl Classify for SubtitleError {
    fn kind(&self) -> ErrorKind {
        match self {
            SubtitleError::Client(e) => e.kind(),
            SubtitleError::Archive(e) => e.kind(),
            SubtitleError::InvalidFileId | SubtitleError::InsufficientSearchCriteria => {
                ErrorKind::Invalid
            }
            SubtitleError::UnexpectedUpstreamResponse | SubtitleError::Raise => ErrorKind::Internal,
        }
    }
}

/// `Handler.search/1`: `{"subtitles": [...]}` in the relay's wire shape.
pub async fn search(state: &AppState, params: &Value) -> Result<Value, SubtitleError> {
    let query = build_query(params)?;
    let response = client::search(state, &query).await?;
    let response = match response {
        Body::Json(Value::Object(map)) => map,
        Body::Json(other) => {
            tracing::warn!(
                "Unexpected non-JSON SubDL response: {}",
                type_and_size(&other)
            );
            return Err(SubtitleError::UnexpectedUpstreamResponse);
        }
        Body::Binary(bytes) => {
            tracing::warn!(
                "Unexpected non-JSON SubDL response: binary ({} bytes)",
                bytes.len()
            );
            return Err(SubtitleError::UnexpectedUpstreamResponse);
        }
    };
    if let Some(Value::Array(subtitles)) = response.get("subtitles") {
        let feature = feature_context(response.get("results"));
        let subtitles = subtitles
            .iter()
            .map(|s| transform_subtitle(s, &feature))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(json!({ "subtitles": subtitles }));
    }
    // SubDL answers a miss with status false and an error string.
    if response.get("status") == Some(&Value::Bool(false)) {
        return Ok(json!({ "subtitles": [] }));
    }
    // Anything else is an upstream anomaly, which must leave as a 5xx so the
    // response cache never pins it as "no subtitles".
    let keys: Vec<&str> = response.keys().map(String::as_str).collect();
    tracing::warn!(
        "Unexpected SubDL search response: top-level keys: {}",
        keys.join(", ")
    );
    Err(SubtitleError::UnexpectedUpstreamResponse)
}

/// `Handler.get_download_url/2`: a URL on the relay itself, which unwraps
/// the archive (clients expect plain subtitle bytes).
pub fn get_download_url(id: &[u8], relay_base_url: &str) -> Result<Value, SubtitleError> {
    let path = file_id::decode(id)?;
    let basename = path.rsplit('/').next().unwrap_or("");
    let file_name = match basename.strip_suffix(".zip") {
        Some(stem) => format!("{stem}.srt"),
        None => basename.to_owned(),
    };
    // The id decoded to a path of `[A-Za-z0-9._/-]`, so it is the id's text.
    let id = String::from_utf8_lossy(id);
    Ok(json!({
        "download_url": format!("{relay_base_url}/api/v1/subtitles/download/{id}"),
        "file_name": file_name,
        "requests_used": null,
        "requests_remaining": null,
    }))
}

/// `Handler.download/1`: the sanitised entry name and the subtitle bytes.
pub async fn download(state: &AppState, id: &[u8]) -> Result<(String, Vec<u8>), SubtitleError> {
    let path = file_id::decode(id)?;
    let zip = client::fetch_archive(state, &path).await?;
    // Up to 20 MB of inflate and CRC: off the async workers.
    let (name, content) = match tokio::task::spawn_blocking(move || archive::unwrap(&zip)).await {
        Ok(unwrapped) => unwrapped?,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    };
    Ok((safe_name(&name), content))
}

/// `safe_name/1`: the basename with every byte outside `[A-Za-z0-9._-]`
/// replaced by `_` (the regex has no `u` flag, so it works on bytes), or
/// `subtitle.srt` when nothing is left.
pub fn safe_name(name: &str) -> String {
    let cleaned: String = basename(name)
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
                char::from(b)
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "subtitle.srt".to_owned()
    } else {
        cleaned
    }
}

/// `Path.basename/1`: the last component, trailing slashes ignored.
fn basename(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or("")
}

/// `build_query/1`.
fn build_query(params: &Value) -> Result<Vec<(&'static str, String)>, SubtitleError> {
    let Some(identity) = identity(params)? else {
        return Err(SubtitleError::InsufficientSearchCriteria);
    };
    let mut query = vec![
        ("languages", languages(params)?),
        ("subs_per_page", SUBS_PER_PAGE.to_owned()),
        identity,
    ];
    query.extend(type_params(params)?);
    Ok(query)
}

/// `identity/1`: one identity per search, a tmdb id first, then an imdb id
/// (with the `tt` prefix), then a free-text film name.
fn identity(params: &Value) -> Result<Option<(&'static str, String)>, SubtitleError> {
    if let Some(tmdb) = present(params, "tmdb_id") {
        return Ok(Some(("tmdb_id", to_string(tmdb)?)));
    }
    if let Some(imdb) = present(params, "imdb_id") {
        let id = match imdb {
            Value::String(s) if s.starts_with("tt") => s.clone(),
            other => format!("tt{}", to_string(other)?),
        };
        return Ok(Some(("imdb_id", id)));
    }
    if let Some(query) = present(params, "query") {
        return Ok(Some(("film_name", to_string(query)?)));
    }
    Ok(None)
}

/// `present?/1` of `params[key]`: anything but a missing key, `nil` or `""`.
fn present<'a>(params: &'a Value, key: &str) -> Option<&'a Value> {
    match params.get(key) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.is_empty() => None,
        Some(value) => Some(value),
    }
}

/// `type_params/1`: `SubDL`'s tv or movie parameters for `media_type`.
fn type_params(params: &Value) -> Result<Vec<(&'static str, String)>, SubtitleError> {
    match params.get("media_type").and_then(Value::as_str) {
        Some("episode") => {
            let mut out = vec![("type", "tv".to_owned())];
            for key in ["season_number", "episode_number"] {
                match params.get(key) {
                    None | Some(Value::Null) => {}
                    Some(value) => out.push((key, query_value(value)?)),
                }
            }
            Ok(out)
        }
        Some("movie") => Ok(vec![("type", "movie".to_owned())]),
        _ => Ok(Vec::new()),
    }
}

/// `languages/1`: `params["languages"]` (default `"en"`), split on commas
/// with empty parts dropped, each trimmed and upcased.
fn languages(params: &Value) -> Result<String, SubtitleError> {
    let raw = match params.get("languages") {
        None => "en".to_owned(),
        Some(value) => to_string(value)?,
    };
    Ok(raw
        .split(',')
        .filter(|part| !part.is_empty())
        .map(|part| part.trim().to_uppercase())
        .collect::<Vec<_>>()
        .join(","))
}

/// A parameter value as `URI.encode_query/1` writes it (`to_string/1`, but a
/// list raises).
fn query_value(value: &Value) -> Result<String, SubtitleError> {
    match value {
        Value::Array(_) => Err(SubtitleError::Raise),
        other => to_string(other),
    }
}

/// `to_string/1` of a decoded JSON value; a map raises.
fn to_string(value: &Value) -> Result<String, SubtitleError> {
    match value {
        Value::Null => Ok(String::new()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(number_text(n)),
        Value::String(s) => Ok(s.clone()),
        // `List.to_string/1`: strings concatenate, integers are code points.
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                match item {
                    Value::String(s) => out.push_str(s),
                    Value::Number(n) => {
                        let c = n
                            .as_u64()
                            .and_then(|c| u32::try_from(c).ok())
                            .and_then(char::from_u32)
                            .ok_or(SubtitleError::Raise)?;
                        out.push(c);
                    }
                    Value::Array(_) => out.push_str(&to_string(item)?),
                    _ => return Err(SubtitleError::Raise),
                }
            }
            Ok(out)
        }
        Value::Object(_) => Err(SubtitleError::Raise),
    }
}

/// An integer as written; a float as Erlang's shortest round-trip form
/// (`2.0`, `1.0e20`).
fn number_text(n: &serde_json::Number) -> String {
    if n.is_f64() {
        let f = n.as_f64().unwrap_or_default();
        let text = format!("{f:?}");
        // Rust writes `1e20`; Erlang writes `1.0e20`.
        return match text.split_once('e') {
            Some((mantissa, exp)) if !mantissa.contains('.') => format!("{mantissa}.0e{exp}"),
            _ => text,
        };
    }
    n.to_string()
}

/// `feature_context/1` of `Map.get(response, "results", [])`: the first
/// result when it is a map, else every key `nil`.
fn feature_context(results: Option<&Value>) -> Map<String, Value> {
    let first = match results {
        Some(Value::Array(items)) => items.first().and_then(Value::as_object),
        _ => None,
    };
    let field = |key: &str| {
        first
            .and_then(|r| r.get(key))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let mut feature = Map::new();
    feature.insert("feature_type".into(), field("type"));
    feature.insert("title".into(), field("name"));
    feature.insert("year".into(), field("year"));
    feature.insert("imdb_id".into(), field("imdb_id"));
    feature.insert("tmdb_id".into(), field("tmdb_id"));
    feature
}

/// `transform_subtitle/2`. `rating` and `download_count` are null ("not
/// reported"); `format` is always `srt` (`SubDL` does not state it).
fn transform_subtitle(
    subtitle: &Value,
    feature: &Map<String, Value>,
) -> Result<Value, SubtitleError> {
    // `subtitle["url"]` on anything but a map raises.
    let Value::Object(s) = subtitle else {
        return Err(SubtitleError::Raise);
    };
    // `a || b`: only nil and false are falsy.
    let or = |key: &str, default: Value| match s.get(key) {
        None | Some(Value::Null | Value::Bool(false)) => default,
        Some(value) => value.clone(),
    };
    let id = match or("url", Value::from("")) {
        Value::String(url) => file_id::encode(&url),
        // `FileId.encode/1` only takes a binary.
        _ => return Err(SubtitleError::Raise),
    };
    let language = match or("language", Value::Null) {
        Value::Null => s.get("lang").cloned().unwrap_or(Value::Null),
        language => language,
    };
    let mut out = Map::new();
    out.insert("source".into(), Value::from("SubDL"));
    out.insert("id".into(), Value::from(id));
    out.insert(
        "language".into(),
        Value::from(normalize_language(&language)?),
    );
    out.insert("format".into(), Value::from("srt"));
    out.insert("rating".into(), Value::Null);
    out.insert("download_count".into(), Value::Null);
    out.insert("release".into(), or("release_name", Value::from("")));
    out.insert("uploader".into(), or("author", Value::from("")));
    out.insert("hearing_impaired".into(), or("hi", Value::Bool(false)));
    out.insert("foreign_parts_only".into(), Value::Bool(false));
    out.insert("moviehash_match".into(), Value::Bool(false));
    out.insert(
        "season".into(),
        s.get("season").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "episode".into(),
        s.get("episode").cloned().unwrap_or(Value::Null),
    );
    for (key, value) in feature {
        out.insert(key.clone(), value.clone());
    }
    Ok(Value::Object(out))
}

/// `normalize_language/1`: `en` for none, else the first two characters,
/// downcased.
fn normalize_language(language: &Value) -> Result<String, SubtitleError> {
    if language.is_null() {
        return Ok("en".to_owned());
    }
    let text = to_string(language)?;
    Ok(text.chars().take(2).collect::<String>().to_lowercase())
}

/// `inspect_type_and_size/1` of a decoded body that is not a map.
fn type_and_size(value: &Value) -> String {
    match value {
        Value::String(s) => format!("binary ({} bytes)", s.len()),
        other => crate::inspect::value_with_limit(other, 20),
    }
}
