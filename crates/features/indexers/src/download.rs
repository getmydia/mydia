//! Cardigann download resolution, session cookies and FlareSolverr requests
//! (`Mydia.Indexers.CardigannDownload`, `Indexers.get_cardigann_download_config`,
//! `Indexers.resolve_cardigann_download`,
//! `Indexers.cardigann_download_credential_allowed`, `Mydia.Indexers.FlareSolverr`).

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_db::types::DbUuid;
use mydia_net::{Client, Method, RawReply, RawRequest};
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};

use crate::adapters::cardigann::{DEFAULT_USER_AGENT, throttle_definition};
use crate::cardigann::charset;
use crate::cardigann::flaresolverr::{
    self, FlareSolverrFailure, FlareSolverrSettings, SolveRequest, clearance_lookup,
};
use crate::cardigann::result::{StandaloneValue, apply_filters, extract_standalone_selector};
use crate::cardigann::scope;
use crate::cardigann::template::render;
use crate::cardigann::{
    FieldSpec, ParsedDefinition, TemplateContext, parse_definition, value_to_string,
};
use crate::configs::ConfigStore;
use crate::entities::{cardigann_definitions, cardigann_search_sessions};
use crate::error::IndexerError;

/// Download config for one Cardigann indexer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardigannDownloadConfig {
    pub cookies: Vec<String>,
    pub flaresolverr_enabled: bool,
}

/// What a Cardigann `download:` block resolved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedDownload {
    Magnet(String),
    Link(String),
    /// The `.torrent` itself.
    Torrent(Vec<u8>),
}

/// What the Cardigann engine made of a release's link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardigannDownloadResolution {
    /// The link is the download.
    NotApplicable,
    Resolved(ResolvedDownload),
    /// The tracker was asked and refused or did not answer. Report this, and
    /// send it nothing more.
    Failed(IndexerError),
}

/// `CardigannDownload` sends its requests through the search engine's
/// `build_request_options/5`, whose receive timeout is capped at 30 s.
const HTTP_TIMEOUT: Duration =
    Duration::from_millis(crate::adapters::cardigann::RECEIVE_TIMEOUT_CAP_MS);
const MAX_DOWNLOAD_HOPS: usize = 5;

struct DefinitionRow {
    id: DbUuid,
    name: String,
    definition: String,
    config: Value,
    flaresolverr_enabled: bool,
    active_link: Option<String>,
}

impl DefinitionRow {
    fn from_model(model: cardigann_definitions::Model) -> Self {
        let config = model
            .config
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .unwrap_or_else(|| json!({}));
        Self {
            id: model.id,
            name: model.name,
            definition: model.definition,
            config,
            flaresolverr_enabled: model.flaresolverr_enabled.unwrap_or(false),
            active_link: model.active_link,
        }
    }

    fn parse(&self) -> Option<ParsedDefinition> {
        match parse_definition(&self.definition) {
            Ok(parsed) => Some(parsed),
            Err(error) => {
                tracing::warn!(
                    indexer = %self.name,
                    %error,
                    "Could not parse Cardigann definition"
                );
                None
            }
        }
    }
}

async fn definition_by_name(
    db: &mydia_db::Db,
    name: &str,
) -> Result<Option<DefinitionRow>, IndexerError> {
    let row = cardigann_definitions::Entity::find()
        .filter(cardigann_definitions::Column::Name.eq(name))
        .one(db.conn())
        .await?;
    Ok(row.map(DefinitionRow::from_model))
}

/// The enabled definition a release came from, or `None` when it came from
/// another indexer.
///
/// Prowlarr and Jackett name the tracker as their release's indexer, and that
/// can be the name of a definition here. Their links lead back to them, and the
/// tracker's session has no business there, so the link decides.
pub(crate) async fn release_definition(
    db: &mydia_db::Db,
    config: &ConfigHandle,
    name: &str,
    download_url: &str,
) -> Result<Option<cardigann_definitions::Model>, IndexerError> {
    let definition = cardigann_definitions::Entity::find()
        .filter(cardigann_definitions::Column::Name.eq(name))
        .filter(cardigann_definitions::Column::Enabled.eq(true))
        .one(db.conn())
        .await?;
    if definition.is_none() {
        return Ok(None);
    }
    let origin = scope::origin_of(download_url);
    let indexers = ConfigStore::new(db.clone(), config.clone())
        .list_indexers()
        .await?;
    let from_another = origin.is_some()
        && indexers
            .iter()
            .filter_map(|indexer| indexer.resolved().base_url)
            .any(|base| scope::origin_of(&base) == origin);
    Ok(definition.filter(|_| !from_another))
}

fn parse_cookies(raw: &str) -> Vec<String> {
    if let Ok(cookies) = serde_json::from_str::<Vec<String>>(raw) {
        return cookies
            .into_iter()
            .map(|cookie| cookie.trim().to_owned())
            .filter(|cookie| !cookie.is_empty())
            .collect();
    }
    if let Ok(cookies) = serde_json::from_str::<Vec<Value>>(raw) {
        return cookies
            .into_iter()
            .filter_map(|cookie| match cookie {
                Value::String(text) => Some(text),
                Value::Object(map) => {
                    let name = map.get("name")?.as_str()?;
                    let value = map.get("value").and_then(Value::as_str).unwrap_or("");
                    Some(format!("{name}={value}"))
                }
                _ => None,
            })
            .map(|cookie| cookie.trim().to_owned())
            .filter(|cookie| !cookie.is_empty())
            .collect();
    }
    Vec::new()
}

async fn stored_cookies(
    db: &mydia_db::Db,
    definition: DbUuid,
    now: DateTime<Utc>,
) -> Result<Vec<String>, IndexerError> {
    let session = cardigann_search_sessions::Entity::find()
        .filter(cardigann_search_sessions::Column::CardigannDefinitionId.eq(definition))
        .one(db.conn())
        .await?;
    let Some(session) = session else {
        return Ok(Vec::new());
    };
    if session
        .expires_at
        .as_ref()
        .is_some_and(|expires| expires.get() <= now)
    {
        return Ok(Vec::new());
    }
    Ok(parse_cookies(&session.cookies))
}

/// `Indexers.get_cardigann_download_config/1`: `None` when the definition is
/// unknown.
pub async fn download_config(
    db: &mydia_db::Db,
    name: &str,
    now: DateTime<Utc>,
) -> Result<Option<CardigannDownloadConfig>, IndexerError> {
    let Some(definition) = definition_by_name(db, name).await? else {
        return Ok(None);
    };
    let cookies = stored_cookies(db, definition.id, now).await?;
    Ok(Some(CardigannDownloadConfig {
        cookies,
        flaresolverr_enabled: definition.flaresolverr_enabled,
    }))
}

fn download_context(
    parsed: &ParsedDefinition,
    config: &Value,
    base_url: Option<&str>,
    download_url: &str,
) -> TemplateContext {
    let mut context = TemplateContext {
        keywords: String::new(),
        config: scope::merged_config(parsed, config),
        query: BTreeMap::new(),
        categories: Vec::new(),
        result: BTreeMap::new(),
        download_uri: BTreeMap::new(),
        settings: BTreeMap::new(),
        extra: BTreeMap::new(),
    };
    if let Some(base) = base_url.filter(|base| !base.is_empty()) {
        context
            .config
            .entry("sitelink".to_owned())
            .or_insert_with(|| Value::String(format!("{}/", base.trim_end_matches('/'))));
    }
    if let Ok(uri) = url::Url::parse(download_url) {
        let query = uri.query().unwrap_or("");
        let path = uri.path();
        let path_and_query = if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{query}")
        };
        context
            .download_uri
            .insert("AbsoluteUri".to_owned(), download_url.to_owned());
        context
            .download_uri
            .insert("AbsolutePath".to_owned(), path.to_owned());
        context
            .download_uri
            .insert("Scheme".to_owned(), uri.scheme().to_owned());
        context
            .download_uri
            .insert("Host".to_owned(), uri.host_str().unwrap_or("").to_owned());
        context
            .download_uri
            .insert("Query".to_owned(), query.to_owned());
        context
            .download_uri
            .insert("PathAndQuery".to_owned(), path_and_query);
    }
    context
}

/// `Indexers.cardigann_download_credential_allowed?/2`.
pub async fn credential_allowed_for(
    db: &mydia_db::Db,
    name: &str,
    url: &str,
) -> Result<bool, IndexerError> {
    let Some(definition) = definition_by_name(db, name).await? else {
        return Ok(false);
    };
    let Some(parsed) = definition.parse() else {
        return Ok(false);
    };
    Ok(scope::credential_allowed(&parsed, &definition.config, url))
}

fn cookie_header_for(
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
) -> Option<String> {
    if cookies.is_empty() || !scope::credential_allowed(parsed, config, url) {
        return None;
    }
    let header = cookies
        .iter()
        .map(|cookie| cookie.split(';').next().unwrap_or(cookie).trim())
        .filter(|cookie| !cookie.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    (!header.is_empty()).then_some(header)
}

fn render_inputs(
    inputs: &BTreeMap<String, serde_yaml::Value>,
    context: &TemplateContext,
) -> BTreeMap<String, String> {
    inputs
        .iter()
        .map(|(key, value)| (key.clone(), render(&value_to_string(value), context)))
        .collect()
}

#[allow(
    clippy::too_many_arguments,
    reason = "the download block request carries the definition, cookies, url and inputs"
)]
async fn raw_request(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
    method: &str,
    inputs: &BTreeMap<String, String>,
) -> Result<RawReply, IndexerError> {
    let is_post = method.trim().eq_ignore_ascii_case("post");
    let mut request = if is_post {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in inputs {
            form.append_pair(key, value);
        }
        RawRequest::method(Method::Post, url.to_owned(), HTTP_TIMEOUT).raw_body(
            form.finish().into_bytes(),
            Some("application/x-www-form-urlencoded"),
        )
    } else {
        let mut request = RawRequest::get(url.to_owned(), HTTP_TIMEOUT);
        for (key, value) in inputs {
            request = request.query(key.clone(), value.clone());
        }
        request
    };
    let clearance = clearance_lookup(url, Utc::now().timestamp());
    let user_agent = clearance
        .as_ref()
        .and_then(|clearance| clearance.user_agent.clone())
        .unwrap_or_else(|| DEFAULT_USER_AGENT.to_owned());
    request = request.header("User-Agent", user_agent);
    let mut cookie_parts = Vec::new();
    if let Some(cookie) = cookie_header_for(parsed, config, cookies, url) {
        cookie_parts.push(cookie);
    }
    if let Some(clearance) = clearance {
        for (name, value) in &clearance.cookies {
            cookie_parts.push(format!("{name}={value}"));
        }
    }
    if !cookie_parts.is_empty() {
        request = request.header("Cookie", cookie_parts.join("; "));
    }
    throttle_definition(&parsed.id, parsed.request_delay_ms).await;
    net.raw(request).await.map_err(map_net_error)
}

enum FetchResult {
    Response(String),
    Magnet(String),
}

#[allow(
    clippy::too_many_arguments,
    reason = "the download block request carries the definition, cookies, url and inputs"
)]
async fn fetch_download_response(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
    method: &str,
    inputs: &BTreeMap<String, String>,
) -> Result<FetchResult, IndexerError> {
    let mut current = url.to_owned();
    let mut remaining = MAX_DOWNLOAD_HOPS;
    loop {
        if remaining == 0 {
            return Err(IndexerError::search_failed(format!(
                "Too many redirects resolving download URL {current}"
            )));
        }
        let request = raw_request(net, parsed, config, cookies, &current, method, inputs).await?;
        if (300..400).contains(&request.status) {
            let Some(location) = request.header("location").map(str::to_owned) else {
                return Err(IndexerError::search_failed(format!(
                    "Redirect with no Location header for {current}"
                )));
            };
            if location.starts_with("magnet:") {
                return Ok(FetchResult::Magnet(location));
            }
            if !parsed.follow_redirect {
                return Err(IndexerError::search_failed(format!(
                    "Redirected (HTTP {}) to {location} and the redirect was not followed",
                    request.status
                )));
            }
            current = url::Url::parse(&current)
                .and_then(|base| base.join(&location))
                .map(|next| next.to_string())
                .unwrap_or(location);
            remaining -= 1;
            continue;
        }
        return Ok(FetchResult::Response(charset::decode(
            &request.body,
            &parsed.encoding,
        )));
    }
}

fn map_net_error(error: mydia_net::NetError) -> IndexerError {
    let text = error.to_string();
    if text.contains("timed out") || text.contains("timeout") {
        IndexerError::Timeout("Request timeout".to_owned())
    } else {
        IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
    }
}

fn apply_selector(
    parsed: &ParsedDefinition,
    field: &FieldSpec,
    body: &str,
    context: &TemplateContext,
    label: &str,
) -> Result<String, IndexerError> {
    match extract_standalone_selector(field, body, context) {
        StandaloneValue::InvalidSelector(message) => Err(IndexerError::search_failed(format!(
            "Invalid selector in the {} definition ({label}): {message}",
            parsed.id
        ))),
        StandaloneValue::NotFound(selector) => Err(IndexerError::search_failed(format!(
            "{label} selector {selector} matched nothing"
        ))),
        StandaloneValue::Found(raw) => {
            let filtered = apply_filters(raw, &field.filters, context);
            let filtered = filtered.trim().to_owned();
            if filtered.is_empty() {
                return Err(IndexerError::search_failed(format!(
                    "{label} selector matched an empty value"
                )));
            }
            Ok(filtered)
        }
    }
}

fn base_url(parsed: &ParsedDefinition, active_link: Option<&str>) -> Option<String> {
    active_link
        .map(str::trim)
        .filter(|link| !link.is_empty())
        .map(|link| link.trim_end_matches('/').to_owned())
        .or_else(|| {
            parsed
                .link_candidates()
                .into_iter()
                .next()
                .map(|link| link.trim_end_matches('/').to_owned())
        })
}

fn absolutize_download_url(
    parsed: &ParsedDefinition,
    active_link: Option<&str>,
    url: &str,
) -> Result<String, IndexerError> {
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("magnet:") {
        return Ok(url.to_owned());
    }
    let Some(base) = base_url(parsed, active_link) else {
        return Err(IndexerError::search_failed(format!(
            "definition {} has no site link",
            parsed.id
        )));
    };
    url::Url::parse(&format!("{base}/"))
        .and_then(|base| base.join(url))
        .map(|joined| joined.to_string())
        .map_err(|error| IndexerError::search_failed(error.to_string()))
}

async fn run_before(
    net: &Client,
    parsed: &ParsedDefinition,
    spec: &crate::cardigann::DownloadSpec,
    active_link: Option<&str>,
    context: &TemplateContext,
    config: &Value,
    cookies: &[String],
) -> Result<Option<String>, IndexerError> {
    let Some(before) = spec.before.as_ref() else {
        return Ok(None);
    };
    let Some(base) = base_url(parsed, active_link) else {
        return Err(IndexerError::search_failed(format!(
            "definition {} has no site link",
            parsed.id
        )));
    };
    let path = render(&before.path, context);
    let url = url::Url::parse(&format!("{base}/"))
        .and_then(|base| base.join(&path))
        .map(|joined| joined.to_string())
        .unwrap_or_else(|_| format!("{base}/{}", path.trim_start_matches('/')));
    let inputs = render_inputs(&before.inputs, context);
    let response =
        fetch_download_response(net, parsed, config, cookies, &url, &before.method, &inputs)
            .await?;
    Ok(Some(match response {
        FetchResult::Response(body) | FetchResult::Magnet(body) => body,
    }))
}

fn resolve_download_selectors(
    parsed: &ParsedDefinition,
    selectors: &[FieldSpec],
    active_link: Option<&str>,
    absolute: &str,
    body: &str,
    context: &TemplateContext,
) -> Result<CardigannDownloadResolution, IndexerError> {
    let results: Vec<Result<String, IndexerError>> = selectors
        .iter()
        .map(|selector| apply_selector(parsed, selector, body, context, "download link"))
        .collect();
    let found = results.iter().find_map(|result| match result {
        Ok(link) if !link.is_empty() => Some(link.clone()),
        _ => None,
    });
    let Some(link) = found else {
        let invalid = results.into_iter().find_map(|result| match result {
            Err(error) if error.to_string().starts_with("Invalid selector") => Some(error),
            _ => None,
        });
        return Err(invalid.unwrap_or_else(|| {
            IndexerError::search_failed("no download selector matched the response")
        }));
    };
    if link.starts_with("magnet:") {
        return Ok(CardigannDownloadResolution::Resolved(
            ResolvedDownload::Magnet(link),
        ));
    }
    let base = base_url(parsed, active_link).unwrap_or_else(|| absolute.to_owned());
    let resolved = url::Url::parse(&format!("{base}/"))
        .and_then(|base| base.join(&link))
        .map(|joined| joined.to_string())
        .unwrap_or(link);
    Ok(CardigannDownloadResolution::Resolved(
        ResolvedDownload::Link(resolved),
    ))
}

async fn resolve_block(
    net: &Client,
    parsed: &ParsedDefinition,
    active_link: Option<&str>,
    config: &Value,
    cookies: &[String],
    download_url: &str,
) -> Result<CardigannDownloadResolution, IndexerError> {
    let Some(spec) = parsed.download.as_ref() else {
        return Ok(CardigannDownloadResolution::NotApplicable);
    };
    let absolute = absolutize_download_url(parsed, active_link, download_url)?;
    let has_infohash = spec
        .infohash
        .as_ref()
        .is_some_and(|infohash| infohash.hash.is_some());
    if !has_infohash && spec.selectors.is_empty() {
        return Ok(CardigannDownloadResolution::NotApplicable);
    }
    let context = download_context(parsed, config, active_link, &absolute);
    let before_response =
        run_before(net, parsed, spec, active_link, &context, config, cookies).await?;
    if let Some(infohash) = spec
        .infohash
        .as_ref()
        .filter(|infohash| infohash.hash.is_some())
    {
        let body = if infohash.use_before_response {
            before_response.clone()
        } else {
            None
        };
        let body = match body {
            Some(body) => body,
            None => match fetch_download_response(
                net,
                parsed,
                config,
                cookies,
                &absolute,
                "get",
                &BTreeMap::new(),
            )
            .await?
            {
                FetchResult::Magnet(magnet) => {
                    return Ok(CardigannDownloadResolution::Resolved(
                        ResolvedDownload::Magnet(magnet),
                    ));
                }
                FetchResult::Response(body) => body,
            },
        };
        let Some(hash_selector) = infohash.hash.as_ref() else {
            return Ok(CardigannDownloadResolution::NotApplicable);
        };
        let hash = apply_selector(parsed, hash_selector, &body, &context, "hash")?;
        let title = infohash
            .title
            .as_ref()
            .and_then(|field| apply_selector(parsed, field, &body, &context, "title").ok());
        let magnet = crate::adapters::prowlarr::build_magnet(Some(hash.trim()), title.as_deref())
            .ok_or_else(|| {
            IndexerError::search_failed(format!("infohash {hash:?} did not form a valid magnet"))
        })?;
        return Ok(CardigannDownloadResolution::Resolved(
            ResolvedDownload::Magnet(magnet),
        ));
    }
    let body = match before_response {
        Some(body) => body,
        None => match fetch_download_response(
            net,
            parsed,
            config,
            cookies,
            &absolute,
            "get",
            &BTreeMap::new(),
        )
        .await?
        {
            FetchResult::Magnet(magnet) => {
                return Ok(CardigannDownloadResolution::Resolved(
                    ResolvedDownload::Magnet(magnet),
                ));
            }
            FetchResult::Response(body) => body,
        },
    };
    resolve_download_selectors(
        parsed,
        &spec.selectors,
        active_link,
        &absolute,
        &body,
        &context,
    )
}

/// `Indexers.resolve_cardigann_download/2`: consult the stored definition's
/// `download:` block. Unknown definitions, parse failures and definitions with
/// neither an infohash nor selectors are `NotApplicable`.
pub async fn resolve_download(
    net: &Client,
    db: &mydia_db::Db,
    name: &str,
    download_url: &str,
) -> Result<CardigannDownloadResolution, IndexerError> {
    let Some(definition) = definition_by_name(db, name).await? else {
        return Ok(CardigannDownloadResolution::NotApplicable);
    };
    let Some(parsed) = definition.parse() else {
        return Ok(CardigannDownloadResolution::NotApplicable);
    };
    let now = Utc::now();
    let cookies = stored_cookies(db, definition.id, now).await?;
    resolve_block(
        net,
        &parsed,
        definition.active_link.as_deref(),
        &definition.config,
        &cookies,
        download_url,
    )
    .await
}

/// `Mydia.Indexers.FlareSolverr.get/2`: fetch `url` through FlareSolverr and
/// return the solved response body. Error strings match TorrentFetch's
/// `flaresolverr_error_text/1`.
pub async fn flaresolverr_get(
    net: &Client,
    config: &ConfigHandle,
    url: &str,
    cookies: &[String],
) -> Result<String, String> {
    let settings = FlareSolverrSettings::from_config(config);
    if !settings.configured() {
        return Err("FlareSolverr required but not configured".to_owned());
    }
    let solved = flaresolverr::solve(net, &settings, SolveRequest::Get { url }, Some(cookies))
        .await
        .map_err(download_error_text)?;
    if solved.body.is_empty() {
        return Err("Empty response from FlareSolverr".to_owned());
    }
    Ok(solved.body)
}

/// `TorrentFetch.flaresolverr_error_text/1`.
fn download_error_text(failure: FlareSolverrFailure) -> String {
    match failure {
        FlareSolverrFailure::NotConfigured => "FlareSolverr required but not configured".to_owned(),
        FlareSolverrFailure::Http(status) => format!("FlareSolverr error: HTTP {status}"),
        FlareSolverrFailure::Connection(reason) | FlareSolverrFailure::InvalidResponse(reason) => {
            format!("FlareSolverr error: {reason}")
        }
        other => other.message(),
    }
}
