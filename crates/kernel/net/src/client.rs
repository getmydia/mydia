//! The shared outbound client.

use std::sync::{Arc, Once};
use std::time::Duration;

use mydia_config::Config;
use serde::Serialize;
use serde_json::Value;
use url::Url;

use crate::proxy::{Egress, ProxyRule};

/// `BUILD_VERSION` at compile time, `0.0.0-dev` when the build set none.
const BUILD_VERSION: &str = match option_env!("BUILD_VERSION") {
    Some(v) => v,
    None => "0.0.0-dev",
};

/// The generic user agent every request carries: `mydia/<BUILD_VERSION>`.
pub fn user_agent() -> String {
    format!("mydia/{BUILD_VERSION}")
}

/// Why a request produced no usable answer.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// The proxy this request must use cannot carry it (the VPN target
    /// without a VPN). Nothing was sent.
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
    /// The body was not the JSON expected.
    #[error("invalid response body: {0}")]
    Decode(String),
}

/// A response to [`Client::post_json`]: its status and its body as JSON
/// (`Null` when empty or not JSON).
#[derive(Debug, Clone, PartialEq)]
pub struct JsonReply {
    pub status: u16,
    pub body: Value,
}

/// One `reqwest` client and the proxy rule it follows. Cheap to clone.
#[derive(Clone)]
pub struct Client {
    pub(crate) inner: reqwest::Client,
    pub(crate) no_redirect: reqwest::Client,
    rule: Option<Arc<ProxyRule>>,
    category: Egress,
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
        #[allow(
            deprecated,
            reason = "the ring provider iroh's TLS uses; the post-quantum one needs aws-lc-rs"
        )]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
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
        Self::build(ProxyRule::from_config(config), category)
    }

    /// A client that is never proxied (Elixir's `:direct` category).
    pub fn direct() -> Self {
        Self::build(None, Egress::Other)
    }

    fn build(rule: Option<ProxyRule>, category: Egress) -> Self {
        install_crypto_provider();
        let rule = rule.map(Arc::new);
        let builder = || {
            let mut builder = reqwest::Client::builder()
                .user_agent(user_agent())
                // Proxies come from the rule alone, never from the process
                // environment behind its back.
                .no_proxy();
            if let Some(rule) = &rule {
                let auth = rule.auth().cloned();
                let routing = rule.clone();
                let mut proxy =
                    reqwest::Proxy::custom(move |url| routing.proxy_for(category, url).cloned());
                if let Some((user, pass)) = auth {
                    proxy = proxy.basic_auth(&user, &pass);
                }
                builder = builder.proxy(proxy);
            }
            builder
        };
        #[allow(
            clippy::expect_used,
            reason = "fails only when TLS cannot initialise, and the ring provider is installed above"
        )]
        let inner = builder()
            .build()
            .expect("an HTTP client with the ring TLS provider");
        #[allow(
            clippy::expect_used,
            reason = "fails only when TLS cannot initialise, and the ring provider is installed above"
        )]
        let no_redirect = builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("an HTTP client with the ring TLS provider");
        Self {
            inner,
            no_redirect,
            rule,
            category,
        }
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
        let response = self
            .send(
                self.inner
                    .get(url)
                    .header(reqwest::header::ACCEPT, "application/json")
                    .timeout(timeout),
            )
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|e| NetError::Request(describe(e)))?;
        serde_json::from_slice(&bytes).map_err(|e| NetError::Decode(e.to_string()))
    }

    /// `GET url`, expecting a 2xx body, returned as text.
    pub async fn get_text(&self, url: &str, timeout: Duration) -> Result<String, NetError> {
        let url = self.url(url)?;
        let response = self.send(self.inner.get(url).timeout(timeout)).await?;
        let status = response.status();
        if !status.is_success() {
            return Err(NetError::Status(status.as_u16()));
        }
        response
            .text()
            .await
            .map_err(|e| NetError::Request(describe(e)))
    }

    /// `POST url` with a JSON body. Any status is an answer.
    pub async fn post_json<B: Serialize + ?Sized>(
        &self,
        url: &str,
        body: &B,
        timeout: Duration,
    ) -> Result<JsonReply, NetError> {
        let url = self.url(url)?;
        let response = self
            .send(self.inner.post(url).json(body).timeout(timeout))
            .await?;
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|e| NetError::Request(describe(e)))?;
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok(JsonReply { status, body })
    }

    /// `DELETE url`; returns the status. Any status is an answer.
    pub async fn delete(&self, url: &str, timeout: Duration) -> Result<u16, NetError> {
        let url = self.url(url)?;
        let response = self.send(self.inner.delete(url).timeout(timeout)).await?;
        Ok(response.status().as_u16())
    }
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
