//! HTTP plumbing shared by the download client adapters. All requests go
//! through `mydia_net::Client::direct()`, matching Elixir's
//! `Client.HTTP.new_request/1` (`Egress.new(:direct, ...)`).

use base64::Engine as _;
use std::sync::LazyLock;
use std::time::Duration;

use mydia_net::{Client, Method, NetError, RawReply, RawRequest};
use serde_json::Value;

use super::ClientError;

/// Default request timeout (Elixir `@default_timeout 30_000`).
pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

fn client() -> &'static Client {
    static CLIENT: LazyLock<Client> = LazyLock::new(Client::direct);
    &CLIENT
}

fn map_net_error(err: NetError) -> ClientError {
    match err {
        NetError::ProxyUnavailable => ClientError::connection_failed(err.to_string()),
        NetError::Url(message) => ClientError::invalid_config(message),
        NetError::Request(message) => {
            if message.to_ascii_lowercase().contains("timed out")
                || message.to_ascii_lowercase().contains("timeout")
            {
                ClientError::Timeout(message)
            } else {
                ClientError::connection_failed(message)
            }
        }
        NetError::Status(status) => {
            ClientError::api_error(format!("Unexpected response status: HTTP {status}"))
        }
        NetError::Decode(message) => ClientError::parse_error(message),
        NetError::Io(message) => ClientError::connection_failed(message),
        NetError::TooLarge(_) => ClientError::connection_failed(err.to_string()),
    }
}

/// Send a request through the shared direct client.
pub(crate) async fn send(request: RawRequest) -> Result<RawReply, ClientError> {
    send_with(client(), request).await
}

/// Send a request through `net` (an adapter's indexer egress client).
pub(crate) async fn send_with(net: &Client, request: RawRequest) -> Result<RawReply, ClientError> {
    net.raw(request).await.map_err(map_net_error)
}

/// A request with the adapter timeout.
pub(crate) fn request(method: Method, url: impl Into<String>) -> RawRequest {
    RawRequest::method(method, url, TIMEOUT)
}

/// URL-encoded form body.
pub(crate) fn form_body(params: &[(&str, String)]) -> Vec<u8> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in params {
        serializer.append_pair(key, value);
    }
    serializer.finish().into_bytes()
}

/// A small multipart/form-data builder for file uploads and form fields.
pub(crate) struct Multipart {
    boundary: String,
    body: Vec<u8>,
}

impl Multipart {
    pub fn new() -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self {
            boundary: format!("----mydia-boundary-{count}-{:?}", std::process::id()),
            body: Vec::new(),
        }
    }

    pub fn text(mut self, name: &str, value: &str) -> Self {
        self.line(&format!(
            "--{}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n",
            self.boundary
        ));
        self.body.extend_from_slice(value.as_bytes());
        self.body.extend_from_slice(b"\r\n");
        self
    }

    pub fn file(mut self, name: &str, filename: &str, content_type: &str, bytes: &[u8]) -> Self {
        self.line(&format!(
            "--{}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {content_type}\r\n\r\n",
            self.boundary
        ));
        self.body.extend_from_slice(bytes);
        self.body.extend_from_slice(b"\r\n");
        self
    }

    fn line(&mut self, text: &str) {
        self.body.extend_from_slice(text.as_bytes());
    }

    pub fn finish(mut self) -> (Vec<u8>, String) {
        self.line(&format!("--{}--\r\n", self.boundary));
        (
            self.body,
            format!("multipart/form-data; boundary={}", self.boundary),
        )
    }
}

/// Map a non-2xx status to the adapter error taxonomy.
pub(crate) fn status_error(reply: &RawReply, context: &str) -> ClientError {
    let status = reply.status;
    if status == 401 || status == 403 {
        return ClientError::authentication_failed("Invalid username or password");
    }
    if status == 404 {
        return ClientError::not_found("Torrent not found");
    }
    if status == 429 {
        return ClientError::api_error(format!("{context}: rate-limited"));
    }
    if (500..600).contains(&status) {
        return ClientError::network_error(format!("{context}: HTTP {status}"));
    }
    ClientError::api_error(format!("{context}: HTTP {status}"))
}

/// Parse a reply body as JSON, returning an error for an empty/malformed body.
pub(crate) fn json_body(reply: &RawReply) -> Result<Value, ClientError> {
    serde_json::from_slice(&reply.body)
        .map_err(|err| ClientError::parse_error(format!("Unexpected response body: {err}")))
}

/// Basic authentication header value.
pub(crate) fn basic_auth(username: Option<&str>, password: Option<&str>) -> Option<String> {
    let username = username.filter(|v| !v.is_empty())?;
    let password = password.unwrap_or("");
    let encoded =
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
    Some(format!("Basic {encoded}"))
}
