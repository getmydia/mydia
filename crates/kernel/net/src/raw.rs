//! Requests whose caller reads the status, headers and raw body itself:
//! provider clients that map statuses to their own errors and download
//! bytes that are not JSON (subtitle files, archives).

use std::time::Duration;

use serde_json::Value;

/// The HTTP method of a [`RawRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
    Patch,
    Head,
}

/// A request built by the caller: query pairs are appended to the URL. The
/// body is either `json` (sent with `content-type: application/json`, unless
/// overridden) or `body` (raw bytes with an optional `content_type`).
#[derive(Debug, Clone)]
pub struct RawRequest {
    pub method: Method,
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub json: Option<Value>,
    pub body: Option<Vec<u8>>,
    pub content_type: Option<String>,
    pub timeout: Duration,
    /// Follow redirects automatically. Off for a caller that revalidates
    /// each hop itself (the custom-URL import provider's SSRF guard).
    pub redirects: bool,
}

impl RawRequest {
    /// A `GET url` with no query, headers or body.
    pub fn get(url: impl Into<String>, timeout: Duration) -> Self {
        Self::method(Method::Get, url, timeout)
    }

    /// A request with `method` and no query, headers or body.
    pub fn method(method: Method, url: impl Into<String>, timeout: Duration) -> Self {
        Self {
            method,
            url: url.into(),
            query: Vec::new(),
            headers: Vec::new(),
            json: None,
            body: None,
            content_type: None,
            timeout,
            redirects: true,
        }
    }

    /// A `POST url` with `body` as JSON.
    pub fn post_json(url: impl Into<String>, body: Value, timeout: Duration) -> Self {
        Self {
            method: Method::Post,
            json: Some(body),
            ..Self::get(url, timeout)
        }
    }

    /// Sends `body` verbatim, optionally with `content_type`. Takes precedence
    /// over `json` if both are set.
    #[must_use]
    pub fn raw_body(mut self, body: impl Into<Vec<u8>>, content_type: Option<&str>) -> Self {
        self.body = Some(body.into());
        self.content_type = content_type.map(str::to_owned);
        self
    }

    /// Returns redirect answers instead of following them.
    #[must_use]
    pub fn no_redirects(mut self) -> Self {
        self.redirects = false;
        self
    }

    /// Sends `body` as JSON.
    #[must_use]
    pub fn json(mut self, body: Value) -> Self {
        self.json = Some(body);
        self
    }

    #[must_use]
    pub fn query(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.query.push((key.into(), value.into()));
        self
    }

    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

/// Any answer: status, headers (names lowercased) and the body bytes.
#[derive(Debug, Clone)]
pub struct RawReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl RawReply {
    /// The first header named `name` (lowercase).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// The body as JSON, `None` when it is not.
    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
}
