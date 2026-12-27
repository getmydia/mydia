//! `GET /configuration` and `GET /tmdb/**`: `MetadataRelay.TMDB.Handler`,
//! `TMDB.Client` and `Router.handle_tmdb_request`.
//!
//! Each route forwards its caller's query parameters to one TMDB path with
//! the relay's `api_key` in front. The answer is TMDB's status (any 2xx is
//! sent as 200) and body.
//!
//! Deviation (spec 5.2): Elixir decodes a JSON body with Req and writes it
//! again with Jason, which sorts the keys of an object of up to 32 keys and
//! writes numbers its own way. The relay sends TMDB's bytes as they came, so
//! its bodies are semantically equal, not byte equal (a map of more than 32
//! keys has no stable order in Elixir, so there is nothing to copy). A body
//! that is not JSON, or has no content type, is still written as a JSON
//! string, as `Jason.encode!/1` of a binary does.

use std::fmt::Write;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use axum::routing::{MethodRouter, get};
use serde_json::{Value, json};

use crate::AppState;
use crate::ops::body::parse_urlencoded;
use crate::ops::json_response;
use crate::upstream::{UpstreamError, UpstreamReply};

/// Routes that forward the query to a fixed TMDB path: `(route, TMDB path)`.
const FIXED: &[(&str, &str)] = &[
    ("/configuration", "/configuration"),
    ("/tmdb/movies/search", "/search/movie"),
    ("/tmdb/tv/search", "/search/tv"),
    ("/tmdb/movies/trending", "/trending/movie/week"),
    ("/tmdb/tv/trending", "/trending/tv/week"),
    ("/tmdb/movies/popular", "/movie/popular"),
    ("/tmdb/tv/popular", "/tv/popular"),
    ("/tmdb/movies/upcoming", "/movie/upcoming"),
    ("/tmdb/movies/now_playing", "/movie/now_playing"),
    ("/tmdb/tv/on_the_air", "/tv/on_the_air"),
    ("/tmdb/tv/airing_today", "/tv/airing_today"),
    ("/tmdb/movies/discover", "/discover/movie"),
    ("/tmdb/tv/discover", "/discover/tv"),
    ("/tmdb/genre/movie", "/genre/movie/list"),
    ("/tmdb/genre/tv", "/genre/tv/list"),
    ("/tmdb/person/search", "/search/person"),
    ("/tmdb/person/popular", "/person/popular"),
];

/// Routes with one path parameter: `(route, TMDB path before, after the id)`.
const BY_ID: &[(&str, &str, &str)] = &[
    ("/tmdb/list/{id}", "/list/", ""),
    ("/tmdb/collections/{id}", "/collection/", ""),
    ("/tmdb/person/{id}", "/person/", ""),
    ("/tmdb/movies/{id}", "/movie/", ""),
    ("/tmdb/tv/shows/{id}", "/tv/", ""),
    ("/tmdb/movies/{id}/images", "/movie/", "/images"),
    ("/tmdb/tv/shows/{id}/images", "/tv/", "/images"),
];

/// The TMDB routes. Axum picks the most specific route, which is what the
/// Elixir order (`/tmdb/movies/search` before `/tmdb/movies/:id`, `.../images`
/// before `.../:season`) arranges.
pub fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for &(route, path) in FIXED {
        router = router.route(route, fixed(path));
    }
    for &(route, before, after) in BY_ID {
        router = router.route(route, by_id(before, after));
    }
    router
        .route(
            "/tmdb/tv/shows/{id}/{season}",
            get(
                |State(state): State<AppState>,
                 Path((id, season)): Path<(String, String)>,
                 uri: Uri| async move {
                    let path = format!("/tv/{}/season/{}", segment(&id), segment(&season));
                    forward(&state, &path, &uri).await
                },
            ),
        )
        .route("/tmdb/watch/providers/{kind}", get(watch_providers))
}

fn fixed(path: &'static str) -> MethodRouter<AppState> {
    get(
        move |State(state): State<AppState>, uri: Uri| async move { forward(&state, path, &uri).await },
    )
}

fn by_id(before: &'static str, after: &'static str) -> MethodRouter<AppState> {
    get(
        move |State(state): State<AppState>, Path(id): Path<String>, uri: Uri| async move {
            let path = format!("{before}{}{after}", segment(&id));
            forward(&state, &path, &uri).await
        },
    )
}

/// `/tmdb/watch/providers/:type`: only `movie` and `tv` reach TMDB.
async fn watch_providers(
    State(state): State<AppState>,
    Path(kind): Path<String>,
    uri: Uri,
) -> Response {
    match kind.as_str() {
        "movie" => forward(&state, "/watch/providers/movie", &uri).await,
        "tv" => forward(&state, "/watch/providers/tv", &uri).await,
        _ => json_response(StatusCode::NOT_FOUND, r#"{"error":"Not found"}"#),
    }
}

/// A decoded path parameter as it is written into the TMDB URL: reserved
/// characters that would end the path (`?`, `#`) or are not URL safe are
/// escaped. So is `/`, and `.` and `..` become `_`, unlike in Elixir's string
/// interpolation: they would lead out of the route to any other endpoint of
/// the upstream, with the relay's credentials.
pub(crate) fn segment(value: &str) -> String {
    if matches!(value, "." | "..") {
        return "_".to_owned();
    }
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b':'
            | b'@'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'=' => out.push(b as char),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out
}

/// `URI.encode_www_form/1`.
pub(crate) fn encode_www_form(value: &str, out: &mut String) {
    for b in value.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
}

/// `URI.encode_query(params)` of the caller's `conn.query_params`, in map
/// order (the key's byte order), without `api_key` when `drop_api_key` (TMDB
/// sets its own). A list value is written as `to_string/1` writes a list of
/// strings (their concatenation); a nested map raises in Elixir (`None`).
pub(crate) fn caller_params(uri: &Uri, drop_api_key: bool) -> Option<String> {
    let params = match uri.query() {
        Some(q) if !q.is_empty() => parse_urlencoded(q).ok()?,
        _ => Value::Object(serde_json::Map::new()),
    };
    let mut pairs: Vec<(&String, &Value)> = params
        .as_object()?
        .iter()
        .filter(|(k, _)| !(drop_api_key && k.as_str() == "api_key"))
        .collect();
    pairs.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut out = String::new();
    for (i, (key, value)) in pairs.into_iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        encode_www_form(key, &mut out);
        out.push('=');
        encode_www_form(&param_text(value)?, &mut out);
    }
    Some(out)
}

/// A query parameter value as `to_string/1` writes it (`None`: it raises).
pub(crate) fn param_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Array(items) => {
            let mut joined = String::new();
            for item in items {
                joined.push_str(item.as_str()?);
            }
            Some(joined)
        }
        _ => None,
    }
}

/// `"?" <> URI.encode_query([{"api_key", key} | params])`.
fn query_string(api_key: &str, uri: &Uri) -> Option<String> {
    let rest = caller_params(uri, true)?;
    let mut out = String::from("?api_key=");
    encode_www_form(api_key, &mut out);
    if !rest.is_empty() {
        out.push('&');
        out.push_str(&rest);
    }
    Some(out)
}

/// `Plug.Exception` rendering of a raised error through `ErrorJSON`.
pub(crate) fn internal_server_error() -> Response {
    json_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        r#"{"error":"Internal Server Error"}"#,
    )
}

/// `Client.get/2` then `handle_tmdb_request/2`.
async fn forward(state: &AppState, tmdb_path: &str, uri: &Uri) -> Response {
    // `get_api_key/0` raises when `TMDB_API_KEY` is unset; a blank key is sent.
    let Some(api_key) = state.config.tmdb_api_key.as_deref() else {
        return internal_server_error();
    };
    let Some(query) = query_string(api_key, uri) else {
        return internal_server_error();
    };
    let target = format!("{tmdb_path}{query}");
    let result = state
        .upstreams
        .tmdb
        .get(&target, &[], axum::http::HeaderMap::new())
        .await;
    let (status, body) = match result {
        Ok(reply) => match answer(&reply) {
            Ok(answer) => answer,
            Err(reason) => (500, error_body(&reason)),
        },
        Err(e) => (500, error_body(&transport_reason(&e))),
    };
    let ok = (200..300).contains(&status);
    state.metrics.inc(
        "metadata_relay_requests_total",
        &[
            ("service", "tmdb"),
            ("status", if ok { "ok" } else { "error" }),
        ],
    );
    match StatusCode::from_u16(status) {
        Ok(code) => json_response(code, body),
        Err(_) => internal_server_error(),
    }
}

/// The status and JSON body Elixir answers with for an upstream reply, or the
/// `inspect/1` text of the error Req returns for it.
pub(crate) fn answer(reply: &UpstreamReply) -> Result<(u16, Vec<u8>), String> {
    let status = if (200..300).contains(&reply.status) {
        200
    } else {
        reply.status
    };
    if reply.body.is_empty() {
        return Ok((status, b"\"\"".to_vec()));
    }
    if is_json(reply) {
        return match serde_json::from_slice::<Value>(&reply.body) {
            Ok(_) => Ok((status, reply.body.to_vec())),
            Err(e) => Err(decode_error(&reply.body, &e)),
        };
    }
    // Req leaves a non-JSON body a binary, which Jason writes as a string.
    match std::str::from_utf8(&reply.body) {
        Ok(text) => Ok((status, Value::from(text).to_string().into_bytes())),
        Err(_) => Err(String::new()),
    }
}

/// The body as Req decodes it, for the callers that inspect it: `""` for an
/// empty body, the JSON value for a JSON one, else the text. `Err` is as in
/// [`answer`].
pub(crate) fn decoded_body(reply: &UpstreamReply) -> Result<Value, String> {
    if reply.body.is_empty() {
        return Ok(Value::from(""));
    }
    if is_json(reply) {
        return serde_json::from_slice::<Value>(&reply.body)
            .map_err(|e| decode_error(&reply.body, &e));
    }
    match std::str::from_utf8(&reply.body) {
        Ok(text) => Ok(Value::from(text)),
        Err(_) => Err(String::new()),
    }
}

/// Whether Req 0.7.5's `decode_body` step decodes the body as JSON
/// (`req/lib/req/steps.ex:1263-1282,1369-1401`): never when the response has a
/// `content-encoding` (Req 0.7 no longer decompresses by default, so the
/// header stays), else when `MIME.extensions/1` of the first content type is
/// `json` or `json-api`. With no content type (or an
/// `application/octet-stream` one) the request path's extension decides.
pub(crate) fn is_json(reply: &UpstreamReply) -> bool {
    if reply
        .headers
        .contains_key(axum::http::header::CONTENT_ENCODING)
    {
        return false;
    }
    match reply.headers.get(axum::http::header::CONTENT_TYPE) {
        Some(value) => {
            let value = value.as_bytes();
            if value.starts_with(b"application/octet-stream") {
                path_is_json(&reply.request_path)
            } else {
                mime_is_json(value)
            }
        }
        None => path_is_json(&reply.request_path),
    }
}

/// `MIME.extensions/1` (mime 2.0.7 `lib/mime.ex:206-220`) starts with `json`
/// or `json-api`: parameters cut at the first `;` without trimming, ASCII
/// lowercased, then the type table (only `application/json` and
/// `application/vnd.api+json` decode; `json-patch+json`, `ld+json` and
/// `manifest+json` have their own extensions), else a single `+json` suffix.
fn mime_is_json(value: &[u8]) -> bool {
    let media = value.split(|b| *b == b';').next().unwrap_or_default();
    let media = media.to_ascii_lowercase();
    match media.as_slice() {
        b"application/json" | b"application/vnd.api+json" => true,
        b"application/json-patch+json" | b"application/ld+json" | b"application/manifest+json" => {
            false
        }
        other => {
            let mut parts = other.split(|b| *b == b'+');
            matches!(
                (parts.next(), parts.next(), parts.next()),
                (Some(_), Some(b"json"), None)
            )
        }
    }
}

/// `MIME.from_path/1` of the request path is `application/json`: the last
/// segment's extension (`Path.extname/1`) is `.json`, in any case.
fn path_is_json(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].eq_ignore_ascii_case("json"),
        _ => false,
    }
}

/// `inspect(%Jason.DecodeError{position:, token: nil, data:})`.
pub(crate) fn decode_error(body: &[u8], e: &serde_json::Error) -> String {
    let mut position = 0usize;
    for (i, line) in body.split_inclusive(|b| *b == b'\n').enumerate() {
        if i + 1 >= e.line() {
            position += e.column().saturating_sub(1).min(line.len());
            break;
        }
        position += line.len();
    }
    let data = Value::from(String::from_utf8_lossy(body).into_owned());
    format!("%Jason.DecodeError{{position: {position}, token: nil, data: {data}}}")
}

/// `inspect(%Req.TransportError{reason: reason})`.
pub(crate) fn transport_reason(e: &UpstreamError) -> String {
    let reason = match e {
        UpstreamError::Timeout => "timeout",
        UpstreamError::Connection(msg) if msg.to_ascii_lowercase().contains("refused") => {
            "econnrefused"
        }
        UpstreamError::Transport(msg) if msg.to_ascii_lowercase().contains("dns") => "nxdomain",
        UpstreamError::Connection(_) | UpstreamError::Transport(_) | UpstreamError::Url(_) => {
            "closed"
        }
    };
    format!("%Req.TransportError{{reason: :{reason}}}")
}

/// The `{:error, reason}` clause of `handle_tmdb_request/2`. An empty
/// `reason` stands for an error Elixir raises instead (an encoding error).
pub(crate) fn error_body(reason: &str) -> Vec<u8> {
    if reason.is_empty() {
        return br#"{"error":"Internal Server Error"}"#.to_vec();
    }
    json!({"error": "Internal server error", "message": reason})
        .to_string()
        .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(headers: &[(&str, &str)], path: &str) -> UpstreamReply {
        let mut map = axum::http::HeaderMap::new();
        for (k, v) in headers {
            map.append(
                axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap_or_else(|_| unreachable!()),
                axum::http::HeaderValue::from_str(v).unwrap_or_else(|_| unreachable!()),
            );
        }
        UpstreamReply {
            status: 200,
            headers: map,
            body: bytes::Bytes::from_static(b"{}"),
            request_path: path.to_owned(),
        }
    }

    #[test]
    fn json_bodies_are_detected_as_req_0_7_decode_body_does() {
        // Each answer is `MIME.extensions/1` / Req 0.7.5's `format/2` at the pin.
        let ct = |v: &str| is_json(&reply(&[("content-type", v)], "/3/movie/1"));
        assert!(ct("application/json"));
        assert!(ct("Application/JSON; charset=utf-8"));
        assert!(ct("application/vnd.api+json"));
        assert!(ct("application/problem+json"));
        assert!(ct("application/geo+json"));
        assert!(!ct("application/json-patch+json"));
        assert!(!ct("application/ld+json"));
        assert!(!ct("text/json"));
        assert!(!ct("application/json ; charset=utf-8"));
        assert!(!ct("text/plain"));
        // A content-encoding leaves the body undecoded (Req 0.7 does not
        // decompress unless asked).
        assert!(!is_json(&reply(
            &[
                ("content-type", "application/json"),
                ("content-encoding", "gzip")
            ],
            "/3/movie/1"
        )));
        // No content type, or an octet-stream one: the path's extension.
        assert!(is_json(&reply(&[], "/works/OL1W.json")));
        assert!(is_json(&reply(
            &[("content-type", "application/octet-stream")],
            "/search.JSON"
        )));
        assert!(!is_json(&reply(&[], "/3/movie/1")));
        assert!(!is_json(&reply(&[], "/a/.json")));
    }

    #[test]
    fn transport_errors_are_inspected_as_req_does() {
        // The 15 s receive timeout cannot be waited out in an integration test.
        assert_eq!(
            transport_reason(&UpstreamError::Timeout),
            "%Req.TransportError{reason: :timeout}"
        );
        assert_eq!(
            transport_reason(&UpstreamError::Connection("connection reset".into())),
            "%Req.TransportError{reason: :closed}"
        );
    }
}
