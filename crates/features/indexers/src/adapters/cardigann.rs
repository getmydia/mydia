//! Built-in Cardigann adapter (`Mydia.Indexers.Adapter.Cardigann`).
//!
//! SIMPLIFIED(integration:indexer:cardigann): the Prowlarr wasm engine and
//! charset conversion are not implemented.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use mydia_config::ConfigHandle;
use mydia_net::{Client, Method, RawReply, RawRequest};
use serde_json::Value;

use super::{
    AdapterConfig, Capabilities, CapabilitiesCategory, ConnectionInfo, DEFAULT_SEARCH_TIMEOUT_MS,
    SearchCapabilities, SearchMode, SearchOptions,
};
use crate::cardigann::flaresolverr::{self, FlareSolverrSettings, SolveRequest, SolvedResponse};
use crate::cardigann::login::{logged_out_error, logged_out_reply};
use crate::cardigann::result::parse_results;
use crate::cardigann::scope;
use crate::cardigann::session::SessionManager;
use crate::cardigann::template::{render, try_render, try_render_encoded};
use crate::cardigann::{
    ParsedDefinition, build_context, has_mode, matching_search_paths, value_to_string,
};
use crate::entities::cardigann_definitions;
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
    /// Login session cookies to send with the search (`user_config.cookies`).
    pub cookies: Vec<String>,
    /// FlareSolverr clearance options; absent when none are configured.
    pub flaresolverr: Option<FlareSolverrOptions>,
}

/// The receive timeout every Cardigann request is capped at
/// (`SearchRequest.@default_receive_timeout`).
pub const RECEIVE_TIMEOUT_CAP_MS: u64 = 30_000;

/// `SearchRequest.receive_timeout/1`: the receive timeout a Cardigann request
/// gets, the caller's timeout capped at 30 s.
// SIMPLIFIED(integration:indexer:cardigann): Elixir also caps the connect phase
// at 10 s (`SearchRequest.connect_timeout/1`). `mydia_net::RawRequest` carries
// one total timeout and reqwest exposes a connect timeout only per client, so
// a Cardigann request's connect phase shares its receive timeout.
pub fn request_timeout_ms(configured_ms: u64) -> u64 {
    configured_ms.clamp(1, RECEIVE_TIMEOUT_CAP_MS)
}

/// The time a multi-page search may spend on its later pages, measured from the
/// search's start (`Adapter.Cardigann.@paging_budget_ms`). A search killed by
/// its own deadline loses page 1's rows too, so a slow site returns the pages
/// it has.
pub const PAGING_BUDGET_MS: u64 = 15_000;

/// `Adapter.Cardigann.paging_deadline/0`: when a search's later pages stop.
fn paging_deadline() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_millis(PAGING_BUDGET_MS)
}

/// `SearchPages.remaining_ms/1`: the paging budget a page may still spend, or
/// `None` once it is spent.
fn remaining_paging_budget(deadline: tokio::time::Instant) -> Option<Duration> {
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    (!remaining.is_zero()).then_some(remaining)
}

impl CardigannConfig {
    pub fn new(name: impl Into<String>, config: Option<Value>) -> Self {
        Self {
            name: name.into(),
            config: config.unwrap_or(Value::Null),
            active_link: None,
            timeout_ms: DEFAULT_SEARCH_TIMEOUT_MS,
            cookies: Vec::new(),
            flaresolverr: None,
        }
    }

    /// The config of one stored definition: its saved settings, active link,
    /// the session cookies the caller resolved and the FlareSolverr options its
    /// row and the settings give it. A stored definition searches with
    /// `DEFAULT_SEARCH_TIMEOUT_MS`; [`CardigannConfig::request_timeout`] caps
    /// what a request may wait for.
    pub fn for_stored_definition(
        model: &cardigann_definitions::Model,
        config: &ConfigHandle,
        cookies: Vec<String>,
    ) -> Self {
        Self {
            name: model.name.clone(),
            config: model
                .config
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .unwrap_or(Value::Null),
            active_link: model.active_link.clone(),
            timeout_ms: DEFAULT_SEARCH_TIMEOUT_MS,
            cookies,
            flaresolverr: Some(FlareSolverrOptions::for_definition(model, config)),
        }
    }

    /// `SearchRequest.receive_timeout/1`: the receive timeout this config's
    /// requests use.
    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(request_timeout_ms(self.timeout_ms))
    }
}

/// The FlareSolverr clearance options of one definition
/// (`AdapterSupport.build_flaresolverr_opts/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlareSolverrOptions {
    /// `CardigannDefinition.use_flaresolverr?/1`: the definition opts in.
    pub definition_enabled: bool,
    pub settings: FlareSolverrSettings,
}

impl FlareSolverrOptions {
    pub fn for_definition(model: &cardigann_definitions::Model, config: &ConfigHandle) -> Self {
        Self {
            definition_enabled: use_flaresolverr(model),
            settings: FlareSolverrSettings::from_config(config),
        }
    }
}

/// `CardigannDefinition.use_flaresolverr?/1`.
pub fn use_flaresolverr(model: &cardigann_definitions::Model) -> bool {
    model.flaresolverr_required.unwrap_or(false) && model.flaresolverr_enabled.unwrap_or(true)
}

/// Outcome of one Cardigann search: results, the mirror that answered when
/// failover chose a different one, whether a Cloudflare challenge was solved
/// and whether the tracker answered as a logged-out visitor.
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub results: Vec<SearchResult>,
    pub promoted_link: Option<String>,
    pub flaresolverr_required: bool,
    pub logged_out: bool,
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

/// How many mirrors one search tries before giving up (`@max_search_candidates`).
const MAX_SEARCH_CANDIDATES: usize = 3;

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

fn search_candidates(definition: &ParsedDefinition, active_link: Option<&str>) -> Vec<String> {
    let mut out = candidates(definition, active_link);
    out.truncate(MAX_SEARCH_CANDIDATES);
    out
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
pub(crate) async fn throttle_definition(definition_id: &str, delay_ms: Option<u64>) {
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

fn now_seconds() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Whether the definition's own `cookie` header is built from the operator's
/// settings (`RequestHeaders.credential_cookie?/1`).
fn credential_cookie(definition: &ParsedDefinition) -> bool {
    definition
        .search
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("cookie"))
        .flat_map(|(_, values)| values.iter())
        .any(|value| value.contains(".Config"))
}

/// The session cookies that may ride a request to `url`, and whether any were
/// attached (`Cardigann.SessionCookies.pairs/4`).
fn session_pairs(
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    url: &str,
) -> (Vec<String>, bool) {
    if config.cookies.is_empty() {
        return (Vec::new(), false);
    }
    if !scope::credential_allowed(definition, &config.config, url) {
        tracing::warn!(
            indexer = %config.name,
            url = %url,
            "Cardigann: withholding session cookies from a URL that is not a trusted https host of this definition. Searching anonymously."
        );
        return (Vec::new(), false);
    }
    let pairs: Vec<String> = config
        .cookies
        .iter()
        .map(|cookie| cookie.trim().to_owned())
        .filter(|cookie| !cookie.is_empty())
        .collect();
    let attached = !pairs.is_empty();
    (pairs, attached)
}

struct BuiltHeaders {
    headers: Vec<(String, String)>,
    clearance_attached: bool,
}

/// Builds the header list for a request to `url`
/// (`Cardigann.RequestHeaders.build/3`): the definition's own headers, the
/// session cookies the caller allowed and a cached clearance for the host.
fn build_headers(
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    ctx: &crate::cardigann::TemplateContext,
    url: &str,
    session: &[String],
) -> BuiltHeaders {
    let clearance = flaresolverr::clearance_lookup(url, now_seconds());
    let mut headers = vec![(
        "Accept".to_owned(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_owned(),
    )];
    let encoding = definition.encoding.trim();
    if !(encoding.eq_ignore_ascii_case("utf-8") || encoding.eq_ignore_ascii_case("utf8")) {
        headers.push((
            "Accept-Charset".to_owned(),
            format!("{encoding};q=0.9,*/*;q=0.8"),
        ));
    }
    let mut defined_ua = None;
    let mut defined_cookies = Vec::new();
    if let Some(cookie) = config
        .config
        .get("cookie")
        .and_then(Value::as_str)
        .filter(|cookie| !cookie.is_empty())
    {
        defined_cookies.push(cookie.to_owned());
    }
    for (name, values) in &definition.search.headers {
        for value in values {
            let rendered = render(value, ctx);
            if name.eq_ignore_ascii_case("user-agent") {
                defined_ua = Some(rendered);
            } else if name.eq_ignore_ascii_case("cookie") {
                defined_cookies.push(rendered);
            } else {
                headers.push((name.clone(), rendered));
            }
        }
    }
    // A solved clearance is bound to the user-agent that solved it, so it wins.
    let user_agent = clearance
        .as_ref()
        .and_then(|clearance| clearance.user_agent.clone())
        .or(defined_ua)
        .unwrap_or_else(|| DEFAULT_USER_AGENT.to_owned());
    headers.insert(0, ("User-Agent".to_owned(), user_agent));
    let clearance_pairs: Vec<String> = clearance
        .as_ref()
        .map(|clearance| {
            clearance
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect()
        })
        .unwrap_or_default();
    let clearance_attached = !clearance_pairs.is_empty();
    let mut cookie_parts = defined_cookies;
    cookie_parts.extend(session.iter().cloned());
    cookie_parts.extend(clearance_pairs);
    if !cookie_parts.is_empty() {
        headers.push(("Cookie".to_owned(), cookie_parts.join("; ")));
    }
    BuiltHeaders {
        headers,
        clearance_attached,
    }
}

fn map_net_error(error: mydia_net::NetError) -> IndexerError {
    match error {
        mydia_net::NetError::ProxyUnavailable => {
            IndexerError::ConnectionFailed("the outbound proxy is unavailable".to_owned())
        }
        other => {
            let text = other.to_string();
            if text.contains("timed out") || text.contains("timeout") {
                IndexerError::Timeout("Request timeout".to_owned())
            } else {
                IndexerError::ConnectionFailed(format!("Connection failed: {text}"))
            }
        }
    }
}

/// Sends one search request with the definition's headers, session cookies and
/// clearance, after the definition's `requestDelay`. Returns whether session
/// cookies went out.
#[allow(
    clippy::too_many_arguments,
    reason = "a search request carries the definition, its config, the rendered inputs and the path flags"
)]
async fn send_search_request(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    url: &str,
    is_post: bool,
    inputs: &[(String, String)],
    ctx: &crate::cardigann::TemplateContext,
    follow_redirect: bool,
) -> Result<(RawReply, bool), IndexerError> {
    let timeout = config.request_timeout();
    let mut req = if is_post {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in inputs {
            form.append_pair(key, value);
        }
        RawRequest::method(Method::Post, url.to_owned(), timeout).raw_body(
            form.finish().into_bytes(),
            Some("application/x-www-form-urlencoded"),
        )
    } else {
        let mut req = RawRequest::get(url.to_owned(), timeout);
        for (key, value) in inputs {
            req = req.query(key.clone(), value.clone());
        }
        req
    };
    let (session, session_sent) = session_pairs(definition, config, url);
    let built = build_headers(definition, config, ctx, url, &session);
    // Neither a session cookie nor a clearance cookie may ride a redirect to
    // another host.
    let follow = follow_redirect
        && !session_sent
        && !built.clearance_attached
        && !credential_cookie(definition);
    if !follow {
        req = req.no_redirects();
    }
    for (name, value) in built.headers {
        req = req.header(name, value);
    }
    throttle_definition(&definition.id, definition.request_delay_ms).await;
    match net.raw(req).await {
        Ok(reply) => Ok((reply, session_sent)),
        Err(error) => Err(map_net_error(error)),
    }
}

/// `FlareSolverrFlow.solve_first?/2`: an indexer known to sit behind
/// Cloudflare skips the doomed direct request, unless a clearance for the host
/// is cached.
fn solve_first(config: &CardigannConfig, url: &str) -> bool {
    config.flaresolverr.as_ref().is_some_and(|options| {
        options.definition_enabled
            && options.settings.configured()
            && flaresolverr::clearance_lookup(url, now_seconds()).is_none()
    })
}

fn form_encode(inputs: &[(String, String)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in inputs {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

fn append_query_params(url: &str, inputs: &[(String, String)]) -> String {
    if inputs.is_empty() {
        return url.to_owned();
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{}", form_encode(inputs))
}

/// `FlareSolverrFlow.earn_clearance/3`: solves the challenge for `url` and
/// caches the clearance for its host. FlareSolverr gets the bare request, never
/// cookies.
async fn earn_clearance(
    net: &Client,
    definition: &ParsedDefinition,
    settings: &FlareSolverrSettings,
    url: &str,
    is_post: bool,
    inputs: &[(String, String)],
) -> Result<SolvedResponse, IndexerError> {
    let post_data = is_post.then(|| form_encode(inputs));
    let get_url = append_query_params(url, inputs);
    let request = match post_data.as_deref() {
        Some(data) => SolveRequest::Post {
            url,
            post_data: data,
        },
        None => SolveRequest::Get { url: &get_url },
    };
    match flaresolverr::solve(net, settings, request, None).await {
        Ok(solved) => {
            flaresolverr::clearance_put(
                url,
                &solved.cookies,
                solved.user_agent.as_deref(),
                now_seconds(),
            );
            Ok(solved)
        }
        Err(failure) => {
            tracing::error!(
                definition = %definition.id,
                failure = ?failure,
                "FlareSolverr failed for Cardigann definition"
            );
            Err(failure.into_indexer_error())
        }
    }
}

/// `FlareSolverrFlow.rendered_response/1`: the page FlareSolverr's Chrome
/// rendered, shaped like a direct response.
fn rendered_response(solved: &SolvedResponse) -> RawReply {
    RawReply {
        status: solved.http_status.unwrap_or(200),
        headers: solved
            .headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), value.clone()))
            .collect(),
        body: solved.body.as_bytes().to_vec(),
    }
}

/// `FlareSolverrFlow.solve_and_repeat/5`: solves the challenge, then repeats
/// the request directly with the earned clearance and parses that response.
/// Chrome's rendered page is the fallback when the repeat is still challenged.
#[allow(
    clippy::too_many_arguments,
    reason = "the repeat carries the definition, its config, the request inputs and the path flags"
)]
async fn solve_and_repeat(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    url: &str,
    is_post: bool,
    inputs: &[(String, String)],
    ctx: &crate::cardigann::TemplateContext,
    follow_redirect: bool,
) -> Result<(RawReply, bool), IndexerError> {
    let Some(options) = config.flaresolverr.as_ref() else {
        return Err(IndexerError::ConnectionFailed(
            "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
                .to_owned(),
        ));
    };
    let solved = earn_clearance(net, definition, &options.settings, url, is_post, inputs).await?;
    let (reply, session_sent) = send_search_request(
        net,
        definition,
        config,
        url,
        is_post,
        inputs,
        ctx,
        follow_redirect,
    )
    .await?;
    let body = decode_body(&reply, &definition.encoding);
    if cloudflare_challenge(reply.status, &body) {
        tracing::info!(
            definition = %definition.id,
            "Cardigann: still challenged after FlareSolverr; using the rendered page"
        );
        // The clearance did not carry over, so caching it only makes every
        // later search pay a doomed direct request first.
        flaresolverr::clearance_delete(url);
        return Ok((rendered_response(&solved), session_sent));
    }
    Ok((reply, session_sent))
}

/// `CardigannSearchEngine.handle_cloudflare_challenge/6`.
#[allow(
    clippy::too_many_arguments,
    reason = "the challenge handler owns the same request inputs as the direct attempt"
)]
async fn handle_cloudflare_challenge(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    url: &str,
    is_post: bool,
    inputs: &[(String, String)],
    ctx: &crate::cardigann::TemplateContext,
    follow_redirect: bool,
) -> Result<(RawReply, bool), IndexerError> {
    tracing::info!(
        definition = %definition.id,
        "Cloudflare challenge detected for {}, attempting FlareSolverr",
        definition.id
    );
    if config
        .flaresolverr
        .as_ref()
        .is_some_and(|options| options.settings.configured())
    {
        // A challenge despite a cached clearance means that clearance is stale.
        flaresolverr::clearance_delete(url);
        solve_and_repeat(
            net,
            definition,
            config,
            url,
            is_post,
            inputs,
            ctx,
            follow_redirect,
        )
        .await
    } else {
        tracing::warn!(
            definition = %definition.id,
            "Cloudflare detected for {} but FlareSolverr not available",
            definition.id
        );
        Err(IndexerError::ConnectionFailed(
            "Cloudflare protection detected. Configure FlareSolverr to access this indexer."
                .to_owned(),
        ))
    }
}

struct Attempt {
    reply: RawReply,
    used_base: String,
    flaresolverr_required: bool,
    session_sent: bool,
}

fn status_error(reply: &RawReply) -> IndexerError {
    match reply.status {
        429 => IndexerError::rate_limited(
            "Rate limit exceeded",
            retry_after(reply.header("retry-after")),
            None,
            None,
        ),
        301..=399 => {
            IndexerError::search_failed(redirect_message(reply.status, reply.header("location")))
        }
        401 | 403 => IndexerError::ConnectionFailed("Authentication failed".to_owned()),
        status if status >= 500 => {
            IndexerError::search_failed_status(format!("Server error: HTTP {status}"), status)
        }
        status => IndexerError::search_failed_status(format!("HTTP {status}"), status),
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
) -> Result<Attempt, IndexerError> {
    let mut last_error = None;
    let rendered_path = try_render_encoded(&path.path, ctx)
        .ok_or_else(|| IndexerError::search_failed("Search path failed to render"))?;
    for candidate in base_candidates {
        let url = join_url(candidate, &rendered_path);
        let inputs = build_inputs(definition, path, ctx);
        let inputs: Vec<(String, String)> = inputs.into_iter().collect();
        let is_post = path.method.trim().eq_ignore_ascii_case("post");
        let follow_redirect = path.follow_redirect.unwrap_or(definition.follow_redirect);
        let mut flaresolverr_required = false;
        let attempt = if solve_first(config, &url) {
            flaresolverr_required = true;
            solve_and_repeat(
                net,
                definition,
                config,
                &url,
                is_post,
                &inputs,
                ctx,
                follow_redirect,
            )
            .await
        } else {
            match send_search_request(
                net,
                definition,
                config,
                &url,
                is_post,
                &inputs,
                ctx,
                follow_redirect,
            )
            .await
            {
                Ok((reply, session_sent)) => {
                    let body = decode_body(&reply, &definition.encoding);
                    if cloudflare_challenge(reply.status, &body) {
                        match handle_cloudflare_challenge(
                            net,
                            definition,
                            config,
                            &url,
                            is_post,
                            &inputs,
                            ctx,
                            follow_redirect,
                        )
                        .await
                        {
                            Ok((reply, _)) => {
                                flaresolverr_required = true;
                                Ok((reply, session_sent))
                            }
                            Err(error) => Err(error),
                        }
                    } else {
                        Ok((reply, session_sent))
                    }
                }
                Err(error) => Err(error),
            }
        };
        let (reply, session_sent) = match attempt {
            Ok(attempt) => attempt,
            Err(error) => {
                if is_retryable(&error) {
                    last_error = Some(error);
                    continue;
                }
                return Err(error);
            }
        };
        let body = decode_body(&reply, &definition.encoding);
        if reply.status == 200 {
            if let Some(title) = block_page_fingerprint(&body)
                && !row_selector_has_rows(definition, &body)
            {
                last_error = Some(IndexerError::search_failed(format!(
                    "Blocked page: {title}"
                )));
                continue;
            }
            return Ok(Attempt {
                reply,
                used_base: candidate.clone(),
                flaresolverr_required,
                session_sent,
            });
        }
        let error = status_error(&reply);
        if is_retryable(&error) {
            last_error = Some(error);
            continue;
        }
        return Err(error);
    }
    let _ = first_tried;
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
    search_defined_until(net, definition, config, query, opts, paging_deadline()).await
}

async fn search_defined_until(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    query: &str,
    opts: &SearchOptions,
    paging_deadline: tokio::time::Instant,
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
    let base_candidates = search_candidates(definition, config.active_link.as_deref());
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

    let attempt = execute_on_candidates(
        net,
        definition,
        config,
        &base_candidates,
        first_path,
        &ctx,
        &first_tried,
    )
    .await?;
    let used_base = attempt.used_base;
    let flaresolverr_required = attempt.flaresolverr_required;
    let first_reply = attempt.reply;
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
    if logged_out_reply(
        definition,
        &first_reply.headers,
        &first_body,
        attempt.session_sent,
    ) {
        return Ok(SearchOutcome {
            results: Vec::new(),
            promoted_link,
            flaresolverr_required,
            logged_out: true,
        });
    }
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
            flaresolverr_required,
            logged_out: false,
        });
    }
    let pinned = vec![used_base.clone()];
    let mut seen_guids: std::collections::HashSet<String> = results
        .iter()
        .filter_map(|r| r.guid.clone().or_else(|| Some(r.download_url.clone())))
        .collect();
    for (index, path) in paths.iter().enumerate().skip(1) {
        let Some(remaining) = remaining_paging_budget(paging_deadline) else {
            tracing::debug!(
                definition = %definition.id,
                page = index + 1,
                "Cardigann paging budget spent, not requesting another page"
            );
            break;
        };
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
        // A page started just inside the budget must not hold the search for
        // the engine's full receive timeout (`SearchPages.with_request_timeout/2`).
        // SIMPLIFIED(integration:indexer:cardigann): Elixir also takes this
        // page's `requestDelay` wait out of the budget and refuses a page whose
        // wait outlasts it (`SearchRequest.throttled/2`). The throttle runs
        // inside the request here, so a page can overrun by its own delay.
        let page_config = CardigannConfig {
            timeout_ms: u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
            ..config.clone()
        };
        let Ok(page) = execute_on_candidates(
            net,
            definition,
            &page_config,
            &pinned,
            path,
            &ctx,
            &used_base,
        )
        .await
        else {
            break;
        };
        let body = decode_body(&page.reply, &definition.encoding);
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
        flaresolverr_required,
        logged_out: false,
    })
}

enum SessionAttempt {
    Done(SearchOutcome),
    LoggedOut,
}

/// Whether session cookies would go out to the first base URL a search tries.
fn credentials_reach_first_candidate(
    definition: &ParsedDefinition,
    config: &CardigannConfig,
) -> bool {
    search_candidates(definition, config.active_link.as_deref())
        .first()
        .is_some_and(|candidate| scope::credential_allowed(definition, &config.config, candidate))
}

async fn session_attempt(
    net: &Client,
    definition: &ParsedDefinition,
    config: &CardigannConfig,
    cookies: &[String],
    query: &str,
    opts: &SearchOptions,
    paging_deadline: tokio::time::Instant,
) -> Result<SessionAttempt, IndexerError> {
    let mut attempt_config = config.clone();
    attempt_config.cookies = cookies.to_vec();
    let has_login = definition.login.is_some();
    let session_sent =
        !cookies.is_empty() && credentials_reach_first_candidate(definition, &attempt_config);
    match search_defined_until(
        net,
        definition,
        &attempt_config,
        query,
        opts,
        paging_deadline,
    )
    .await
    {
        Ok(outcome) if outcome.logged_out => Ok(SessionAttempt::LoggedOut),
        Ok(outcome) => Ok(SessionAttempt::Done(outcome)),
        Err(error) if logged_out_error(&error, has_login, session_sent) => {
            Ok(SessionAttempt::LoggedOut)
        }
        Err(error) => Err(error),
    }
}

/// Search a stored definition with its login session
/// (`SessionManager.with_session/3`): logs in when there is no session, and
/// when the tracker answers as a logged-out visitor, drops that session, logs
/// in once and retries once.
#[allow(
    clippy::too_many_arguments,
    reason = "a session search carries the database, the definition row and the search options"
)]
pub async fn search_defined_with_session(
    db: &mydia_db::Db,
    net: &Client,
    definition: &ParsedDefinition,
    model: &cardigann_definitions::Model,
    config: &CardigannConfig,
    query: &str,
    opts: &SearchOptions,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<SearchOutcome, IndexerError> {
    // The paging budget starts with the search, so logging in and a relogin
    // retry spend it too (`Adapter.Cardigann.search/3`).
    let paging_deadline = paging_deadline();
    let manager = SessionManager::new(db, net, now);
    let cookies = manager.user_config(definition, model).await?;
    match session_attempt(
        net,
        definition,
        config,
        &cookies,
        query,
        opts,
        paging_deadline,
    )
    .await?
    {
        SessionAttempt::Done(outcome) => Ok(outcome),
        SessionAttempt::LoggedOut => {
            let fresh = manager.fresh_session(definition, model, &cookies).await?;
            match session_attempt(
                net,
                definition,
                config,
                &fresh,
                query,
                opts,
                paging_deadline,
            )
            .await?
            {
                SessionAttempt::Done(outcome) => Ok(outcome),
                SessionAttempt::LoggedOut => Err(IndexerError::AuthenticationFailed(format!(
                    "Logged in, but {} still treats searches as logged out",
                    model.name
                ))),
            }
        }
    }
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
    // `CardigannHealthCheck.homepage_request_opts/1` probes the homepage with
    // a fixed 30 s receive timeout.
    let timeout = Duration::from_millis(RECEIVE_TIMEOUT_CAP_MS);
    let mut reachable = None;
    for candidate in &base_candidates {
        let mut req = RawRequest::get(candidate.clone(), timeout);
        let mut cookies = Vec::new();
        if let Some(cookie) = config.config.get("cookie").and_then(Value::as_str)
            && !cookie.is_empty()
        {
            cookies.push(cookie.to_owned());
        }
        let (session, _) = session_pairs(definition, config, candidate);
        cookies.extend(session);
        if !cookies.is_empty() {
            req = req.header("Cookie", cookies.join("; "));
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
        cookies: Vec::new(),
        flaresolverr: None,
    };
    Ok(
        search_defined(net, definition, &cardigann_config, query, opts)
            .await?
            .results,
    )
}
