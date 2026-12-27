//! Feeds the system `ErrorTracker` from unhandled HTTP errors
//! (`MydiaWeb.ErrorTrackerFilter` and the `ErrorTracker` Plug integration).
//!
//! Only internal (`500`) responses are recorded, like Elixir's exception
//! tracking: expected 4xx answers and deliberate 503s are not crashes. The
//! request context carries the same `request.*` keys and sanitising as
//! Elixir's filter: the iCal feed token never reaches the stored path, query
//! values under sensitive keys are redacted, and `authorization`, `cookie`,
//! `set-cookie` and `x-api-key` headers are replaced with `[REDACTED]`.

use std::any::Any;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use mydia_core::error_report::{ErrorReport, PANIC_KIND};
use mydia_http::{AppState, InternalErrorDetail};
use mydia_system::System;
use mydia_system::crash_reporter::CrashReporter;
use mydia_system::errors::NewErrorOccurrence;
use serde_json::{Map, Value, json};

const REDACTED: &str = "[REDACTED]";
/// The kind of a `500` that did not come from a typed error or a panic.
const FALLBACK_KIND: &str = "HTTPInternalError";

fn sensitive_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "password",
        "secret",
        "api_key",
        "apikey",
        "token",
        "auth",
        "bearer",
        "credentials",
        "private_key",
        "private",
        "key",
        "jwt",
        "session",
        "cookie",
    ]
    .iter()
    .any(|needle| key.contains(needle))
}

/// `/calendar/feed/:token` and `/stream/:token/:filename` carry their whole
/// credential in the path (a stream link never expires).
fn redact_path(path: &str) -> String {
    for prefix in ["/calendar/feed/", "/stream/"] {
        if path.starts_with(prefix) {
            return format!("{prefix}{REDACTED}");
        }
    }
    path.to_owned()
}

fn redact_query(query: &str) -> String {
    if query.is_empty() {
        return String::new();
    }
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| {
            if sensitive_key(&key) {
                (key.into_owned(), REDACTED.to_owned())
            } else {
                (key.into_owned(), value.into_owned())
            }
        })
        .collect();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.extend_pairs(pairs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    serializer.finish()
}

/// A `Referer` is a URL of this server or another, so it gets the same path
/// and query redaction as the request's own; one that does not parse is
/// dropped whole.
fn redact_referer(referer: &str) -> String {
    let Ok(mut url) = url::Url::parse(referer) else {
        return REDACTED.to_owned();
    };
    let path = redact_path(url.path());
    let query = url.query().map(redact_query);
    url.set_path(&path);
    url.set_query(query.as_deref());
    url.to_string()
}

fn redact_headers(headers: &HeaderMap) -> Value {
    let mut map = Map::new();
    for (name, value) in headers {
        let name = name.as_str().to_ascii_lowercase();
        let value = if matches!(
            name.as_str(),
            "authorization" | "cookie" | "set-cookie" | "x-api-key"
        ) {
            REDACTED.to_owned()
        } else if name == "referer" {
            redact_referer(value.to_str().unwrap_or_default())
        } else {
            value.to_str().map_or_else(
                |_| String::from_utf8_lossy(value.as_bytes()).into_owned(),
                str::to_owned,
            )
        };
        map.insert(name, Value::String(value));
    }
    Value::Object(map)
}

/// Elixir's Plug integration prefers a single `X-Forwarded-For` hop, then the
/// socket peer.
fn remote_ip(headers: &HeaderMap, extensions: &axum::http::Extensions) -> String {
    if let Some(forwarded) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return forwarded.to_owned();
    }
    extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |info| info.0.ip())
        .to_string()
}

fn context(
    method: &str,
    path: &str,
    query: &str,
    host: Option<&str>,
    headers: &HeaderMap,
    ip: &str,
) -> Value {
    let mut map = Map::new();
    if let Some(host) = host {
        map.insert("request.host".to_owned(), Value::String(host.to_owned()));
    }
    map.insert("request.path".to_owned(), Value::String(redact_path(path)));
    map.insert(
        "request.query".to_owned(),
        Value::String(redact_query(query)),
    );
    map.insert(
        "request.method".to_owned(),
        Value::String(method.to_owned()),
    );
    map.insert("request.ip".to_owned(), Value::String(ip.to_owned()));
    map.insert("request.headers".to_owned(), redact_headers(headers));
    Value::Object(map)
}

/// The response `CatchPanicLayer` returns for a panicking handler: a 500 in
/// the API error shape, carrying the panic message for the error tracker.
#[expect(
    clippy::needless_pass_by_value,
    reason = "CatchPanicLayer::custom requires this handler signature"
)]
pub fn panic_response(payload: Box<dyn Any + Send + 'static>) -> Response {
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "handler panicked".to_owned());
    tracing::error!(%message, "request handler panicked");
    let mut response = (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": { "code": "internal", "message": "internal error" } })),
    )
        .into_response();
    response.extensions_mut().insert(InternalErrorDetail {
        message: format!("panic: {message}"),
        exception: Some(PANIC_KIND.to_owned()),
    });
    response
}

/// Records an occurrence for every internal (`500`) response.
pub async fn track(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or("").to_owned();
    let headers = request.headers().clone();
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| request.uri().authority().map(|a| a.as_str().to_owned()));
    let ip = remote_ip(&headers, request.extensions());
    let response = next.run(request).await;
    if response.status() != StatusCode::INTERNAL_SERVER_ERROR {
        return response;
    }
    let (detail, kind) = response
        .extensions()
        .get::<InternalErrorDetail>()
        .map_or_else(
            || {
                (
                    "unhandled internal error".to_owned(),
                    FALLBACK_KIND.to_owned(),
                )
            },
            |detail| {
                (
                    detail.message.clone(),
                    detail
                        .exception
                        .clone()
                        .unwrap_or_else(|| FALLBACK_KIND.to_owned()),
                )
            },
        );
    let sanitized_path = redact_path(&path);
    let mut report = ErrorReport::new(kind, detail).source(
        format!("HTTP {}", response.status().as_u16()),
        format!("{method} {sanitized_path}"),
    );
    report.context = match context(&method, &path, &query, host.as_deref(), &headers, &ip) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    let occurrence = NewErrorOccurrence::from_report(report.clone());
    let system = System::new(state.db.clone(), state.clock.clone());
    if let Err(error) = system.record_error(occurrence).await {
        tracing::warn!(%error, "could not record a tracked error");
    }
    if let Some(crash) = state.services.get::<CrashReporter>() {
        crash.report_event(&report);
    }
    response
}

/// Request attributes used to build the tracked context (kept for tests and
/// callers that need the same redaction outside the middleware).
#[cfg(test)]
fn sanitized_request_context(method: &str, path: &str, query: &str, headers: &HeaderMap) -> Value {
    context(method, path, query, Some("localhost"), headers, "127.0.0.1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referer_is_redacted_like_the_request() {
        for (referer, expected) in [
            (
                "https://m.example/stream/secret/Movie.mkv",
                "https://m.example/stream/[REDACTED]",
            ),
            (
                "https://m.example/auth/auto-login?token=secret&x=1",
                "https://m.example/auth/auto-login?token=%5BREDACTED%5D&x=1",
            ),
            ("https://m.example/movies", "https://m.example/movies"),
            ("/stream/secret/Movie.mkv", "[REDACTED]"),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(header::REFERER, referer.parse().unwrap());
            assert_eq!(redact_headers(&headers)["referer"], expected);
        }
    }

    #[test]
    fn redaction_matches_the_elixir_filter() {
        assert_eq!(
            redact_path("/calendar/feed/secret-token"),
            "/calendar/feed/[REDACTED]"
        );
        assert_eq!(
            redact_path("/stream/secret-token/Movie.mkv"),
            "/stream/[REDACTED]"
        );
        assert_eq!(
            redact_path("/api/v1/library/movies"),
            "/api/v1/library/movies"
        );

        let query = redact_query("api_key=abc&token=def&page=2&Password=hunter2");
        assert!(!query.contains("abc"), "{query}");
        assert!(!query.contains("def"), "{query}");
        assert!(!query.contains("hunter2"), "{query}");
        assert!(query.contains("page=2"), "{query}");
        assert!(query.contains("api_key=%5BREDACTED%5D"), "{query}");

        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        headers.insert(header::COOKIE, "mydia_session=secret".parse().unwrap());
        headers.insert("x-api-key", "key".parse().unwrap());
        headers.insert("accept", "application/json".parse().unwrap());
        let redacted = redact_headers(&headers);
        assert_eq!(redacted["authorization"], "[REDACTED]");
        assert_eq!(redacted["cookie"], "[REDACTED]");
        assert_eq!(redacted["x-api-key"], "[REDACTED]");
        assert_eq!(redacted["accept"], "application/json");
    }

    #[test]
    fn panic_response_is_a_500_with_the_panic_message() {
        let response = panic_response(Box::new("boom".to_owned()));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let detail = response.extensions().get::<InternalErrorDetail>().unwrap();
        assert_eq!(detail.message, "panic: boom");
        assert_eq!(detail.exception.as_deref(), Some("RuntimeError"));
    }

    #[test]
    fn sanitized_request_context_redacts_like_the_middleware() {
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", "leak".parse().unwrap());
        let context = sanitized_request_context("GET", "/calendar/feed/x", "token=y", &headers);
        assert_eq!(context["request.path"], "/calendar/feed/[REDACTED]");
        assert_eq!(context["request.query"], "token=%5BREDACTED%5D");
        assert_eq!(context["request.headers"]["x-api-key"], "[REDACTED]");
    }
}
