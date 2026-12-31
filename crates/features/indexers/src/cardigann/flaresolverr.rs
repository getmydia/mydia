//! FlareSolverr requests and Cloudflare clearance
//! (`Mydia.Indexers.FlareSolverr`, `FlareSolverr.ClearanceCache`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use mydia_config::ConfigHandle;
use mydia_net::Client;
use serde_json::{Value, json};

use crate::error::IndexerError;
use crate::settings::{
    FLARESOLVERR_ENABLED, FLARESOLVERR_MAX_CONCURRENT_REQUESTS, FLARESOLVERR_MAX_TIMEOUT,
    FLARESOLVERR_TIMEOUT, FLARESOLVERR_URL,
};

/// `FlareSolverr.get_config/0` from the layered config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlareSolverrSettings {
    pub enabled: bool,
    pub url: Option<String>,
    pub timeout_ms: u64,
    pub max_timeout_ms: u64,
    pub max_concurrent: usize,
}

impl Default for FlareSolverrSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: None,
            timeout_ms: 60_000,
            max_timeout_ms: 120_000,
            max_concurrent: 1,
        }
    }
}

impl FlareSolverrSettings {
    /// Reads the saved config; nothing here probes FlareSolverr.
    #[must_use]
    pub fn from_config(config: &ConfigHandle) -> Self {
        let current = config.current();
        let number = |value: Option<Value>, default: u64| {
            value
                .and_then(|value| value.as_u64())
                .filter(|value| *value > 0)
                .unwrap_or(default)
        };
        Self {
            enabled: current
                .typed(&FLARESOLVERR_ENABLED)
                .and_then(|value| value.as_bool())
                .unwrap_or(false),
            url: current
                .typed(&FLARESOLVERR_URL)
                .and_then(|value| value.as_str().map(str::to_owned))
                .filter(|value| !value.is_empty()),
            timeout_ms: number(current.typed(&FLARESOLVERR_TIMEOUT), 60_000),
            max_timeout_ms: number(current.typed(&FLARESOLVERR_MAX_TIMEOUT), 120_000),
            max_concurrent: usize::try_from(number(
                current.typed(&FLARESOLVERR_MAX_CONCURRENT_REQUESTS),
                1,
            ))
            .unwrap_or(1)
            .max(1),
        }
    }

    /// `FlareSolverr.enabled?/0`: switched on and pointed at a URL.
    #[must_use]
    pub fn configured(&self) -> bool {
        self.enabled && self.url.as_deref().is_some_and(|url| !url.is_empty())
    }
}

/// A solved FlareSolverr request (`FlareSolverr.Response`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SolvedResponse {
    /// The page Chrome ended on, after any redirect.
    pub url: Option<String>,
    pub http_status: Option<u16>,
    pub body: String,
    pub headers: Vec<(String, String)>,
    pub cookies: Vec<SolvedCookie>,
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SolvedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub expires: Option<i64>,
}

/// The request FlareSolverr should make (`request.get` / `request.post`).
pub enum SolveRequest<'a> {
    Get { url: &'a str },
    Post { url: &'a str, post_data: &'a str },
}

/// Why FlareSolverr did not answer a solve (`FlareSolverr`'s error categories).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlareSolverrFailure {
    TabCrashed,
    CookieRejected(String),
    ChallengeTimeout,
    Message(String),
    InvalidResponse(String),
    RequestTimeout,
    Busy,
    NotConfigured,
    Connection(String),
    Http(u16),
}

impl FlareSolverrFailure {
    /// The operator-facing text the search engine reports
    /// (`FlareSolverrFlow.reason_error/1`).
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::TabCrashed => "FlareSolverr: browser tab crashed (FlareSolverr's Chrome ran out \
                 of resources; lower flaresolverr.max_concurrent_requests or give FlareSolverr \
                 more memory)"
                .to_owned(),
            Self::CookieRejected(message) => {
                format!("FlareSolverr: Chrome rejected a cookie ({message})")
            }
            Self::ChallengeTimeout => "FlareSolverr: timed out solving the challenge".to_owned(),
            Self::Message(message) | Self::Connection(message) => {
                format!("FlareSolverr: {message}")
            }
            Self::InvalidResponse(reason) => format!("FlareSolverr: {reason}"),
            Self::RequestTimeout => "FlareSolverr: request timed out".to_owned(),
            Self::Busy => {
                "FlareSolverr: busy with other indexers; no request slot freed up in time"
                    .to_owned()
            }
            Self::NotConfigured => "FlareSolverr required but not configured".to_owned(),
            Self::Http(status) => format!("FlareSolverr: HTTP {status}"),
        }
    }

    /// `FlareSolverrFlow.reason_error/1`'s error type: a connection failure,
    /// except the catch-all, which is a search failure.
    #[must_use]
    pub fn into_indexer_error(self) -> IndexerError {
        match self {
            Self::InvalidResponse(reason) => {
                IndexerError::search_failed(format!("FlareSolverr: {reason}"))
            }
            other => IndexerError::ConnectionFailed(other.message()),
        }
    }
}

/// Runs `request` through FlareSolverr (`FlareSolverr.get/2`, `post/2`).
pub async fn solve(
    net: &Client,
    settings: &FlareSolverrSettings,
    request: SolveRequest<'_>,
    cookies: Option<&[String]>,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    solve_noting_dispatch(net, settings, request, cookies, || ()).await
}

/// [`solve`], giving up at `deadline`. Without one, waiting for a free slot,
/// solving and solving again can take over six minutes.
pub(crate) async fn solve_until(
    net: &Client,
    settings: &FlareSolverrSettings,
    request: SolveRequest<'_>,
    deadline: Option<tokio::time::Instant>,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    let Some(deadline) = deadline else {
        return solve(net, settings, request, None).await;
    };
    let asked = AtomicBool::new(false);
    let solving = solve_with(net, settings, request, None, Some(deadline), || {
        asked.store(true, Ordering::Relaxed);
    });
    match tokio::time::timeout_at(deadline, solving).await {
        Ok(result) => result,
        Err(_) if asked.load(Ordering::Relaxed) => Err(FlareSolverrFailure::RequestTimeout),
        Err(_) => Err(FlareSolverrFailure::Busy),
    }
}

/// [`solve`], calling `dispatched` when the wait for a free slot is over and
/// the request goes out. A caller that is cancelled after that still had a page
/// fetched.
pub(crate) async fn solve_noting_dispatch(
    net: &Client,
    settings: &FlareSolverrSettings,
    request: SolveRequest<'_>,
    cookies: Option<&[String]>,
    dispatched: impl FnOnce() + Send,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    solve_with(net, settings, request, cookies, None, dispatched).await
}

/// How long FlareSolverr may take for a request sent now. It goes on after a
/// caller with a `deadline` has left, so it is told to stop by then too. `None`
/// when it is too late to ask.
fn solve_limit_ms(
    settings: &FlareSolverrSettings,
    deadline: Option<tokio::time::Instant>,
) -> Option<u64> {
    let Some(deadline) = deadline else {
        return Some(settings.max_timeout_ms);
    };
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    let left = u64::try_from(left.as_millis()).unwrap_or(u64::MAX);
    (left > 0).then(|| settings.max_timeout_ms.min(left))
}

async fn solve_with(
    net: &Client,
    settings: &FlareSolverrSettings,
    request: SolveRequest<'_>,
    cookies: Option<&[String]>,
    deadline: Option<tokio::time::Instant>,
    dispatched: impl FnOnce() + Send,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    if !settings.configured() {
        return Err(FlareSolverrFailure::NotConfigured);
    }
    let Some(base_url) = settings.url.as_deref() else {
        return Err(FlareSolverrFailure::NotConfigured);
    };
    let endpoint =
        crate::admin::flaresolverr_endpoint(base_url).ok_or(FlareSolverrFailure::NotConfigured)?;
    let (cmd, url, post_data) = match &request {
        SolveRequest::Get { url } => ("request.get", *url, None),
        SolveRequest::Post { url, post_data } => ("request.post", *url, Some(*post_data)),
    };
    let mut body = json!({
        "cmd": cmd,
        "url": url,
    });
    if let Some(cookies) = cookies.filter(|cookies| !cookies.is_empty()) {
        body["cookies"] = json!(cookies);
    }
    if let Some(post_data) = post_data {
        body["postData"] = json!(post_data);
    }
    // FlareSolverr keeps solving for up to max_timeout and only then answers.
    let receive_timeout =
        Duration::from_millis(settings.timeout_ms.max(settings.max_timeout_ms + 10_000));
    let gate = gate_for(settings.max_concurrent);
    let wait = Duration::from_millis(settings.max_timeout_ms);
    let permit = tokio::time::timeout(wait, gate.acquire_owned())
        .await
        .map_err(|_| FlareSolverrFailure::Busy)?
        .map_err(|_| FlareSolverrFailure::Busy)?;
    let limit = || solve_limit_ms(settings, deadline);
    body["maxTimeout"] = json!(limit().ok_or(FlareSolverrFailure::Busy)?);
    dispatched();
    let result = request_with_retry(net, &endpoint, body, limit, receive_timeout).await;
    drop(permit);
    result
}

/// A crashed Chrome tab or a solve that ran out of time usually succeeds once
/// the first tab is gone; anything else would fail the same way again
/// (`FlareSolverr.request_with_retry/2`).
async fn request_with_retry(
    net: &Client,
    endpoint: &str,
    mut body: Value,
    limit_ms: impl Fn() -> Option<u64> + Send,
    receive_timeout: Duration,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    match post_to_flaresolverr(net, endpoint, &body, receive_timeout).await {
        Err(
            failure @ (FlareSolverrFailure::TabCrashed | FlareSolverrFailure::ChallengeTimeout),
        ) => {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let Some(limit) = limit_ms() else {
                return Err(failure);
            };
            body["maxTimeout"] = json!(limit);
            post_to_flaresolverr(net, endpoint, &body, receive_timeout).await
        }
        result => result,
    }
}

async fn post_to_flaresolverr(
    net: &Client,
    endpoint: &str,
    body: &Value,
    receive_timeout: Duration,
) -> Result<SolvedResponse, FlareSolverrFailure> {
    let reply = net
        .post_json(endpoint, body, receive_timeout)
        .await
        .map_err(|error| {
            let text = error.to_string();
            if text.contains("timed out") || text.contains("timeout") {
                FlareSolverrFailure::RequestTimeout
            } else {
                FlareSolverrFailure::Connection(text)
            }
        })?;
    // FlareSolverr reports a failed solve as HTTP 500 with the same
    // {"status": "error", "message": ...} body it would send with a 200.
    if reply.status == 200 || reply.status == 500 {
        let response_body = reply.body;
        if response_body.get("status").and_then(Value::as_str) == Some("ok") {
            return Ok(parse_solution(&response_body));
        }
        if response_body.get("status").and_then(Value::as_str) == Some("error") {
            let message = response_body
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(categorize_error(message));
        }
        return Err(FlareSolverrFailure::InvalidResponse(
            "unexpected response".to_owned(),
        ));
    }
    Err(FlareSolverrFailure::Http(reply.status))
}

fn parse_solution(body: &Value) -> SolvedResponse {
    let solution = body.get("solution");
    let field = |name: &str| {
        solution
            .and_then(|solution| solution.get(name))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let headers = match field("headers") {
        Value::Object(map) => map
            .into_iter()
            .map(|(name, value)| {
                (
                    name,
                    value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string()),
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    let cookies = match field("cookies") {
        Value::Array(items) => items
            .into_iter()
            .filter_map(|cookie| {
                let name = cookie.get("name")?.as_str()?.to_owned();
                let value = cookie
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let domain = cookie
                    .get("domain")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let expires = cookie.get("expires").and_then(Value::as_f64).map(|value| {
                    // Session cookies report -1.
                    if value > 0.0 { value as i64 } else { 0 }
                });
                Some(SolvedCookie {
                    name,
                    value,
                    domain,
                    expires,
                })
            })
            .collect(),
        _ => Vec::new(),
    };
    SolvedResponse {
        url: field("url").as_str().map(str::to_owned),
        http_status: field("status").as_u64().map(|status| status as u16),
        body: field("response").as_str().unwrap_or_default().to_owned(),
        headers,
        cookies,
        user_agent: field("userAgent").as_str().map(str::to_owned),
    }
}

/// `FlareSolverr.categorize_error/1`: specific causes go before the
/// "Error solving the challenge" wrapper every failure carries.
fn categorize_error(message: &str) -> FlareSolverrFailure {
    let lower = message.to_ascii_lowercase();
    let contains = |needles: &[&str]| needles.iter().all(|needle| lower.contains(needle));
    let summary = summarize_message(message);
    if contains(&["tab crashed"]) {
        FlareSolverrFailure::TabCrashed
    } else if contains(&["cookie", "domain"]) {
        FlareSolverrFailure::CookieRejected(summary)
    } else if contains(&["timeout"]) {
        FlareSolverrFailure::ChallengeTimeout
    } else {
        FlareSolverrFailure::Message(summary)
    }
}

/// FlareSolverr's message is "Error: Error solving the challenge. Message:
/// \<cause\>" followed by Chrome's session info and a stack trace. Only the
/// cause is useful to an operator.
fn summarize_message(message: &str) -> String {
    message
        .split('\n')
        .next()
        .unwrap_or(message)
        .trim_start_matches("Error: Error solving the challenge. Message: ")
        .trim()
        .to_owned()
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

// ---- Clearance cache (FlareSolverr.ClearanceCache) ----

/// The cookies FlareSolverr's browser earned on one host, and the user-agent
/// it earned them with (`FlareSolverr.Clearance`). Cloudflare binds
/// `cf_clearance` to that user-agent, so the two are only ever sent together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clearance {
    pub cookies: Vec<(String, String)>,
    pub user_agent: Option<String>,
    pub expires_at: i64,
}

/// `ClearanceCache.@default_ttl_seconds`.
const CLEARANCE_TTL_SECONDS: i64 = 30 * 60;

static CLEARANCE: LazyLock<Mutex<HashMap<String, Clearance>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn clearance_key(url: &str) -> Option<(String, String)> {
    let uri = url::Url::parse(url).ok()?;
    let host = uri.host_str()?.to_lowercase();
    if host.is_empty() {
        return None;
    }
    let port = uri.port_or_known_default().unwrap_or(0);
    Some((format!("{host}:{port}"), host))
}

/// RFC 6265 domain matching: ".example.com" and "example.com" both cover
/// example.com and its subdomains.
fn domain_matches(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_lowercase();
    let host = host.to_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// `ClearanceCache.put/4`: stores the clearance for `url`'s host.
pub fn clearance_put(
    url: &str,
    cookies: &[SolvedCookie],
    user_agent: Option<&str>,
    now: i64,
) -> bool {
    let Some((key, host)) = clearance_key(url) else {
        return false;
    };
    let matching: Vec<&SolvedCookie> = cookies
        .iter()
        .filter(|cookie| domain_matches(&cookie.domain, &host))
        .collect();
    if matching.is_empty() && user_agent.is_none() {
        return false;
    }
    let expires_at = matching
        .iter()
        .filter_map(|cookie| cookie.expires.filter(|expires| *expires > now))
        .min()
        .unwrap_or(now + CLEARANCE_TTL_SECONDS);
    let clearance = Clearance {
        cookies: matching
            .into_iter()
            .map(|cookie| (cookie.name.clone(), cookie.value.clone()))
            .collect(),
        user_agent: user_agent.map(str::to_owned),
        expires_at,
    };
    CLEARANCE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, clearance);
    true
}

/// `ClearanceCache.lookup/2`.
pub fn clearance_lookup(url: &str, now: i64) -> Option<Clearance> {
    let (key, _host) = clearance_key(url)?;
    let mut cache = CLEARANCE.lock().unwrap_or_else(PoisonError::into_inner);
    match cache.get(&key) {
        Some(clearance) if clearance.expires_at > now => Some(clearance.clone()),
        Some(_) => {
            cache.remove(&key);
            None
        }
        None => None,
    }
}

/// `ClearanceCache.delete/1`.
pub fn clearance_delete(url: &str) {
    let Some((key, _host)) = clearance_key(url) else {
        return;
    };
    CLEARANCE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&key);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearance_is_scoped_to_the_host_and_expires() {
        let url = "https://tracker.example.test/search";
        let cookies = vec![
            SolvedCookie {
                name: "cf_clearance".to_owned(),
                value: "abc".to_owned(),
                domain: ".example.test".to_owned(),
                expires: Some(1_000),
            },
            SolvedCookie {
                name: "other".to_owned(),
                value: "x".to_owned(),
                domain: "elsewhere.test".to_owned(),
                expires: None,
            },
        ];
        assert!(clearance_put(url, &cookies, Some("UA/1.0"), 100));
        let clearance = clearance_lookup(url, 200).unwrap();
        assert_eq!(
            clearance.cookies,
            vec![("cf_clearance".to_owned(), "abc".to_owned())]
        );
        assert_eq!(clearance.user_agent.as_deref(), Some("UA/1.0"));
        assert!(clearance_lookup("https://other.example.test/search", 200).is_none());
        assert!(clearance_lookup(url, 1_000).is_none());
        clearance_delete(url);
        assert!(clearance_lookup(url, 200).is_none());
    }

    #[test]
    fn clearance_ignores_requests_without_matching_cookies_or_user_agent() {
        // Its own host: the cache is shared by the whole process.
        let url = "https://unmatched.example.test/search";
        let cookies = vec![SolvedCookie {
            name: "cf_clearance".to_owned(),
            value: "abc".to_owned(),
            domain: "elsewhere.test".to_owned(),
            expires: None,
        }];
        assert!(!clearance_put(url, &cookies, None, 100));
        assert!(clearance_lookup(url, 100).is_none());
    }
}
