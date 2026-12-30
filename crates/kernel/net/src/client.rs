//! The shared outbound client.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Once, PoisonError, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use mydia_config::Config;
use reqwest::header::HeaderValue;
use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use url::Url;

use crate::gate::{self, AddressPolicy, GateError, Target};
use crate::proxy::{self, Egress, ProxyRule};
use crate::vpn;

/// The largest body buffered in memory for a caller that sets no limit of its
/// own, so a hostile or broken server cannot use up the memory.
const DEFAULT_MAX_BODY: usize = 128 * 1024 * 1024;

/// `BUILD_VERSION` at compile time, `0.0.0-dev` when unset or empty.
const BUILD_VERSION: Option<&str> = option_env!("BUILD_VERSION");

/// The generic user agent every request carries: `mydia/<BUILD_VERSION>`.
pub fn user_agent() -> String {
    let version = BUILD_VERSION
        .filter(|version| !version.is_empty())
        .unwrap_or("0.0.0-dev");
    format!("mydia/{version}")
}

/// Why a request produced no usable answer.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// The proxy this request must use cannot carry it (the VPN target
    /// without a ready VPN). Nothing was sent.
    #[error("the outbound proxy is unavailable")]
    ProxyUnavailable,
    #[error("invalid URL: {0}")]
    Url(String),
    /// Connecting, sending or reading failed, or the timeout passed.
    #[error("request failed: {0}")]
    Request(String),
    /// The server answered with a non-success status.
    #[error("HTTP {0}")]
    Status(u16),
    /// The body passed the caller's byte cap; nothing further was read.
    #[error("response exceeded {0} bytes")]
    TooLarge(usize),
    /// The body was not the JSON expected.
    #[error("invalid response body: {0}")]
    Decode(String),
    /// Creating, writing or flushing the destination file failed. The path
    /// is not included, like the URL in [`NetError::Request`].
    #[error("file write failed: {0}")]
    Io(String),
}

/// A response to [`Client::post_json`]: its status and its body as JSON
/// (`Null` when empty or not JSON).
#[derive(Debug, Clone, PartialEq)]
pub struct JsonReply {
    pub status: u16,
    pub body: Value,
}

/// An explicit proxy a request must use regardless of routing (the VPN leak
/// check through gluetun's loopback proxy), with its optional authorization
/// header value.
#[derive(Debug, Clone)]
struct ExplicitProxy {
    url: Url,
    auth: Option<HeaderValue>,
}

/// The body of a 2xx answer, read as it arrives ([`Client::get_stream`]).
pub struct BodyStream {
    response: reqwest::Response,
    /// Kept because reqwest's own counts down as the body is read.
    length: Option<u64>,
}

impl BodyStream {
    /// The whole length the server announced.
    pub fn content_length(&self) -> Option<u64> {
        self.length
    }

    /// The next bytes, or `None` at the end. A body shorter than announced is
    /// an error.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, NetError> {
        self.response
            .chunk()
            .await
            .map_err(|e| NetError::Request(describe(e)))
    }
}

struct Clients {
    inner: reqwest::Client,
    no_redirect: reqwest::Client,
    vpn_auth: Option<String>,
}

/// Adds up the time [`Client::raw`] spends on requests, reading the answer
/// included. Clones add to the same total.
#[derive(Clone, Debug, Default)]
pub struct NetworkMeter(Arc<AtomicU64>);

impl NetworkMeter {
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        Duration::from_micros(self.0.load(Ordering::Relaxed))
    }
}

/// One `reqwest` client set and the proxy rule it follows. Cheap to clone.
///
/// The underlying clients are rebuilt when the VPN gate publishes new proxy
/// credentials, so a long-lived client picks them up without a restart.
#[derive(Clone)]
pub struct Client {
    clients: Arc<RwLock<Arc<Clients>>>,
    rule: Option<Arc<ProxyRule>>,
    explicit: Option<ExplicitProxy>,
    category: Egress,
    meter: Option<NetworkMeter>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Client")
            .field("proxied", &self.rule.is_some())
            .field("category", &self.category)
            .finish_non_exhaustive()
    }
}

/// rustls needs a process-wide crypto provider; this build carries ring only.
fn install_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which serves too.
        #[expect(
            deprecated,
            reason = "the ring provider iroh's TLS uses; the post-quantum one needs aws-lc-rs"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// A client builder that trusts the machine's CA certificates, or Mozilla's,
/// built into the binary, when the machine has none: a minimal Linux without
/// the `ca-certificates` package, where every client would fail to build.
fn client_builder() -> reqwest::ClientBuilder {
    static SYSTEM_ROOTS: LazyLock<bool> = LazyLock::new(|| {
        let built = reqwest::Client::builder().no_proxy().build();
        if let Err(error) = &built {
            tracing::warn!(
                ?error,
                "cannot use this system's CA certificates; using the built-in ones"
            );
        }
        built.is_ok()
    });
    install_crypto_provider();
    let builder = reqwest::Client::builder();
    if *SYSTEM_ROOTS {
        builder
    } else {
        builder.tls_certs_only(built_in_roots())
    }
}

fn built_in_roots() -> impl Iterator<Item = reqwest::Certificate> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der).ok())
}

fn build_clients(
    rule: Option<&ProxyRule>,
    category: Egress,
    explicit: Option<&ExplicitProxy>,
    vpn_auth: Option<&str>,
    resolve: Option<(&str, SocketAddr)>,
) -> Clients {
    let builder = || {
        let mut builder = client_builder()
            .user_agent(user_agent())
            // Proxies come from the rule alone, never from the process
            // environment behind its back.
            .no_proxy();
        if let Some((host, addr)) = resolve {
            builder = builder.resolve(host, addr);
        }
        if let Some(explicit) = explicit {
            if let Ok(mut proxy) = reqwest::Proxy::all(explicit.url.clone()) {
                if let Some(auth) = &explicit.auth {
                    proxy = proxy.custom_http_auth(auth.clone());
                }
                builder = builder.proxy(proxy);
            }
        } else if let Some(rule) = rule {
            let auth = rule.auth().cloned();
            let routing = rule.clone();
            let mut proxy =
                reqwest::Proxy::custom(move |url| routing.proxy_for(category, url).cloned());
            if rule.is_vpn() {
                if let Some(value) = vpn_auth
                    && let Ok(header) = HeaderValue::from_str(value)
                {
                    proxy = proxy.custom_http_auth(header);
                }
            } else if let Some((user, pass)) = auth {
                proxy = proxy.basic_auth(&user, &pass);
            }
            builder = builder.proxy(proxy);
        }
        builder
    };
    #[expect(
        clippy::expect_used,
        reason = "fails only when TLS cannot initialise, and the ring provider is installed above"
    )]
    let inner = builder()
        .build()
        .expect("an HTTP client with the ring TLS provider");
    #[expect(
        clippy::expect_used,
        reason = "fails only when TLS cannot initialise, and the ring provider is installed above"
    )]
    let no_redirect = builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("an HTTP client with the ring TLS provider");
    Clients {
        inner,
        no_redirect,
        vpn_auth: vpn_auth.map(str::to_owned),
    }
}

/// A client that sends everything through `proxy`, for the proxy test.
pub(crate) fn proxy_test_client(
    proxy: reqwest::Proxy,
    connect: Duration,
    answer: Duration,
) -> reqwest::Result<reqwest::Client> {
    client_builder()
        .user_agent(user_agent())
        .no_proxy()
        .proxy(proxy)
        .connect_timeout(connect)
        .read_timeout(answer)
        .build()
}

impl Client {
    /// A client for the `other` egress category: the configured proxy
    /// applies, except to hosts the proxy rules send direct and when
    /// `proxy.other` is off.
    pub fn new(config: &Config) -> Self {
        Self::for_category(Egress::Other, config)
    }

    /// A client for one egress category (`Mydia.Net.Egress`): the proxy
    /// applies when configured, the category is on, and the host is not
    /// bypassed.
    pub fn for_category(category: Egress, config: &Config) -> Self {
        let rule = ProxyRule::from_config(config).map(Arc::new);
        let vpn_auth = rule.as_ref().filter(|r| r.is_vpn()).and_then(|_| {
            vpn::proxy_headers()
                .into_iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"))
                .map(|(_, value)| value)
        });
        let clients = Arc::new(build_clients(
            rule.as_deref(),
            category,
            None,
            vpn_auth.as_deref(),
            None,
        ));
        Self {
            clients: Arc::new(RwLock::new(clients)),
            rule,
            explicit: None,
            category,
            meter: None,
        }
    }

    /// A client that always goes through `proxy_url` with `proxy_headers`
    /// (`Mydia.Vpn.LeakCheck.proxy_request/1`), bypassing the normal routing.
    pub fn for_proxy(proxy_url: &Url, proxy_headers: &[(String, String)]) -> Self {
        let auth = proxy_headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"))
            .and_then(|(_, value)| HeaderValue::from_str(value).ok());
        let explicit = ExplicitProxy {
            url: proxy_url.clone(),
            auth,
        };
        let clients = Arc::new(build_clients(
            None,
            Egress::Other,
            Some(&explicit),
            None,
            None,
        ));
        Self {
            clients: Arc::new(RwLock::new(clients)),
            rule: None,
            explicit: Some(explicit),
            category: Egress::Other,
            meter: None,
        }
    }

    /// A client that is never proxied (Elixir's `:direct` category).
    pub fn direct() -> Self {
        let clients = Arc::new(build_clients(None, Egress::Other, None, None, None));
        Self {
            clients: Arc::new(RwLock::new(clients)),
            rule: None,
            explicit: None,
            category: Egress::Other,
            meter: None,
        }
    }

    /// The same client, with the time of its requests added to `meter`.
    #[must_use]
    pub fn metered(mut self, meter: NetworkMeter) -> Self {
        self.meter = Some(meter);
        self
    }

    /// The current underlying clients, rebuilt when the VPN gate's proxy
    /// credentials changed since the last build.
    fn clients(&self) -> Arc<Clients> {
        let desired = self.desired_vpn_auth();
        {
            let guard = self.clients.read().unwrap_or_else(PoisonError::into_inner);
            if guard.vpn_auth == desired {
                return Arc::clone(&guard);
            }
        }
        let mut guard = self.clients.write().unwrap_or_else(PoisonError::into_inner);
        if guard.vpn_auth != desired {
            *guard = Arc::new(build_clients(
                self.rule.as_deref(),
                self.category,
                self.explicit.as_ref(),
                desired.as_deref(),
                None,
            ));
        }
        Arc::clone(&guard)
    }

    fn desired_vpn_auth(&self) -> Option<String> {
        if self.explicit.is_some() {
            return None;
        }
        self.rule.as_ref().filter(|rule| rule.is_vpn())?;
        vpn::proxy_headers()
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("proxy-authorization"))
            .map(|(_, value)| value)
    }

    pub(crate) fn url(&self, url: &str) -> Result<Url, NetError> {
        let url = Url::parse(url).map_err(|e| NetError::Url(e.to_string()))?;
        if self
            .rule
            .as_ref()
            .is_some_and(|rule| rule.refuses(self.category, &url))
        {
            return Err(NetError::ProxyUnavailable);
        }
        Ok(url)
    }

    /// Checks `url` for this client's egress category before any DNS lookup
    /// or connection: a malformed URL is [`NetError::Url`], and a request the
    /// category's proxy cannot carry (the VPN target while the VPN gate is
    /// down) is [`NetError::ProxyUnavailable`].
    pub fn check_url(&self, url: &str) -> Result<(), NetError> {
        self.url(url).map(|_| ())
    }

    /// [`gate::resolve`] for a request this client will send. When the
    /// built-in VPN carries it, the name is looked up through the VPN, which
    /// keeps it from the resolver outside; if the VPN is down or its resolver
    /// does not answer, that is an error and no other resolver is asked.
    pub async fn resolve(&self, url: &Url, policy: AddressPolicy) -> Result<Target, GateError> {
        self.check_url(url.as_str()).map_err(|error| {
            GateError::Unresolvable(vpn::blocking_message().unwrap_or_else(|| error.to_string()))
        })?;
        let vpn_proxy = self
            .rule
            .as_ref()
            .and_then(|rule| rule.vpn_proxy_for(self.category, url));
        gate::resolve_with(url, policy, vpn_proxy).await
    }

    /// How the proxy that carried a request for `url` failed it
    /// (`Mydia.Net.Proxy.describe_error/3`), naming the proxy but never its
    /// credentials. `None` when the request goes direct, or when the proxy is
    /// not where it failed.
    ///
    /// Over plain http the proxy's own refusal arrives as an answer: pass that
    /// one as `NetError::Status(407)`.
    pub fn describe_proxy_error(&self, url: &Url, error: &NetError) -> Option<String> {
        if matches!(error, NetError::ProxyUnavailable) {
            return Some(vpn::blocking_message().unwrap_or_else(|| error.to_string()));
        }
        let proxy = match (&self.explicit, &self.rule) {
            (Some(explicit), _) => &explicit.url,
            (None, Some(rule)) => rule.proxy_for(self.category, url)?,
            (None, None) => return None,
        };
        let endpoint = proxy::endpoint(proxy);
        match error {
            NetError::Status(407) if url.scheme() == "http" => {
                Some(format!("proxy {endpoint} requires authentication"))
            }
            NetError::Request(text) if text.contains("proxy authorization required") => {
                Some(format!("proxy {endpoint} requires authentication"))
            }
            NetError::Request(text) if text.contains("tunnel error: unsuccessful") => {
                Some(format!("proxy {endpoint} refused the tunnel"))
            }
            // The TLS handshake runs with the site, inside the tunnel.
            NetError::Request(text)
                if text.contains("certificate") || text.contains("fatal alert") =>
            {
                None
            }
            NetError::Request(text) => {
                let cause = text.rsplit(": ").next().unwrap_or(text);
                Some(format!(
                    "connection through proxy {endpoint} failed: {cause}"
                ))
            }
            _ => None,
        }
    }

    pub(crate) async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, NetError> {
        request
            .send()
            .await
            .map_err(|e| NetError::Request(describe(e)))
    }

    /// `GET url`, expecting a 2xx JSON body. `timeout` bounds the whole
    /// exchange, connect included.
    pub async fn get_json(&self, url: &str, timeout: Duration) -> Result<Value, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let response = self
            .send(
                inner
                    .get(url)
                    .header(reqwest::header::ACCEPT, "application/json")
                    .timeout(timeout),
            )
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        let bytes = read_body(response, DEFAULT_MAX_BODY).await?;
        serde_json::from_slice(&bytes).map_err(|e| NetError::Decode(e.to_string()))
    }

    /// `GET url`, expecting a 2xx body, returned as text.
    pub async fn get_text(&self, url: &str, timeout: Duration) -> Result<String, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let response = self.send(inner.get(url).timeout(timeout)).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        let bytes = read_body(response, DEFAULT_MAX_BODY).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// `GET url`, expecting a 2xx body, for a caller that processes it while it
    /// downloads and sets its own size limit. `timeout` bounds the whole
    /// exchange, reading the body included.
    pub async fn get_stream(&self, url: &str, timeout: Duration) -> Result<BodyStream, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let response = self.send(inner.get(url).timeout(timeout)).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        Ok(BodyStream {
            length: response.content_length(),
            response,
        })
    }

    /// `GET url`, streaming a 2xx body into `dest` in chunks (never buffered
    /// whole) and returning the number of bytes written. The destination is
    /// created (or truncated) only after a 2xx answer with an acceptable
    /// `max_bytes` body size, so a non-success status leaves an existing file
    /// untouched and creates none. A body larger than `max_bytes` fails with
    /// [`NetError::TooLarge`], and any failure after the destination was
    /// created removes it. Neither error text carries the URL or the
    /// destination path.
    pub async fn download_to_file(
        &self,
        url: &str,
        dest: &Path,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<u64, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let mut response = self.send(inner.get(url).timeout(timeout)).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > max_bytes as u64)
        {
            return Err(NetError::TooLarge(max_bytes));
        }
        let mut file = tokio::fs::File::create(dest)
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        let result = stream_body(&mut response, &mut file, max_bytes).await;
        if result.is_err() {
            drop(file);
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }

    /// `GET url` into `dest`, resuming at `offset` bytes when positive: sends
    /// `Range: bytes={offset}-` and appends a 206 answer to `dest`; a 200
    /// answer restarts from byte 0, replacing `dest`. Returns the total bytes
    /// now in `dest`. A non-2xx answer leaves `dest` untouched; a failure
    /// while streaming leaves the bytes already written for a later resume.
    /// `max_bytes` caps the total file size.
    pub async fn download_to_file_resume(
        &self,
        url: &str,
        dest: &Path,
        offset: u64,
        timeout: Duration,
        max_bytes: usize,
    ) -> Result<u64, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let mut builder = inner.get(url).timeout(timeout);
        if offset > 0 {
            builder = builder.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let mut response = self.send(builder).await?;
        let status = response.status();
        let resuming = offset > 0 && status.as_u16() == 206;
        if !resuming && !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        let base_total = if resuming { offset } else { 0 };
        if let Some(length) = response.content_length()
            && base_total.saturating_add(length) > max_bytes as u64
        {
            return Err(NetError::TooLarge(max_bytes));
        }
        let mut file = if resuming {
            tokio::fs::OpenOptions::new().append(true).open(dest).await
        } else {
            tokio::fs::File::create(dest).await
        }
        .map_err(|e| NetError::Io(e.to_string()))?;
        let result = stream_body_from(&mut response, &mut file, base_total, max_bytes).await;
        if let Err(error) = result {
            drop(file);
            if !resuming {
                let _ = tokio::fs::remove_file(dest).await;
            }
            return Err(error);
        }
        result
    }

    /// `POST url` with a JSON body. Any status is an answer.
    pub async fn post_json<B: Serialize + ?Sized>(
        &self,
        url: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<JsonReply, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let response = self
            .send(inner.post(url).json(body).timeout(timeout))
            .await?;
        let status = response.status().as_u16();
        let bytes = read_body(response, DEFAULT_MAX_BODY).await?;
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(JsonReply { status, body })
    }

    /// `DELETE url`; returns the status. Any status is an answer.
    pub async fn delete(&self, url: &str, timeout: Duration) -> Result<u16, NetError> {
        let url = self.url(url)?;
        let inner = self.clients().inner.clone();
        let response = self.send(inner.delete(url).timeout(timeout)).await?;
        Ok(response.status().as_u16())
    }

    /// Sends a caller-built request (`GET`/`POST`/`PUT`/... with headers and
    /// body); any status is an answer.
    pub async fn raw(
        &self,
        request: crate::raw::RawRequest,
    ) -> Result<crate::raw::RawReply, NetError> {
        let started = Instant::now();
        let reply = self.exchange(request).await;
        if let Some(NetworkMeter(total)) = &self.meter {
            let spent = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            total.fetch_add(spent, Ordering::Relaxed);
        }
        reply
    }

    async fn exchange(
        &self,
        request: crate::raw::RawRequest,
    ) -> Result<crate::raw::RawReply, NetError> {
        let mut url = self.url(&request.url)?;
        if !request.query.is_empty() {
            let mut pairs = url.query_pairs_mut();
            for (k, v) in &request.query {
                pairs.append_pair(k, v);
            }
        }
        let clients = match &request.resolve {
            Some((host, addr)) => {
                let vpn_auth = self.desired_vpn_auth();
                Arc::new(build_clients(
                    self.rule.as_deref(),
                    self.category,
                    self.explicit.as_ref(),
                    vpn_auth.as_deref(),
                    Some((host.as_str(), *addr)),
                ))
            }
            None => self.clients(),
        };
        let client = if request.redirects {
            &clients.inner
        } else {
            &clients.no_redirect
        };
        let mut builder = match request.method {
            crate::raw::Method::Get => client.get(url),
            crate::raw::Method::Post => client.post(url),
            crate::raw::Method::Put => client.put(url),
            crate::raw::Method::Delete => client.delete(url),
            crate::raw::Method::Patch => client.patch(url),
            crate::raw::Method::Head => client.head(url),
            crate::raw::Method::Options => client.request(reqwest::Method::OPTIONS, url),
            crate::raw::Method::Trace => client.request(reqwest::Method::TRACE, url),
            crate::raw::Method::Connect => client.request(reqwest::Method::CONNECT, url),
        }
        .timeout(request.timeout);
        if let Some(content_type) = &request.content_type {
            builder = builder.header(reqwest::header::CONTENT_TYPE, content_type.as_str());
        }
        for (name, value) in &request.headers {
            // As bytes: a `&str` value may only hold visible ASCII.
            builder = builder.header(name.as_str(), value.as_bytes());
        }
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        } else if let Some(json) = &request.json {
            builder = builder.json(json);
        }
        let response = self.send(builder).await?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let body = read_body(response, request.max_bytes.unwrap_or(DEFAULT_MAX_BODY)).await?;
        Ok(crate::raw::RawReply {
            status,
            headers,
            body,
        })
    }
}

/// Buffers the body of `response`, failing with [`NetError::TooLarge`] once
/// it exceeds `max_bytes`.
async fn read_body(mut response: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, NetError> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| NetError::Request(describe(e)))?
    {
        if body.len() + chunk.len() > max_bytes {
            return Err(NetError::TooLarge(max_bytes));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Reads `response` into `file`, failing with [`NetError::TooLarge`] once
/// more than `max_bytes` would be written.
async fn stream_body(
    response: &mut reqwest::Response,
    file: &mut tokio::fs::File,
    max_bytes: usize,
) -> Result<u64, NetError> {
    stream_body_from(response, file, 0, max_bytes).await
}

/// Reads `response` into `file` starting from `base_total` bytes already in
/// the file, returning the total byte count.
async fn stream_body_from(
    response: &mut reqwest::Response,
    file: &mut tokio::fs::File,
    base_total: u64,
    max_bytes: usize,
) -> Result<u64, NetError> {
    let mut total = base_total;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| NetError::Request(describe(e)))?
    {
        let next = total.saturating_add(chunk.len() as u64);
        if next > max_bytes as u64 {
            return Err(NetError::TooLarge(max_bytes));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| NetError::Io(e.to_string()))?;
        total = next;
    }
    file.flush()
        .await
        .map_err(|e| NetError::Io(e.to_string()))?;
    Ok(total)
}

/// The error with its causes, never the URL (which can carry credentials).
pub(crate) fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
