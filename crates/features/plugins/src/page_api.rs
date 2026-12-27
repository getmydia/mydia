//! Browser routes for plugin pages under `/plugins/{slug}/app`
//! (`MydiaWeb.PluginPageController`).
//!
//! The host only transports bytes: it reads the raw request body (never
//! parses it), verifies the short-lived frame token, re-reads the acting user
//! and plugin, calls the guest's `page.on-http` export with the host-verified
//! identity, and returns a hardened response (sandbox CSP, no-store, only
//! `content-type` forwarded from the guest).

use std::collections::HashMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::Response;
use axum::routing::get;
use mydia_accounts::Accounts;
use mydia_http::AppState;

use crate::error::PluginErrorType;
use crate::frame_token;
use crate::runtime::{GuestCallResult, Handler, PageResponse};
use crate::service::{GuestCallOptions, PluginsService};

const FORWARDED_REQUEST_HEADERS: &[&str] = &["content-type", "accept", "accept-language"];
const DEFAULT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
const MAX_BODY_BYTES: usize = 1_048_576;
const CSP: &str = "default-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data: https://image.tmdb.org https://artworks.thetvdb.com; sandbox allow-scripts allow-forms; frame-ancestors 'self'; form-action 'self'; base-uri 'none'";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/plugins/{slug}/app",
            get(serve)
                .post(serve)
                .options(preflight)
                .fallback(fallback_method),
        )
        // `{*path}` does not match an empty path, and the page session's
        // `frame_url` ends in this slash: without its own route the iframe
        // falls through to the SPA shell.
        .route(
            "/plugins/{slug}/app/",
            get(serve)
                .post(serve)
                .options(preflight)
                .fallback(fallback_method),
        )
        .route(
            "/plugins/{slug}/app/{*path}",
            get(serve)
                .post(serve)
                .options(preflight)
                .fallback(fallback_method),
        )
}

async fn fallback_method() -> Response {
    hardened(StatusCode::METHOD_NOT_ALLOWED, Body::empty())
}

async fn preflight() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("access-control-allow-origin"),
        HeaderValue::from_static("*"),
    );
    headers.insert(
        HeaderName::from_static("access-control-allow-methods"),
        HeaderValue::from_static("GET, POST"),
    );
    headers.insert(
        HeaderName::from_static("access-control-allow-headers"),
        HeaderValue::from_static("content-type, x-mydia-frame-token"),
    );
    headers.insert(
        HeaderName::from_static("access-control-max-age"),
        HeaderValue::from_static("600"),
    );
    response
}

fn hardened(status: StatusCode, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        HeaderName::from_static("access-control-allow-origin"),
        HeaderValue::from_static("*"),
    );
    headers.insert(
        HeaderName::from_static("content-security-policy"),
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        HeaderName::from_static("referrer-policy"),
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("cache-control"),
        HeaderValue::from_static("private, no-store"),
    );
    response
}

fn fail(status: StatusCode) -> Response {
    hardened(status, Body::empty())
}

fn header_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-mydia-frame-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

fn query_token(query: Option<&str>) -> Option<String> {
    let query = query?;
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if decoded_key(key) == frame_token::PARAM {
            return Some(decoded_key(value));
        }
    }
    None
}

fn decoded_key(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                // `get`: the two bytes may be part of a longer character.
                let hex = raw.get(i + 1..i + 3).unwrap_or_default();
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn strip_token(query: Option<&str>) -> String {
    let Some(query) = query else {
        return String::new();
    };
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter(|pair| {
            let key = pair.split_once('=').map_or(*pair, |(k, _)| k);
            decoded_key(key) != frame_token::PARAM
        })
        .collect::<Vec<_>>()
        .join("&")
}

fn forwarded_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (name, value) in headers {
        let lname = name.as_str().to_ascii_lowercase();
        if FORWARDED_REQUEST_HEADERS.contains(&lname.as_str())
            && let Ok(text) = value.to_str()
        {
            out.push((lname, text.to_owned()));
        }
    }
    out
}

async fn serve(
    State(state): State<AppState>,
    Path(params): Path<HashMap<String, String>>,
    req: Request,
) -> Response {
    let method = req.method().clone();
    if method != Method::GET && method != Method::POST {
        return fail(StatusCode::METHOD_NOT_ALLOWED);
    }
    let slug = params.get("slug").cloned().unwrap_or_default();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let now = state.clock.now();

    let token = query_token(uri.query()).or_else(|| header_token(&headers));
    let claims = match frame_token::verify_claims(&state.config, token.as_deref(), now) {
        Ok(claims) => claims,
        Err(_) => return fail(StatusCode::UNAUTHORIZED),
    };
    if claims.slug != slug {
        return fail(StatusCode::UNAUTHORIZED);
    }
    let accounts = Accounts::new(state.db.clone(), state.clock.clone(), state.events.clone());
    let user = match accounts.get_user(claims.user_id).await {
        Ok(Some(user)) => user,
        _ => return fail(StatusCode::UNAUTHORIZED),
    };
    let credential = match frame_token::credential(&state, claims.user_id).await {
        Ok(Some(credential)) => credential,
        Ok(None) => return fail(StatusCode::UNAUTHORIZED),
        Err(_) => return fail(StatusCode::INTERNAL_SERVER_ERROR),
    };
    if !frame_token::current(&claims, &credential) {
        return fail(StatusCode::UNAUTHORIZED);
    }
    let svc = PluginsService::from_state(&state);
    let plugin = match svc.registry().lookup(&slug) {
        Ok(plugin) if plugin.enabled && plugin.granted("surfaces:page") => plugin,
        _ => return fail(StatusCode::NOT_FOUND),
    };

    let body = match axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES + 1).await {
        Ok(bytes) => bytes,
        Err(_) => return fail(StatusCode::PAYLOAD_TOO_LARGE),
    };
    if body.len() > MAX_BODY_BYTES {
        return fail(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let body_text = match String::from_utf8(body.to_vec()) {
        Ok(text) => text,
        Err(_) => return fail(StatusCode::UNSUPPORTED_MEDIA_TYPE),
    };

    let wildcard = params.get("path").cloned().unwrap_or_default();
    let path = if wildcard.is_empty() {
        "/".to_owned()
    } else {
        format!("/{wildcard}")
    };
    let plugin_config = svc
        .fetch_config(&slug)
        .await
        .map(|config| serde_json::Value::Object(config.settings))
        .unwrap_or_else(|_| serde_json::json!({}));
    let payload = serde_json::json!({
        "method": method.as_str(),
        "path": path,
        "query": strip_token(uri.query()),
        "headers": forwarded_headers(&headers),
        "body": if body_text.is_empty() { None } else { Some(body_text) },
        "config": plugin_config,
    });

    let result = svc
        .call_guest(
            &slug,
            Handler::OnHttp,
            payload,
            GuestCallOptions {
                acting_user_id: Some(user.id),
                role: Some(user.role.as_str().to_owned()),
                session_id: Some(claims.session_id),
                ..GuestCallOptions::default()
            },
        )
        .await;
    let _ = plugin;
    match result {
        Ok(GuestCallResult::Page(page)) => respond(page),
        Ok(_) => fail(StatusCode::BAD_GATEWAY),
        Err(error) => match error.kind {
            PluginErrorType::Busy => {
                let mut response = fail(StatusCode::SERVICE_UNAVAILABLE);
                response.headers_mut().insert(
                    HeaderName::from_static("retry-after"),
                    HeaderValue::from_static("2"),
                );
                response
            }
            PluginErrorType::Timeout => fail(StatusCode::GATEWAY_TIMEOUT),
            PluginErrorType::NotFound => fail(StatusCode::NOT_FOUND),
            _ => fail(StatusCode::BAD_GATEWAY),
        },
    }
}

fn respond(page: PageResponse) -> Response {
    if !(200..=599).contains(&page.status) {
        return fail(StatusCode::BAD_GATEWAY);
    }
    let status = StatusCode::from_u16(page.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut response = hardened(status, Body::from(page.body));
    let headers = response.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static(DEFAULT_CONTENT_TYPE),
    );
    for (name, value) in page.headers {
        if name.eq_ignore_ascii_case("content-type")
            && !value.contains(['\r', '\n'])
            && let Ok(header_value) = HeaderValue::from_str(&value)
        {
            headers.insert(axum::http::header::CONTENT_TYPE, header_value);
        }
    }
    response
}
