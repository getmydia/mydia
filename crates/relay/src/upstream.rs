//! HTTP clients for the services the relay proxies. Every value (timeout,
//! retry policy, User-Agent, default headers) is copied from the matching
//! Elixir client at the pin, or from Req 0.5.15's defaults where the client
//! leaves one alone:
//!
//! | client      | receive timeout | retry                          | User-Agent                                        |
//! |-------------|-----------------|--------------------------------|---------------------------------------------------|
//! | tmdb, tvdb  | 15 s (Req)      | `:safe_transient`, 3 (Req)     | `req/0.5.15` (Req)                                |
//! | musicbrainz | 15 s (Req)      | `:safe_transient`, 3 (Req)     | `MetadataRelay/1.0 ( https://github.com/mydia-org/mydia )` |
//! | coverart    | 15 s (Req)      | `:safe_transient`, 3 (Req)     | same as musicbrainz                               |
//! | openlibrary | 15 s (Req)      | `:safe_transient`, 3 (Req)     | `MetadataRelay/1.0 (https://github.com/my-org/metadata-relay)` |
//! | subdl       | 15 s (Req)      | none (`retry: false`)          | `metadata-relay v<version>`                       |
//! | github      | 10 s            | none (`retry: false`)          | `req/0.5.15` (Req)                                |
//!
//! Req's `:safe_transient` retries GET and HEAD on 408, 429, 500, 502, 503 and
//! 504 and on transport errors (timeout, connection refused, closed), up to
//! `max_retries: 3` retries, sleeping `retry-after` (429 and 503) or
//! `2^n * 1000` ms. Req's connection timeout is Mint's 30 s.

use std::sync::Once;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use bytes::Bytes;
use mydia_core::error::{Classify, ErrorKind};
use url::Url;

use crate::config::UpstreamUrls;

const REQ_USER_AGENT: &str = "req/0.5.15";
const MUSIC_USER_AGENT: &str = "MetadataRelay/1.0 ( https://github.com/mydia-org/mydia )";
const OPENLIBRARY_USER_AGENT: &str = "MetadataRelay/1.0 (https://github.com/my-org/metadata-relay)";
const REQ_RECEIVE_TIMEOUT: Duration = Duration::from_secs(15);
const GITHUB_RECEIVE_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_RETRIES: u32 = 3;
/// Req's backoff is `2^n * 1000` ms.
const BACKOFF_UNIT: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum UpstreamError {
    #[error("invalid upstream URL: {0}")]
    Url(String),
    #[error("upstream timed out")]
    Timeout,
    #[error("upstream request failed: {0}")]
    Transport(String),
    /// Connection refused or closed: Req's `:econnrefused` and `:closed`.
    #[error("upstream connection failed: {0}")]
    Connection(String),
}

impl Classify for UpstreamError {
    fn kind(&self) -> ErrorKind {
        match self {
            UpstreamError::Url(_) => ErrorKind::Internal,
            UpstreamError::Timeout | UpstreamError::Transport(_) | UpstreamError::Connection(_) => {
                ErrorKind::Unavailable
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct UpstreamReply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// One upstream service: base URL, default headers, timeout and retry policy.
#[derive(Debug, Clone)]
pub struct Upstream {
    client: reqwest::Client,
    base: String,
    default_headers: HeaderMap,
    retries: u32,
    /// What Req's one second is: the backoff unit and the scale of a
    /// `retry-after` given in seconds. Zero in tests.
    pub retry_unit: Duration,
}

/// rustls needs a process-wide crypto provider; this build carries ring only.
fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which serves too.
        #[allow(
            deprecated,
            reason = "the ring provider iroh's TLS uses; the post-quantum one needs aws-lc-rs"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

struct Spec<'a> {
    base: &'a str,
    user_agent: String,
    headers: &'a [(&'a str, &'a str)],
    receive_timeout: Duration,
    retries: u32,
}

impl Upstream {
    fn build(spec: &Spec<'_>) -> Upstream {
        install_crypto_provider();
        #[allow(
            clippy::expect_used,
            reason = "fails only when TLS cannot initialise, and the ring provider is installed above"
        )]
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(spec.receive_timeout)
            .build()
            .expect("an HTTP client with the ring TLS provider");
        let mut default_headers = HeaderMap::new();
        if let Ok(ua) = HeaderValue::from_str(&spec.user_agent) {
            default_headers.insert(header::USER_AGENT, ua);
        }
        for (name, value) in spec.headers {
            if let (Ok(n), Ok(v)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) {
                default_headers.insert(n, v);
            }
        }
        Upstream {
            client,
            base: spec.base.trim_end_matches('/').to_owned(),
            default_headers,
            retries: spec.retries,
            retry_unit: BACKOFF_UNIT,
        }
    }

    /// The base URL requests are resolved against.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// `GET base + path ? query`. `headers` override the client's defaults.
    /// Retries as Req's `:safe_transient` unless the client disabled retry.
    pub async fn get(
        &self,
        path: &str,
        query: &[(String, String)],
        headers: HeaderMap,
    ) -> Result<UpstreamReply, UpstreamError> {
        self.send(Method::GET, path, query, headers, None).await
    }

    /// `POST base + path` with a JSON body. Never retried (`:safe_transient`
    /// only retries GET and HEAD).
    pub async fn post_json(
        &self,
        path: &str,
        body: &serde_json::Value,
        headers: HeaderMap,
    ) -> Result<UpstreamReply, UpstreamError> {
        let mut headers = headers;
        headers
            .entry(header::CONTENT_TYPE)
            .or_insert(HeaderValue::from_static("application/json"));
        self.send(
            Method::POST,
            path,
            &[],
            headers,
            Some(Bytes::from(body.to_string())),
        )
        .await
    }

    fn url(&self, path: &str, query: &[(String, String)]) -> Result<Url, UpstreamError> {
        let mut url = Url::parse(&format!("{}{path}", self.base))
            .map_err(|e| UpstreamError::Url(e.to_string()))?;
        if !query.is_empty() {
            url.query_pairs_mut()
                .extend_pairs(query.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(String, String)],
        headers: HeaderMap,
        body: Option<Bytes>,
    ) -> Result<UpstreamReply, UpstreamError> {
        let url = self.url(path, query)?;
        let mut merged = self.default_headers.clone();
        for (name, value) in &headers {
            merged.insert(name.clone(), value.clone());
        }
        let retryable = method == Method::GET || method == Method::HEAD;
        let mut attempt = 0u32;
        loop {
            let mut req = self
                .client
                .request(method.clone(), url.clone())
                .headers(merged.clone());
            if let Some(body) = &body {
                req = req.body(body.clone());
            }
            let outcome = Self::exchange(req).await;
            let retry_after = match &outcome {
                Ok(reply) if is_transient_status(reply.status) => {
                    Some(if matches!(reply.status, 429 | 503) {
                        parse_retry_after(&reply.headers)
                    } else {
                        None
                    })
                }
                Err(UpstreamError::Timeout | UpstreamError::Connection(_)) => Some(None),
                _ => None,
            };
            let Some(retry_after) = retry_after else {
                return outcome;
            };
            if !(retryable && self.retries > 0 && attempt < self.retries) {
                return outcome;
            }
            let delay = match retry_after {
                Some(secs) => self.retry_unit.mul_f64(secs),
                None => self.retry_unit * 2u32.pow(attempt),
            };
            tracing::warn!(
                "retry: upstream {} failed, will retry in {delay:?}",
                self.base
            );
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    async fn exchange(req: reqwest::RequestBuilder) -> Result<UpstreamReply, UpstreamError> {
        let resp = req.send().await.map_err(|e| map_error(&e))?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let body = resp.bytes().await.map_err(|e| map_error(&e))?;
        Ok(UpstreamReply {
            status,
            headers,
            body,
        })
    }
}

fn is_transient_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// `retry-after` as seconds: an integer, or an HTTP date relative to now.
fn parse_retry_after(headers: &HeaderMap) -> Option<f64> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = value.parse::<i64>() {
        return Some(Duration::from_secs(secs.max(0).unsigned_abs()).as_secs_f64());
    }
    let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let ms = (date.with_timezone(&chrono::Utc) - chrono::Utc::now()).num_milliseconds();
    Some(Duration::from_millis(ms.max(0).unsigned_abs()).as_secs_f64())
}

fn map_error(e: &reqwest::Error) -> UpstreamError {
    if e.is_timeout() {
        return UpstreamError::Timeout;
    }
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = source {
        if let Some(io) = err.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            )
        {
            return UpstreamError::Connection(format!("{e}: {io}"));
        }
        source = err.source();
    }
    UpstreamError::Transport(e.to_string())
}

/// Every upstream the relay talks to.
#[derive(Debug, Clone)]
pub struct Upstreams {
    pub tmdb: Upstream,
    pub tvdb: Upstream,
    pub musicbrainz: Upstream,
    pub coverart: Upstream,
    pub openlibrary: Upstream,
    pub subdl_api: Upstream,
    pub subdl_dl: Upstream,
    pub github: Upstream,
}

impl Upstreams {
    pub fn new(urls: &UpstreamUrls) -> Upstreams {
        let json = &[
            ("accept", "application/json"),
            ("content-type", "application/json"),
        ][..];
        let req_default = |base: &str, headers: &[(&str, &str)]| {
            Upstream::build(&Spec {
                base,
                user_agent: REQ_USER_AGENT.to_owned(),
                headers,
                receive_timeout: REQ_RECEIVE_TIMEOUT,
                retries: MAX_RETRIES,
            })
        };
        let subdl = |base: &str| {
            Upstream::build(&Spec {
                base,
                user_agent: format!("metadata-relay v{}", env!("CARGO_PKG_VERSION")),
                headers: &[],
                receive_timeout: REQ_RECEIVE_TIMEOUT,
                retries: 0,
            })
        };
        let named = |base: &str, ua: &str, headers: &[(&str, &str)]| {
            Upstream::build(&Spec {
                base,
                user_agent: ua.to_owned(),
                headers,
                receive_timeout: REQ_RECEIVE_TIMEOUT,
                retries: MAX_RETRIES,
            })
        };
        Upstreams {
            tmdb: req_default(&urls.tmdb, json),
            tvdb: req_default(&urls.tvdb, json),
            musicbrainz: named(
                &urls.musicbrainz,
                MUSIC_USER_AGENT,
                &[("accept", "application/json")],
            ),
            coverart: named(&urls.coverart, MUSIC_USER_AGENT, &[]),
            openlibrary: named(
                &urls.openlibrary,
                OPENLIBRARY_USER_AGENT,
                &[("accept", "application/json")],
            ),
            subdl_api: subdl(&urls.subdl_api),
            subdl_dl: subdl(&urls.subdl_dl),
            github: Upstream::build(&Spec {
                base: &urls.github,
                user_agent: REQ_USER_AGENT.to_owned(),
                headers: &[("accept", "application/vnd.github+json")],
                receive_timeout: GITHUB_RECEIVE_TIMEOUT,
                retries: 0,
            }),
        }
    }

    /// Sets every client's retry unit (tests use zero).
    #[must_use]
    pub fn with_retry_unit(mut self, unit: Duration) -> Upstreams {
        for u in [
            &mut self.tmdb,
            &mut self.tvdb,
            &mut self.musicbrainz,
            &mut self.coverart,
            &mut self.openlibrary,
            &mut self.subdl_api,
            &mut self.subdl_dl,
            &mut self.github,
        ] {
            u.retry_unit = unit;
        }
        self
    }
}
