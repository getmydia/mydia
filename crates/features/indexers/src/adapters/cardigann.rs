//! Built-in Cardigann adapter (`Mydia.Indexers.Adapter.Cardigann`).
//!
//! SIMPLIFIED(integration:indexer:cardigann): login/post-login flows,
//! FlareSolverr clearance, the Prowlarr wasm engine and charset conversion are
//! not implemented.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use mydia_net::{Client, Method, RawReply, RawRequest};
use serde_json::Value;

use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, DEFAULT_SEARCH_TIMEOUT_MS,
    SearchCapabilities, SearchMode, SearchOptions,
};
use crate::cardigann::result::parse_results;
use crate::cardigann::template::{render, try_render, try_render_encoded};
use crate::cardigann::{
    ParsedDefinition, build_context, has_mode, matching_search_paths, value_to_string,
};
use crate::error::IndexerError;
use crate::model::SearchResult;

/// The desktop Chrome user agent Cardigann sends when a definition declares no
/// user-agent header (`RequestHeaders.@default_user_agent`).
pub const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36";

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
    // Links.encode_path_text/1: keep URI.char_unescaped? characters and '%'.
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
                    | '#'
                    | '['
                    | ']'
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
    let mut has_user_agent = false;
    for (name, values) in &definition.search.headers {
        if name.eq_ignore_ascii_case("user-agent") {
            has_user_agent = true;
        }
        for value in values {
            headers.push((name.clone(), render(value, ctx)));
        }
    }
    if !has_user_agent {
        headers.insert(0, ("User-Agent".to_owned(), DEFAULT_USER_AGENT.to_owned()));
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
    let allow_empty = definition.search.allow_empty_inputs;
    merged
        .into_iter()
        .filter_map(|(key, value)| {
            let raw = value_to_string(&value);
            let template = raw.strip_prefix("$raw:").unwrap_or(&raw);
            let rendered = if template.contains("{{") {
                if let Some(rendered) = try_render(template, ctx) {
                    rendered
                } else {
                    tracing::warn!(
                        definition = %definition.id,
                        input = %key,
                        "Cardigann input did not render and was omitted"
                    );
                    return None;
                }
            } else {
                template.to_owned()
            };
            if rendered.is_empty() && !allow_empty {
                return None;
            }
            Some((key, rendered))
        })
        .collect()
}

static CARDIGANN_THROTTLE: LazyLock<Mutex<HashMap<String, tokio::time::Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// `CardigannSearchEngine.apply_rate_limit/2`: spaces requests to one
/// definition by its `requestDelay`. Slots are reserved atomically so
/// concurrent callers queue `delay` apart instead of all sleeping the same
/// interval; the first call returns immediately.
async fn throttle_definition(definition_id: &str, delay_ms: Option<u64>) {
    let Some(delay) = delay_ms.filter(|delay| *delay > 0) else {
        return;
    };
    let slot = {
        let mut guard = CARDIGANN_THROTTLE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = tokio::time::Instant::now();
        let next = guard.get(definition_id).copied().unwrap_or(now);
        let slot = next.max(now);
        guard.insert(
            definition_id.to_owned(),
            slot + Duration::from_millis(delay),
        );
        slot
    };
    let wait = slot.saturating_duration_since(tokio::time::Instant::now());
    if !wait.is_zero() {
        tokio::time::sleep(wait).await;
    }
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
    let rendered_path = try_render_encoded(&path.path, ctx)
        .ok_or_else(|| IndexerError::search_failed("Search path failed to render"))?;
    for candidate in base_candidates {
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
        let follow_redirect = path.follow_redirect.unwrap_or(definition.follow_redirect);
        if !follow_redirect {
            req = req.no_redirects();
        }
        for (name, value) in request_headers(definition, config, ctx) {
            req = req.header(name, value);
        }
        throttle_definition(&definition.id, definition.request_delay_ms).await;
        match net.raw(req).await {
            Ok(reply) => {
                let body = String::from_utf8_lossy(&reply.body).into_owned();
                if cloudflare_challenge(reply.status, &body) {
                    let error = IndexerError::ConnectionFailed(
                        "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
                            .to_owned(),
                    );
                    if is_retryable(&error) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
                let error = match reply.status {
                    200 => {
                        if let Some(title) = block_page_fingerprint(&body)
                            && !row_selector_has_rows(definition, &body)
                        {
                            last_error = Some(IndexerError::search_failed(format!(
                                "Blocked page: {title}"
                            )));
                            continue;
                        }
                        let promoted = (candidate != first_tried).then(|| candidate.clone());
                        let _ = promoted;
                        return Ok((reply, candidate.clone()));
                    }
                    429 => {
                        return Err(IndexerError::rate_limited(
                            "Rate limit exceeded",
                            retry_after(reply.header("retry-after")),
                            None,
                            None,
                        ));
                    }
                    301..=399 => IndexerError::search_failed(redirect_message(
                        reply.status,
                        reply.header("location"),
                    )),
                    401 | 403 => IndexerError::ConnectionFailed("Authentication failed".to_owned()),
                    status if status >= 500 => IndexerError::search_failed_status(
                        format!("Server error: HTTP {status}"),
                        status,
                    ),
                    status => IndexerError::search_failed_status(format!("HTTP {status}"), status),
                };
                if is_retryable(&error) {
                    last_error = Some(error);
                    continue;
                }
                return Err(error);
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
            message,
            tracker_status,
        } => {
            tracker_status.is_some_and(|status| status == 404 || status >= 500)
                || message.contains("Blocked page:")
                || message.contains("Redirected (HTTP 3")
                || message.contains("Server error: HTTP 5")
                || message.contains("HTTP 404")
        }
        _ => false,
    }
}

fn redirect_message(status: u16, location: Option<&str>) -> String {
    let suffix = match location {
        Some(location) => format!(" to {location}"),
        None => " with no Location header".to_owned(),
    };
    format!("Redirected (HTTP {status}){suffix} and the redirect was not followed")
}

const CHALLENGE_TITLES: [&str; 4] = [
    "<title>Just a moment...</title>",
    "<title>Attention Required! | Cloudflare</title>",
    "<title>Please Wait... | Cloudflare</title>",
    "<title>DDoS-Guard</title>",
];

/// `CardigannSearchEngine.cloudflare_challenge?/1`: generic indicators only
/// count for 403/503; a 200 page is a challenge only with an interstitial
/// `<title>`.
fn cloudflare_challenge(status: u16, body: &str) -> bool {
    match status {
        403 => {
            let indicators = [
                "cf-browser-verification",
                "cf_clearance",
                "Cloudflare",
                "cloudflare",
                "challenge-platform",
                "jschl-answer",
                "cf-chl-bypass",
                "ddos-guard",
                "DDoS-Guard",
            ];
            indicators.iter().any(|indicator| body.contains(indicator)) || challenge_title(body)
        }
        503 => body.contains("Cloudflare") || body.contains("cloudflare") || challenge_title(body),
        _ => challenge_title(body),
    }
}

fn challenge_title(body: &str) -> bool {
    CHALLENGE_TITLES.iter().any(|title| body.contains(title))
}

/// `Cardigann.BlockPage.fingerprint/1`: the `<title>` when the page is an ISP
/// block, parked or for-sale notice.
fn block_page_fingerprint(body: &str) -> Option<String> {
    static TITLE_RE: LazyLock<Option<regex::Regex>> =
        LazyLock::new(|| regex::Regex::new(r"(?is)<title[^>]*>(.*?)</title>").ok());
    static MARKERS: LazyLock<Option<regex::Regex>> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)website is blocked|site (?:has been|is) blocked|(?:domain|website|site) (?:is )?for sale|domain (?:is )?parked|buy this domain",
        )
        .ok()
    });
    let title = TITLE_RE.as_ref()?.captures(body)?.get(1)?.as_str().trim();
    let markers = MARKERS.as_ref()?;
    markers.is_match(title).then(|| title.to_owned())
}

/// `Cardigann.BlockPage.no_rows?/2`: whether the definition's row selector
/// matches anything in `body`. An unparseable selector counts as no rows.
fn row_selector_has_rows(definition: &ParsedDefinition, body: &str) -> bool {
    let selector = definition.search.rows.selector.trim();
    if selector.is_empty() {
        return false;
    }
    match scraper::Selector::parse(selector) {
        Ok(selector) => scraper::Html::parse_document(body)
            .select(&selector)
            .next()
            .is_some(),
        Err(_) => false,
    }
}

fn retry_after(header: Option<&str>) -> Option<u64> {
    super::newznab::retry_after_ms(header)
}

fn invalid_release_reason(result: &SearchResult) -> Option<&'static str> {
    if !matches!(result.category, Some(category) if category > 0) {
        return Some("no_category");
    }
    if result.size <= 0 {
        return Some("no_size");
    }
    None
}

/// `AdapterSupport.drop_invalid_releases/3`: outside an interactive search, a
/// release with no mapped category or no size is dropped.
fn drop_invalid_releases(
    results: Vec<SearchResult>,
    interactive: bool,
    indexer_name: &str,
) -> Vec<SearchResult> {
    if interactive {
        return results;
    }
    let total = results.len();
    let mut dropped: Vec<(String, &'static str)> = Vec::new();
    let mut kept = Vec::with_capacity(total);
    for result in results {
        if let Some(reason) = invalid_release_reason(&result) {
            dropped.push((result.title, reason));
        } else {
            kept.push(result);
        }
    }
    if dropped.is_empty() {
        return kept;
    }
    let mut counts: std::collections::BTreeMap<&'static str, usize> =
        std::collections::BTreeMap::new();
    for (title, reason) in &dropped {
        tracing::debug!(
            indexer = indexer_name,
            title = %title,
            reason = reason,
            "Cardigann dropped invalid release"
        );
        *counts.entry(reason).or_insert(0) += 1;
    }
    let summary = counts
        .iter()
        .map(|(reason, count)| format!("{reason}: {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    let dropped_count = dropped.len();
    if dropped_count == total {
        tracing::warn!(
            "{indexer_name} dropped all {total} releases ({summary}) as invalid outside a manual search; the definition's category mappings may be stale"
        );
    } else {
        tracing::warn!(
            "{indexer_name} dropped {dropped_count} of {total} releases ({summary}) as invalid outside a manual search"
        );
    }
    kept
}

/// `AdapterSupport.apply_search_filters/2`.
fn apply_search_filters(results: Vec<SearchResult>, opts: &SearchOptions) -> Vec<SearchResult> {
    let results = match opts.min_seeders {
        Some(min_seeders) if min_seeders > 0 => results
            .into_iter()
            .filter(|result| result.seeders.is_none_or(|seeders| seeders >= min_seeders))
            .collect(),
        _ => results,
    };
    let results = match opts.min_size {
        Some(min_size) => results
            .into_iter()
            .filter(|result| result.size >= min_size)
            .collect(),
        None => results,
    };
    let results = match opts.max_size {
        Some(max_size) => results
            .into_iter()
            .filter(|result| result.size <= max_size)
            .collect(),
        None => results,
    };
    match opts.limit {
        Some(limit) if limit >= 0 => results
            .into_iter()
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect(),
        _ => results,
    }
}

fn filter_results(
    results: Vec<SearchResult>,
    opts: &SearchOptions,
    indexer_name: &str,
) -> Vec<SearchResult> {
    let results = drop_invalid_releases(results, opts.interactive, indexer_name);
    apply_search_filters(results, opts)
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
            results: filter_results(results, opts, &config.name),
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
        results: filter_results(results, opts, &config.name),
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
    let opts = SearchOptions {
        interactive: true,
        ..SearchOptions::default()
    };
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
