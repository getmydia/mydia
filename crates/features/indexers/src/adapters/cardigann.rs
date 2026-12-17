//! Built-in Cardigann adapter (`Mydia.Indexers.Adapter.Cardigann`).
//!
//! SIMPLIFIED(integration:indexer:cardigann): login/post-login flows,
//! FlareSolverr clearance, the Prowlarr wasm engine and charset conversion are
//! not implemented. GET search paths send rendered inputs as query parameters
//! and `method: post` paths send them as a form body.

use std::time::Duration;

use mydia_net::{Client, Method, RawReply, RawRequest};
use serde_json::Value;

use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, DEFAULT_SEARCH_TIMEOUT_MS,
    SearchCapabilities, SearchMode, SearchOptions,
};
use crate::cardigann::result::parse_results;
use crate::cardigann::template::render;
use crate::cardigann::{
    ParsedDefinition, build_context, has_mode, matching_search_paths, value_to_string,
};
use crate::error::IndexerError;
use crate::model::SearchResult;

/// Per-definition adapter configuration.
#[derive(Debug, Clone)]
pub struct CardigannConfig {
    pub name: String,
    pub config: Value,
    pub active_link: Option<String>,
    pub timeout_ms: u64,
}

impl CardigannConfig {
    pub fn new(name: impl Into<String>, config: Option<Value>) -> Self {
        Self {
            name: name.into(),
            config: config.unwrap_or(Value::Null),
            active_link: None,
            timeout_ms: DEFAULT_SEARCH_TIMEOUT_MS,
        }
    }
}

/// Outcome of one Cardigann search: results and the mirror that answered when
/// failover chose a different one.
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub results: Vec<SearchResult>,
    pub promoted_link: Option<String>,
}

pub fn capabilities(definition: &ParsedDefinition) -> Capabilities {
    let categories = definition
        .caps
        .category_mappings
        .iter()
        .filter_map(|mapping| {
            let id = mapping
                .id
                .as_deref()
                .and_then(|id| id.parse::<i32>().ok())
                .or_else(|| {
                    mapping
                        .cat
                        .as_deref()
                        .and_then(crate::category::category_id_from_name)
                })?;
            Some(CapabilitiesCategory {
                id,
                name: mapping
                    .desc
                    .clone()
                    .or_else(|| mapping.cat.clone())
                    .unwrap_or_else(|| "Unknown".to_owned()),
            })
        })
        .collect();
    Capabilities {
        searching: SearchCapabilities {
            search: SearchMode {
                available: true,
                supported_params: vec!["q".to_owned()],
            },
            tv_search: SearchMode {
                available: has_mode(definition, &["tv-search", "tvsearch"]),
                supported_params: vec!["q".to_owned(), "season".to_owned(), "ep".to_owned()],
            },
            movie_search: SearchMode {
                available: has_mode(definition, &["movie-search", "moviesearch"]),
                supported_params: vec!["q".to_owned(), "imdbid".to_owned(), "tmdbid".to_owned()],
            },
        },
        categories,
    }
}

fn encode_path_text(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        let ch = byte as char;
        let keep = ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '-' | '_'
                    | '.'
                    | '~'
                    | '/'
                    | ':'
                    | '@'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '%'
                    | '?'
            );
        if keep {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn join_url(base: &str, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_owned();
    }
    let encoded = encode_path_text(path);
    if encoded.starts_with('/') {
        format!("{}{}", base.trim_end_matches('/'), encoded)
    } else {
        format!("{}/{}", base.trim_end_matches('/'), encoded)
    }
}

fn candidates(definition: &ParsedDefinition, active_link: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(active) = active_link.map(str::trim).filter(|a| !a.is_empty()) {
        out.push(active.trim_end_matches('/').to_owned());
    }
    for link in definition.link_candidates() {
        if !out.contains(&link) {
            out.push(link);
        }
    }
    out
}

fn request_headers(
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    ctx: &crate::cardigann::TemplateContext,
) -> Vec<(String, String)> {
    let mut headers = vec![(
        "Accept".to_owned(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_owned(),
    )];
    let encoding = definition.encoding.trim();
    if !(encoding.eq_ignore_ascii_case("utf-8") || encoding.eq_ignore_ascii_case("utf8")) {
        headers.push((
            "Accept-Charset".to_owned(),
            format!("{};q=0.9,*/*;q=0.8", definition.encoding),
        ));
    }
    for (name, values) in &definition.search.headers {
        for value in values {
            headers.push((name.clone(), render(value, ctx)));
        }
    }
    if let Some(cookie) = config.config.get("cookie").and_then(Value::as_str)
        && !cookie.is_empty()
    {
        headers.push(("Cookie".to_owned(), cookie.to_owned()));
    }
    headers
}

fn build_inputs(
    definition: &ParsedDefinition,
    path: &crate::cardigann::SearchPath,
    ctx: &crate::cardigann::TemplateContext,
) -> Vec<(String, String)> {
    let mut merged: std::collections::BTreeMap<String, serde_yaml::Value> = if path.inherit_inputs {
        definition.search.inputs.clone()
    } else {
        std::collections::BTreeMap::new()
    };
    for (key, value) in &path.inputs {
        merged.insert(key.clone(), value.clone());
    }
    merged
        .into_iter()
        .map(|(key, value)| {
            let raw = value_to_string(&value);
            let rendered = if raw.contains("{{") {
                render(&raw, ctx)
            } else {
                raw
            };
            (key, rendered)
        })
        .filter(|(key, value)| !(key.is_empty() && value.is_empty()))
        .collect()
}

async fn execute_on_candidates(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    base_candidates: &[String],
    path: &crate::cardigann::SearchPath,
    ctx: &crate::cardigann::TemplateContext,
    first_tried: &str,
) -> Result<(RawReply, String), IndexerError> {
    let timeout = Duration::from_millis(config.timeout_ms.max(1));
    let mut last_error = None;
    for candidate in base_candidates {
        let rendered_path = render(&path.path, ctx);
        let url = join_url(candidate, &rendered_path);
        let inputs = build_inputs(definition, path, ctx);
        let is_post = path.method.trim().eq_ignore_ascii_case("post");
        let mut req = if is_post {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in inputs {
                form.append_pair(&key, &value);
            }
            RawRequest::method(Method::Post, url, timeout).raw_body(
                form.finish().into_bytes(),
                Some("application/x-www-form-urlencoded"),
            )
        } else {
            let mut req = RawRequest::get(url, timeout);
            for (key, value) in inputs {
                req = req.query(key, value);
            }
            req
        };
        for (name, value) in request_headers(definition, config, ctx) {
            req = req.header(name, value);
        }
        match net.raw(req).await {
            Ok(reply) => {
                if reply.status == 429 {
                    return Err(IndexerError::rate_limited(
                        "Rate limit exceeded",
                        retry_after(reply.header("retry-after")),
                        None,
                        None,
                    ));
                }
                if reply.status != 200 {
                    let body = String::from_utf8_lossy(&reply.body);
                    let error = if is_block_page(reply.status, &body) {
                        IndexerError::ConnectionFailed(
                            "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
                                .to_owned(),
                        )
                    } else {
                        IndexerError::search_failed_status(
                            format!("HTTP {}", reply.status),
                            reply.status,
                        )
                    };
                    if is_retryable(&error) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
                let body = String::from_utf8_lossy(&reply.body).into_owned();
                if is_block_page(200, &body) {
                    last_error = Some(IndexerError::ConnectionFailed(
                        "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
                            .to_owned(),
                    ));
                    continue;
                }
                let promoted = (candidate != first_tried).then(|| candidate.clone());
                let _ = promoted;
                return Ok((reply, candidate.clone()));
            }
            Err(error) => {
                let mapped = match error {
                    mydia_net::NetError::ProxyUnavailable => IndexerError::ConnectionFailed(
                        "the outbound proxy is unavailable".to_owned(),
                    ),
                    other => {
                        let text = other.to_string();
                        if text.contains("timed out") || text.contains("timeout") {
                            IndexerError::Timeout("Request timeout".to_owned())
                        } else {
                            IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
                        }
                    }
                };
                last_error = Some(mapped);
            }
        }
    }
    Err(last_error
        .unwrap_or_else(|| IndexerError::ConnectionFailed("No reachable base URL".to_owned())))
}

fn is_retryable(error: &IndexerError) -> bool {
    match error {
        IndexerError::ConnectionFailed(_) | IndexerError::Timeout(_) => true,
        IndexerError::SearchFailed {
            tracker_status: Some(status),
            ..
        } => *status == 404 || *status >= 500 || *status == 403,
        _ => false,
    }
}

fn is_block_page(status: u16, body: &str) -> bool {
    if status != 200 && status != 403 && status != 503 {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    let indicators = [
        "cf-browser-verification",
        "cf_clearance",
        "cloudflare",
        "challenge-platform",
        "jschl-answer",
        "ddos-guard",
        "just a moment...",
        "attention required!",
    ];
    indicators.iter().any(|i| lower.contains(i))
}

fn retry_after(header: Option<&str>) -> Option<u64> {
    super::newznab::retry_after_ms(header)
}

/// Search a Cardigann definition over HTTP.
pub async fn search_defined(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    query: &str,
    opts: &SearchOptions,
) -> Result<SearchOutcome, IndexerError> {
    let categories = if opts.categories.is_empty() {
        Vec::new()
    } else {
        opts.categories.clone()
    };
    let paths = matching_search_paths(definition, &categories);
    let first_path = paths
        .first()
        .ok_or_else(|| IndexerError::InvalidConfig("No search path configured".to_owned()))?;
    let base_candidates = candidates(definition, config.active_link.as_deref());
    if base_candidates.is_empty() {
        return Err(IndexerError::search_failed("No base URL configured"));
    }
    let first_tried = base_candidates[0].clone();
    let ctx = build_context(
        definition,
        query,
        &config.config,
        opts.season,
        opts.episode,
        opts.imdb_id.as_deref(),
        opts.tmdb_id,
        opts.tvdb_id,
        &categories,
        Some(&first_tried),
    );

    let (first_reply, used_base) = execute_on_candidates(
        net,
        definition,
        config,
        &base_candidates,
        first_path,
        &ctx,
        &first_tried,
    )
    .await?;
    let promoted_link = (used_base != first_tried).then(|| used_base.clone());
    let parse_ctx = build_context(
        definition,
        query,
        &config.config,
        opts.season,
        opts.episode,
        opts.imdb_id.as_deref(),
        opts.tmdb_id,
        opts.tvdb_id,
        &categories,
        Some(&used_base),
    );
    let first_body = decode_body(&first_reply, &definition.encoding);
    let mut results = parse_results(
        definition,
        &first_body,
        &config.name,
        &used_base,
        first_path,
        &parse_ctx,
    )?;
    if results.is_empty() || paths.len() <= 1 {
        return Ok(SearchOutcome {
            results,
            promoted_link,
        });
    }
    let pinned = vec![used_base.clone()];
    let mut seen_guids: std::collections::HashSet<String> = results
        .iter()
        .filter_map(|r| r.guid.clone().or_else(|| Some(r.download_url.clone())))
        .collect();
    for path in paths.iter().skip(1) {
        let ctx = build_context(
            definition,
            query,
            &config.config,
            opts.season,
            opts.episode,
            opts.imdb_id.as_deref(),
            opts.tmdb_id,
            opts.tvdb_id,
            &categories,
            Some(&used_base),
        );
        let Ok((reply, _)) =
            execute_on_candidates(net, definition, config, &pinned, path, &ctx, &used_base).await
        else {
            break;
        };
        let body = decode_body(&reply, &definition.encoding);
        let Ok(page_results) =
            parse_results(definition, &body, &config.name, &used_base, path, &ctx)
        else {
            break;
        };
        if page_results.is_empty() {
            break;
        }
        for result in page_results {
            let key = result
                .guid
                .clone()
                .unwrap_or_else(|| result.download_url.clone());
            if seen_guids.insert(key) {
                results.push(result);
            }
        }
    }
    Ok(SearchOutcome {
        results,
        promoted_link,
    })
}

fn decode_body(reply: &RawReply, encoding: &str) -> String {
    // SIMPLIFIED(cardigann): non-UTF-8 definitions are lossily decoded as
    // UTF-8; Elixir transcodes Windows-1251 and other charsets.
    if encoding.trim().is_empty()
        || encoding.eq_ignore_ascii_case("utf-8")
        || encoding.eq_ignore_ascii_case("utf8")
    {
        String::from_utf8_lossy(&reply.body).into_owned()
    } else {
        String::from_utf8_lossy(&reply.body).into_owned()
    }
}

/// Probe a Cardigann definition's connection (`CardigannHealthCheck`).
pub async fn test_defined(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
) -> Result<ConnectionInfo, IndexerError> {
    let base_candidates = candidates(definition, config.active_link.as_deref());
    if base_candidates.is_empty() {
        return Err(IndexerError::InvalidConfig(
            "No base URL configured in definition".to_owned(),
        ));
    }
    let timeout = Duration::from_millis(config.timeout_ms.max(1));
    let mut reachable = None;
    for candidate in &base_candidates {
        let mut req = RawRequest::get(candidate.clone(), timeout);
        if let Some(cookie) = config.config.get("cookie").and_then(Value::as_str)
            && !cookie.is_empty()
        {
            req = req.header("Cookie", cookie);
        }
        match net.raw(req).await {
            Ok(reply) if (200..400).contains(&reply.status) => {
                reachable = Some(candidate.clone());
                break;
            }
            Ok(reply) if reply.status == 429 => {
                return Err(IndexerError::rate_limited(
                    "Homepage answered HTTP 429",
                    retry_after(reply.header("retry-after")),
                    None,
                    None,
                ));
            }
            _ => continue,
        }
    }
    let Some(base) = reachable else {
        return Err(IndexerError::ConnectionFailed(
            "No reachable base URL".to_owned(),
        ));
    };
    let probe_query = if has_mode(definition, &["movie-search", "moviesearch"]) {
        "The Matrix"
    } else if has_mode(definition, &["tv-search", "tvsearch"]) {
        "Breaking Bad"
    } else {
        "ubuntu"
    };
    let opts = SearchOptions::default();
    let mut probe_config = config.clone();
    probe_config.active_link = Some(base);
    search_defined(net, definition, &probe_config, probe_query, &opts).await?;
    Ok(ConnectionInfo {
        name: definition.name.clone(),
        version: String::new(),
        app_name: None,
        r#type: Some(definition.kind.clone()),
        language: Some(definition.language.clone()),
        indexer_id: Some(definition.id.clone()),
    })
}

/// Adapter-compatible search entry point for a stored definition.
pub async fn search_with_adapter_config(
    net: &Client,
    config: &AdapterConfig,
    definition: &ParsedDefinition,
    query: &str,
    opts: &SearchOptions,
) -> Result<Vec<SearchResult>, IndexerError> {
    let cardigann_config = CardigannConfig {
        name: config.name.clone(),
        config: Value::Null,
        active_link: None,
        timeout_ms: config.timeout_ms,
    };
    Ok(
        search_defined(net, definition, &cardigann_config, query, opts)
            .await?
            .results,
    )
}
