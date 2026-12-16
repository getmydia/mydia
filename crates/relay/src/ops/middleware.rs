//! The endpoint stack of `MetadataRelayWeb.Endpoint` and the API router's
//! parser, as axum middleware.
//!
//! Outermost first, as the Elixir endpoint runs its plugs:
//!
//! 1. (static assets, Task 22, mounted outside this stack)
//! 2. [`endpoint_parsers`][]: `Plug.Parsers` (urlencoded, multipart, JSON,
//!    pass `*/*`) and `Plug.MethodOverride`. Its errors are rendered on the
//!    bare conn, as Phoenix does for an exception raised in the endpoint, so
//!    they carry neither the request id nor `private, no-store`: it sits
//!    outside both.
//! 3. [`private_by_default`][]: `MetadataRelayWeb.Plug.PrivateByDefault`.
//! 4. [`request_id`][]: `Plug.RequestId` (plus the request log line of
//!    `Plug.Telemetry`).
//! 5. [`head`][]: `Plug.Head`.
//! 6. [`cors`][]: Corsica with the endpoint's options.
//! 7. [`normalize_path`][]: the routers match on path segments, so `/a//b/`
//!    routes as `/a/b`; the raw path is kept as [`RequestPath`].
//!
//! The API router (`MetadataRelay.Router`) adds [`router_parsers`] (its own
//! `Plug.Parsers`, which answers 415 for an unparsed body of a type it does
//! not pass through), then the response cache (`cache::layer`) and the proxy
//! rate limit (`proxy::proxy_rate_limit`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::http::header::{
    ACCEPT, ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS,
    ACCESS_CONTROL_ALLOW_ORIGIN, ACCESS_CONTROL_REQUEST_HEADERS, ACCESS_CONTROL_REQUEST_METHOD,
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ORIGIN,
};
use axum::http::{HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{Next, from_fn, from_fn_with_state, map_request};
use axum::response::Response;
use base64::Engine;
use mydia_core::error::{Classify, ErrorKind};
use tower::ServiceBuilder;
use tracing::Instrument;

use super::body::{
    self, BodyParams, InvalidEncoding, JSON_LIMIT, MULTIPART_LIMIT, PASS_THROUGH, QUERY_LIMIT,
    RequestPath, URLENCODED_LIMIT,
};
use crate::AppState;

/// The methods `Plug.Parsers` reads a body for.
const BODY_METHODS: [Method; 4] = [Method::POST, Method::PUT, Method::PATCH, Method::DELETE];

/// Plug.Conn's default `cache-control` on a fresh conn.
const PLUG_DEFAULT_CACHE_CONTROL: &str = "max-age=0, private, must-revalidate";

/// Wraps the Phoenix router (dashboards, then the API router) in the
/// endpoint's middleware, outermost first as listed in the module docs.
pub fn endpoint(state: AppState, inner: Router) -> Router {
    Router::new().fallback_service(
        ServiceBuilder::new()
            .layer(from_fn_with_state(state, endpoint_parsers))
            .layer(from_fn(private_by_default))
            .layer(from_fn(request_id))
            .layer(from_fn(head))
            .layer(from_fn(cors))
            .layer(map_request(normalize_path))
            .service(inner),
    )
}

/// An exception `Plug.Parsers` (or `fetch_query_params`) raises, which
/// Phoenix renders through `MetadataRelayWeb.ErrorJSON` / `ErrorHTML`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ParserError {
    /// `Plug.Parsers.ParseError`: a malformed JSON body (400).
    #[error("malformed JSON body")]
    Parse,
    /// `Plug.Parsers.RequestTooLargeError` (413).
    #[error("request body too large")]
    TooLarge,
    /// `Plug.Conn.InvalidQueryError` for invalid UTF-8 (400) or
    /// `Plug.Parsers.BadEncodingError` for a urlencoded body (400).
    #[error("invalid urlencoded params")]
    BadEncoding,
    /// `Plug.Conn.InvalidQueryError` for a query over 1 MB (414).
    #[error("query string too long")]
    QueryTooLong,
    /// `Plug.Parsers.UnsupportedMediaTypeError` (415).
    #[error("unsupported media type")]
    UnsupportedMediaType,
}

impl Classify for ParserError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Invalid
    }
}

impl ParserError {
    pub fn status(self) -> StatusCode {
        match self {
            ParserError::Parse | ParserError::BadEncoding => StatusCode::BAD_REQUEST,
            ParserError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ParserError::QueryTooLong => StatusCode::URI_TOO_LONG,
            ParserError::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        }
    }

    /// `Plug.Conn.Status.reason_phrase/1`, which Phoenix's
    /// `status_message_from_template` uses.
    fn reason_phrase(self) -> &'static str {
        match self {
            ParserError::Parse | ParserError::BadEncoding => "Bad Request",
            ParserError::TooLarge => "Request Entity Too Large",
            ParserError::QueryTooLong => "Request-URI Too Long",
            ParserError::UnsupportedMediaType => "Unsupported Media Type",
        }
    }

    fn json_body(self) -> String {
        match self {
            ParserError::Parse => {
                r#"{"error":"Invalid JSON","message":"Request body must be valid JSON"}"#.to_owned()
            }
            ParserError::TooLarge => r#"{"error":"Request body too large"}"#.to_owned(),
            other => serde_json::json!({"error": other.reason_phrase()}).to_string(),
        }
    }

    /// The error page Phoenix renders on the conn it has: JSON unless the
    /// `accept` header prefers HTML. `cache-control` is Plug's default; the
    /// layers outside the raise point overwrite it if any.
    pub fn response(self, accept: Option<&HeaderValue>) -> Response {
        let (content_type, body) = if prefers_html(accept) {
            ("text/html; charset=utf-8", self.reason_phrase().to_owned())
        } else {
            ("application/json; charset=utf-8", self.json_body())
        };
        let mut resp = Response::new(Body::from(body));
        *resp.status_mut() = self.status();
        resp.headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        resp.headers_mut().insert(
            CACHE_CONTROL,
            HeaderValue::from_static(PLUG_DEFAULT_CACHE_CONTROL),
        );
        resp
    }
}

/// `Phoenix.Controller.accepts(conn, ["json", "html"])` as the error renderer
/// runs it: no header or `*/*` is JSON; otherwise the highest-`q` media range
/// that names one of the two wins, JSON when none does.
fn prefers_html(accept: Option<&HeaderValue>) -> bool {
    let Some(accept) = accept.and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let mut ranges: Vec<(f32, usize, String)> = accept
        .split(',')
        .enumerate()
        .filter_map(|(i, part)| {
            let mut fields = part.split(';');
            let media = fields.next()?.trim().to_ascii_lowercase();
            let q = fields
                .filter_map(|f| f.trim().strip_prefix("q="))
                .find_map(|q| q.parse::<f32>().ok())
                .unwrap_or(1.0);
            (!media.is_empty()).then_some((q, i, media))
        })
        .collect();
    ranges.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, _, media) in ranges {
        match media.as_str() {
            "*/*" | "application/json" | "application/*" => return false,
            "text/html" | "text/*" => return true,
            _ => {}
        }
    }
    false
}

/// `MetadataRelay.IngestRejection.record_parser_error/2`, which the error
/// renderer runs: counts and logs a refused JSON body (`not_json`,
/// `too_large`).
fn record_parser_error(state: &AppState, parts: &axum::http::request::Parts, error: ParserError) {
    crate::ingest_rejection::record_parser_error(state, parts, error);
}

/// `Plug.Parsers` (endpoint options) and `Plug.MethodOverride`.
pub async fn endpoint_parsers(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let (mut parts, body) = req.into_parts();
    let accept = parts.headers.get(ACCEPT).cloned();

    if let Some(query) = parts.uri.query() {
        if query.len() > QUERY_LIMIT {
            return ParserError::QueryTooLong.response(accept.as_ref());
        }
        if body::validate_query(query).is_err() {
            return ParserError::BadEncoding.response(accept.as_ref());
        }
    }

    let mut body = body;
    if BODY_METHODS.contains(&parts.method) {
        match parse_body(&parts, body).await {
            Ok((params, rest)) => {
                body = rest;
                if let Some(params) = params {
                    parts.extensions.insert(params);
                }
            }
            Err(error) => {
                record_parser_error(&state, &parts, error);
                return error.response(accept.as_ref());
            }
        }
    } else {
        parts.extensions.insert(BodyParams::empty());
    }

    method_override(&mut parts);
    next.run(Request::from_parts(parts, body)).await
}

enum Kind {
    Json,
    Urlencoded,
    Multipart,
}

/// The endpoint's parsers for one body: `Ok((None, body))` when no parser
/// takes the type (the body stays unread).
async fn parse_body(
    parts: &axum::http::request::Parts,
    body: Body,
) -> Result<(Option<BodyParams>, Body), ParserError> {
    let Some(ct) = parts.headers.get(CONTENT_TYPE) else {
        return Ok((Some(BodyParams::empty()), body));
    };
    let kind = match ct.to_str().ok().and_then(body::content_type) {
        Some((t, s)) if t == "application" && (s == "json" || s.ends_with("+json")) => Kind::Json,
        Some((t, s)) if t == "application" && s == "x-www-form-urlencoded" => Kind::Urlencoded,
        Some((t, s)) if t == "multipart" && (s == "form-data" || s == "mixed") => Kind::Multipart,
        _ => return Ok((None, body)),
    };
    let limit = match kind {
        Kind::Json => JSON_LIMIT,
        Kind::Urlencoded => URLENCODED_LIMIT,
        Kind::Multipart => MULTIPART_LIMIT,
    };
    let bytes = body::read_limited(body, limit)
        .await
        .map_err(|_| ParserError::TooLarge)?;
    let params = match kind {
        Kind::Json => body::parse_json(&bytes).map_err(|_| ParserError::Parse)?,
        Kind::Urlencoded => {
            let text = std::str::from_utf8(&bytes).map_err(|_| ParserError::BadEncoding)?;
            body::parse_urlencoded(text).map_err(|InvalidEncoding| ParserError::BadEncoding)?
        }
        // Deviation: multipart parts are not decoded (no relay route takes
        // multipart); the body is bounded and its params are empty.
        Kind::Multipart => BodyParams::empty().0,
    };
    Ok((Some(BodyParams(params)), Body::from(bytes)))
}

/// `Plug.MethodOverride`: a `POST` whose body params carry `_method` of
/// `DELETE`, `PUT` or `PATCH` (any case) is routed as that method.
fn method_override(parts: &mut axum::http::request::Parts) {
    if parts.method != Method::POST {
        return;
    }
    let Some(BodyParams(params)) = parts.extensions.get::<BodyParams>() else {
        return;
    };
    let Some(method) = params.get("_method").and_then(serde_json::Value::as_str) else {
        return;
    };
    parts.method = match method.to_ascii_uppercase().as_str() {
        "DELETE" => Method::DELETE,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        _ => return,
    };
}

/// `MetadataRelayWeb.Plug.PrivateByDefault`: unless the response has exactly
/// one `cache-control` value starting with `public`, it leaves as
/// `private, no-store`.
pub async fn private_by_default(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let mut values = resp.headers().get_all(CACHE_CONTROL).iter();
    let public = matches!(
        (values.next(), values.next()),
        (Some(v), None) if v.as_bytes().starts_with(b"public")
    );
    if !public {
        resp.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    }
    resp
}

/// The request id of a request (`Plug.RequestId`), as a request extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub HeaderValue);

/// `Plug.RequestId`: the first `x-request-id` when it is 20 to 200 bytes long,
/// else a new one; set on the response. Also logs the request and its
/// response status (`Plug.Telemetry`), never the body.
pub async fn request_id(mut req: Request, next: Next) -> Response {
    let id = req
        .headers()
        .get("x-request-id")
        .filter(|v| (20..=200).contains(&v.len()))
        .cloned()
        .unwrap_or_else(generate_request_id);
    req.extensions_mut().insert(RequestId(id.clone()));
    let span = tracing::info_span!(
        "request",
        request_id = %String::from_utf8_lossy(id.as_bytes())
    );
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let started = Instant::now();
    let mut resp = async move {
        tracing::info!("{method} {path}");
        let resp = next.run(req).await;
        tracing::info!(
            "Sent {} in {}ms",
            resp.status().as_u16(),
            started.elapsed().as_millis()
        );
        resp
    }
    .instrument(span)
    .await;
    resp.headers_mut().insert("x-request-id", id);
    resp
}

/// `Plug.RequestId.generate_request_id/0`: 15 bytes (system time in
/// nanoseconds, 24 bits identifying the process, a 32-bit unique integer),
/// url-safe base64 (20 characters).
pub fn generate_request_id() -> HeaderValue {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    let pid = std::process::id().to_be_bytes();
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed).to_be_bytes();
    let mut raw = [0u8; 15];
    raw[..8].copy_from_slice(&nanos.to_be_bytes());
    raw[8..11].copy_from_slice(&pid[1..]);
    raw[11..].copy_from_slice(&unique);
    let encoded = base64::engine::general_purpose::URL_SAFE.encode(raw);
    HeaderValue::from_str(&encoded).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// `Plug.Head`: a `HEAD` request is routed as `GET`; the response keeps its
/// headers (and the length the body would have had) without the body.
pub async fn head(mut req: Request, next: Next) -> Response {
    if req.method() != Method::HEAD {
        return next.run(req).await;
    }
    *req.method_mut() = Method::GET;
    let resp = next.run(req).await;
    let (mut parts, body) = resp.into_parts();
    if let Some(len) = body.size_hint().exact()
        && !parts.headers.contains_key(CONTENT_LENGTH)
    {
        parts.headers.insert(CONTENT_LENGTH, HeaderValue::from(len));
    }
    Response::from_parts(parts, Body::empty())
}

/// Corsica's `allow_methods` and `allow_headers` as the endpoint sets them.
const ALLOW_METHODS: [&str; 5] = ["GET", "POST", "PUT", "DELETE", "OPTIONS"];
const ALLOW_HEADERS: [&str; 3] = ["content-type", "authorization", "x-request-id"];
/// Corsica's simple methods and headers, always allowed in a preflight.
const SIMPLE_METHODS: [&str; 3] = ["GET", "HEAD", "POST"];
const SIMPLE_HEADERS: [&str; 3] = ["accept", "accept-language", "content-language"];

/// Corsica 2.1 with `origins: "*"`, no credentials, no `max_age`, no
/// `expose_headers`:
///
/// - no `Origin`: nothing;
/// - a preflight (`OPTIONS` with `Origin` and
///   `Access-Control-Request-Method`): answered here, `200` with an empty
///   body, never routed. Valid (method simple or allowed, compared
///   case-sensitively; every requested header simple or allowed, compared
///   lowercased) adds `access-control-allow-origin: *`,
///   `access-control-allow-methods: GET,POST,PUT,DELETE,OPTIONS` and
///   `access-control-allow-headers: content-type,authorization,x-request-id`;
///   invalid adds nothing;
/// - any other request with `Origin`: `access-control-allow-origin: *` on the
///   response, unless the handler set its own (Corsica puts it before routing,
///   so a route's `put_resp_header` replaces it).
///
/// The wildcard is never an echo of the origin, and no `vary` is sent.
pub async fn cors(req: Request, next: Next) -> Response {
    if !req.headers().contains_key(ORIGIN) {
        return next.run(req).await;
    }
    if req.method() == Method::OPTIONS && req.headers().contains_key(ACCESS_CONTROL_REQUEST_METHOD)
    {
        let mut resp = Response::new(Body::empty());
        if valid_preflight(&req) {
            let h = resp.headers_mut();
            h.insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
            h.insert(
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET,POST,PUT,DELETE,OPTIONS"),
            );
            h.insert(
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("content-type,authorization,x-request-id"),
            );
        }
        return resp;
    }
    let mut resp = next.run(req).await;
    if !resp.headers().contains_key(ACCESS_CONTROL_ALLOW_ORIGIN) {
        resp.headers_mut()
            .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    }
    resp
}

fn valid_preflight(req: &Request) -> bool {
    let method_ok = req
        .headers()
        .get(ACCESS_CONTROL_REQUEST_METHOD)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|m| SIMPLE_METHODS.contains(&m) || ALLOW_METHODS.contains(&m));
    let headers_ok = req
        .headers()
        .get_all(ACCESS_CONTROL_REQUEST_HEADERS)
        .iter()
        .all(|value| {
            value.to_str().is_ok_and(|list| {
                list.to_ascii_lowercase()
                    .split(',')
                    .map(str::trim)
                    .filter(|h| !h.is_empty())
                    .all(|h| SIMPLE_HEADERS.contains(&h) || ALLOW_HEADERS.contains(&h))
            })
        });
    method_ok && headers_ok
}

/// The routers match on `conn.path_info` (the path split on `/`, empty
/// segments dropped): route the request on the joined segments and keep the
/// raw path as [`RequestPath`].
pub async fn normalize_path(mut req: Request) -> Request {
    let raw = req.uri().path().to_owned();
    let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
    let routed = format!("/{}", segments.join("/"));
    if routed != raw {
        let path_and_query = match req.uri().query() {
            Some(q) => format!("{routed}?{q}"),
            None => routed,
        };
        let mut uri_parts = req.uri().clone().into_parts();
        if let Ok(pq) = path_and_query.parse() {
            uri_parts.path_and_query = Some(pq);
            if let Ok(uri) = Uri::from_parts(uri_parts) {
                *req.uri_mut() = uri;
            }
        }
    }
    req.extensions_mut().insert(RequestPath(raw));
    req
}

/// The API router's `Plug.Parsers` (urlencoded and JSON, passing
/// [`PASS_THROUGH`]): a body-carrying request whose body the endpoint left
/// unread and whose type is not passed through is a 415. Raised inside the
/// Phoenix router, so the response does carry the endpoint's headers.
pub async fn router_parsers(req: Request, next: Next) -> Response {
    if BODY_METHODS.contains(req.method()) && req.extensions().get::<BodyParams>().is_none() {
        let ct = req
            .headers()
            .get(CONTENT_TYPE)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .unwrap_or_default();
        let media = match body::content_type(&ct) {
            Some((t, s)) => format!("{t}/{s}"),
            None => format!("{ct}/"),
        };
        if !PASS_THROUGH.contains(&media.as_str()) {
            return ParserError::UnsupportedMediaType.response(req.headers().get(ACCEPT));
        }
    }
    next.run(req).await
}
