//! Cardigann download resolution, session cookies and FlareSolverr requests
//! (`Mydia.Indexers.CardigannDownload`, `Indexers.get_cardigann_download_config`,
//! `Indexers.resolve_cardigann_download`,
//! `Indexers.cardigann_download_credential_allowed`, `Mydia.Indexers.FlareSolverr`).
//!
//! SIMPLIFIED(cardigann): the built-in engine resolves the common `download:`
//! block shapes (a `before` request, an `infohash` hash/title selector pair and
//! `download` link selectors) over HTML/JSON responses, but the full Go
//! template language and `CardigannResultParser` filter surface remain as
//! simplified as the search parser.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use mydia_config::ConfigHandle;
use mydia_db::types::DbUuid;
use mydia_net::{Client, Method, RawReply, RawRequest};
use scraper::Html;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::{Value, json};

use crate::adapters::cardigann::DEFAULT_USER_AGENT;
use crate::cardigann::result::{
    apply_filters, html_matches_needles, html_selector, json_navigate, json_value_string,
};
use crate::cardigann::template::render;
use crate::cardigann::{
    FieldSpec, ParsedDefinition, TemplateContext, parse_definition, value_to_string,
};
use crate::entities::{cardigann_definitions, cardigann_search_sessions};
use crate::error::IndexerError;
use crate::settings::{
    FLARESOLVERR_ENABLED, FLARESOLVERR_MAX_CONCURRENT_REQUESTS, FLARESOLVERR_MAX_TIMEOUT,
    FLARESOLVERR_TIMEOUT, FLARESOLVERR_URL,
};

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
}

/// Outcome of consulting a definition's `download:` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardigannDownloadResolution {
    NotApplicable,
    Resolved(ResolvedDownload),
}

const HTTP_TIMEOUT: Duration = Duration::from_millis(crate::adapters::DEFAULT_SEARCH_TIMEOUT_MS);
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

fn merged_config(parsed: &ParsedDefinition, config: &Value) -> BTreeMap<String, Value> {
    let mut merged = parsed.default_config();
    if let Some(object) = config.as_object() {
        for (key, value) in object {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

fn download_context(
    parsed: &ParsedDefinition,
    config: &Value,
    base_url: Option<&str>,
    download_url: &str,
) -> TemplateContext {
    let mut context = TemplateContext {
        keywords: String::new(),
        config: merged_config(parsed, config),
        query: BTreeMap::new(),
        categories: Vec::new(),
        result: BTreeMap::new(),
        download_uri: BTreeMap::new(),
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

fn origin_of(candidate: &str) -> Option<String> {
    let uri = url::Url::parse(candidate.trim()).ok()?;
    let host = uri.host_str()?.to_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(format!(
        "{host}:{}",
        uri.port_or_known_default().unwrap_or(0)
    ))
}

fn cleartext(candidate: &str) -> bool {
    let Ok(uri) = url::Url::parse(candidate) else {
        return false;
    };
    if uri.scheme() != "http" {
        return false;
    }
    let Some(host) = uri.host_str() else {
        return false;
    };
    !matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]" | "0:0:0:0:0:0:0:1"
    )
}

fn trusted_origins(parsed: &ParsedDefinition, config: &Value) -> HashSet<String> {
    let mut origins: HashSet<String> = parsed
        .links
        .iter()
        .filter_map(|link| origin_of(link))
        .collect();
    let mut templates: Vec<&str> = parsed
        .search
        .paths
        .iter()
        .map(|path| path.path.as_str())
        .collect();
    if let Some(login) = parsed.login_path.as_deref() {
        templates.push(login);
    }
    let context = download_context(parsed, config, None, "");
    for template in templates {
        if !template.contains("{{")
            && !template.starts_with("http://")
            && !template.starts_with("https://")
        {
            continue;
        }
        let rendered = render(template, &context);
        if let Some(origin) = origin_of(&rendered) {
            origins.insert(origin);
        }
    }
    origins
}

fn credential_allowed(parsed: &ParsedDefinition, config: &Value, url: &str) -> bool {
    if cleartext(url) {
        return false;
    }
    let origins = trusted_origins(parsed, config);
    origin_of(url).is_some_and(|origin| origins.contains(&origin))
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
    Ok(credential_allowed(&parsed, &definition.config, url))
}

fn cookie_header_for(
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
) -> Option<String> {
    if cookies.is_empty() || !credential_allowed(parsed, config, url) {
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
    let mut rendered = BTreeMap::new();
    for (key, value) in inputs {
        let raw = value_to_string(value);
        let template = raw.strip_prefix("$raw:").unwrap_or(&raw);
        let value = if template.contains("{{") {
            render(template, context)
        } else {
            template.to_owned()
        };
        if !value.is_empty() {
            rendered.insert(key.clone(), value);
        }
    }
    rendered
}

#[allow(
    clippy::too_many_arguments,
    reason = "the download block request carries the definition, cookies, url, inputs and template context"
)]
async fn raw_request(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
    method: &str,
    inputs: &BTreeMap<String, String>,
    context: &TemplateContext,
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
    request = request.header("User-Agent", DEFAULT_USER_AGENT);
    for (name, values) in &parsed.search.headers {
        for value in values {
            request = request.header(name.clone(), render(value, context));
        }
    }
    if let Some(cookie) = cookie_header_for(parsed, config, cookies, url) {
        request = request.header("Cookie", cookie);
    }
    net.raw(request).await.map_err(map_net_error)
}

#[derive(Debug)]
struct HttpResponse {
    body: String,
}

#[allow(
    clippy::too_many_arguments,
    reason = "the download block request carries the definition, cookies, url, inputs and template context"
)]
async fn fetch_download_response(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    cookies: &[String],
    url: &str,
    method: &str,
    inputs: &BTreeMap<String, String>,
    context: &TemplateContext,
) -> Result<HttpResponse, IndexerError> {
    let mut current = url.to_owned();
    let mut remaining = MAX_DOWNLOAD_HOPS;
    loop {
        if remaining == 0 {
            return Err(IndexerError::search_failed(format!(
                "Too many redirects resolving download URL {current}"
            )));
        }
        let request = raw_request(
            net, parsed, config, cookies, &current, method, inputs, context,
        )
        .await?;
        if (300..400).contains(&request.status) {
            let Some(location) = request.header("location").map(str::to_owned) else {
                return Err(IndexerError::search_failed(format!(
                    "Redirect with no Location header for {current}"
                )));
            };
            if location.starts_with("magnet:") {
                return Ok(HttpResponse { body: location });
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
        return Ok(HttpResponse {
            body: String::from_utf8_lossy(&request.body).into_owned(),
        });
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

fn extract_html(body: &str, field: &FieldSpec, context: &TemplateContext) -> Option<String> {
    let selector = render(field.selector.as_deref().unwrap_or(""), context);
    let selector = selector.trim();
    if selector == ":root" {
        return Some(body.trim().to_owned());
    }
    let (parsed, needles) = html_selector(selector).ok()?;
    let document = Html::parse_document(body);
    let element = document
        .select(&parsed)
        .find(|element| html_matches_needles(element, &needles))?;
    if let Some(attribute) = field.attribute.as_deref() {
        return element.value().attr(attribute).map(str::to_owned);
    }
    Some(element.text().collect::<String>().trim().to_owned())
}

fn extract_json(body: &str, field: &FieldSpec, context: &TemplateContext) -> Option<String> {
    let selector = render(field.selector.as_deref().unwrap_or(""), context);
    let selector = selector.trim();
    if selector.is_empty() || selector == ":root" {
        return Some(body.trim().to_owned());
    }
    let document: Value = serde_json::from_str(body).ok()?;
    let selector = selector.strip_prefix("..").unwrap_or(selector);
    json_navigate(&document, selector)
        .ok()
        .as_ref()
        .and_then(json_value_string)
}

fn apply_selector(
    _parsed: &ParsedDefinition,
    field: &FieldSpec,
    body: &str,
    context: &TemplateContext,
    label: &str,
) -> Result<String, IndexerError> {
    let trimmed = body.trim_start();
    let is_json = (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<Value>(trimmed).is_ok();
    let raw = if is_json {
        extract_json(body, field, context)
    } else {
        extract_html(body, field, context)
    };
    let value = match raw {
        Some(raw) if !field.case.is_empty() => {
            let mut selected = None;
            for (key, mapped) in &field.case {
                let key = render(key, context);
                if key == "*" || raw == key {
                    selected = Some(mapped.clone());
                    break;
                }
            }
            selected
        }
        Some(raw) => Some(raw),
        None if field.optional => field.default.as_ref().map(|value| render(value, context)),
        None => None,
    };
    let Some(value) = value else {
        return Err(IndexerError::search_failed(format!(
            "Cardigann download {label} selector matched nothing"
        )));
    };
    let filtered = apply_filters(value.trim().to_owned(), &field.filters, context);
    let filtered = filtered.trim().to_owned();
    if filtered.is_empty() {
        return Err(IndexerError::search_failed(format!(
            "Cardigann download {label} selector matched an empty value"
        )));
    }
    Ok(filtered)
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
) -> Result<Option<HttpResponse>, IndexerError> {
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
    let response = fetch_download_response(
        net,
        parsed,
        config,
        cookies,
        &url,
        &before.method,
        &inputs,
        context,
    )
    .await?;
    Ok(Some(response))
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
    let infohash = spec
        .infohash
        .as_ref()
        .filter(|infohash| infohash.hash.is_some());
    if infohash.is_none() && spec.selectors.is_empty() {
        return Ok(CardigannDownloadResolution::NotApplicable);
    }
    let absolute = absolutize_download_url(parsed, active_link, download_url)?;
    let context = download_context(parsed, config, active_link, &absolute);
    let before_response =
        run_before(net, parsed, spec, active_link, &context, config, cookies).await?;
    if let Some(infohash) = infohash {
        let source = if infohash.use_before_response {
            before_response.map(|response| response.body)
        } else {
            None
        };
        let body = match source {
            Some(body) => body,
            None => {
                fetch_download_response(
                    net,
                    parsed,
                    config,
                    cookies,
                    &absolute,
                    "get",
                    &BTreeMap::new(),
                    &context,
                )
                .await?
                .body
            }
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
        Some(response) => response.body,
        None => {
            fetch_download_response(
                net,
                parsed,
                config,
                cookies,
                &absolute,
                "get",
                &BTreeMap::new(),
                &context,
            )
            .await?
            .body
        }
    };
    let mut last_error = None;
    for selector in &spec.selectors {
        match apply_selector(parsed, selector, &body, &context, "download link") {
            Ok(link) => {
                if link.starts_with("magnet:") {
                    return Ok(CardigannDownloadResolution::Resolved(
                        ResolvedDownload::Magnet(link),
                    ));
                }
                let resolved = if link.starts_with("http://") || link.starts_with("https://") {
                    link
                } else {
                    let base = base_url(parsed, active_link).unwrap_or_else(|| absolute.clone());
                    url::Url::parse(&format!("{base}/"))
                        .and_then(|base| base.join(&link))
                        .map(|joined| joined.to_string())
                        .unwrap_or(link)
                };
                return Ok(CardigannDownloadResolution::Resolved(
                    ResolvedDownload::Link(resolved),
                ));
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        IndexerError::search_failed("no download selector matched the response")
    }))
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
    let current = config.current();
    let enabled = current
        .typed(&FLARESOLVERR_ENABLED)
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let base_url = current
        .typed(&FLARESOLVERR_URL)
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|value| !value.is_empty());
    let Some(base_url) = base_url.filter(|_| enabled) else {
        return Err("FlareSolverr required but not configured".to_owned());
    };
    let endpoint = crate::admin::flaresolverr_endpoint(&base_url)
        .ok_or_else(|| "FlareSolverr required but not configured".to_owned())?;
    let timeout_ms = current
        .typed(&FLARESOLVERR_TIMEOUT)
        .and_then(|value| value.as_i64())
        .filter(|value| *value > 0)
        .unwrap_or(60_000);
    let max_timeout_ms = current
        .typed(&FLARESOLVERR_MAX_TIMEOUT)
        .and_then(|value| value.as_i64())
        .filter(|value| *value > 0)
        .unwrap_or(120_000);
    let max_concurrent = current
        .typed(&FLARESOLVERR_MAX_CONCURRENT_REQUESTS)
        .and_then(|value| value.as_i64())
        .filter(|value| *value > 0)
        .unwrap_or(1) as usize;
    let gate = gate_for(max_concurrent);
    let wait = Duration::from_millis(u64::try_from(max_timeout_ms).unwrap_or(120_000));
    let _permit = tokio::time::timeout(wait, gate.acquire_owned())
        .await
        .map_err(|_| {
            "FlareSolverr: busy with other indexers; no request slot freed up in time".to_owned()
        })?
        .map_err(|_| "FlareSolverr: request gate closed".to_owned())?;
    let mut body = json!({
        "cmd": "request.get",
        "url": url,
        "maxTimeout": max_timeout_ms,
    });
    if !cookies.is_empty() {
        body["cookies"] = json!(cookies);
    }
    let receive_timeout = Duration::from_millis(
        u64::try_from(timeout_ms.max(max_timeout_ms + 10_000)).unwrap_or(130_000),
    );
    let reply = net
        .post_json(&endpoint, &body, receive_timeout)
        .await
        .map_err(|error| format!("FlareSolverr error: {error}"))?;
    let response_body = reply.body;
    if response_body.get("status").and_then(Value::as_str) == Some("ok") {
        let solved = response_body
            .pointer("/solution/response")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if solved.is_empty() {
            return Err("Empty response from FlareSolverr".to_owned());
        }
        return Ok(solved);
    }
    let message = response_body
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unexpected response");
    let summary = message
        .split('\n')
        .next()
        .unwrap_or(message)
        .trim()
        .trim_start_matches("Error: Error solving the challenge. Message: ")
        .trim()
        .to_owned();
    if reply.status == 200 || reply.status == 500 {
        Err(format!("FlareSolverr: {summary}"))
    } else {
        Err(format!("FlareSolverr error: HTTP {}", reply.status))
    }
}

fn gate_for(limit: usize) -> Arc<tokio::sync::Semaphore> {
    static GATES: LazyLock<Mutex<HashMap<usize, Arc<tokio::sync::Semaphore>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    GATES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(limit.max(1))
        .or_insert_with(|| Arc::new(tokio::sync::Semaphore::new(limit.max(1))))
        .clone()
}
