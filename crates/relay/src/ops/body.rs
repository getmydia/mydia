//! Request bodies and query strings as `Plug.Parsers` (endpoint and API
//! router) and `Plug.Conn.Query` treat them.
//!
//! The endpoint layer (`middleware::endpoint_parsers`) reads JSON,
//! urlencoded and multipart bodies of `POST`, `PUT`, `PATCH` and `DELETE`
//! requests and stores the result as a [`BodyParams`] request extension (the
//! raw bytes stay in the body, so a handler may read them again). Every other
//! method, and a request with no `content-type`, gets empty params. A body of
//! another type is left unread and has no [`BodyParams`]: the API router
//! passes `application/x-ndjson`, `application/octet-stream` and
//! `application/vnd.mydia.backup` through and answers anything else 415.
//! Handlers of the pass-through types read the body themselves, with their own
//! limit ([`read_limited`]).

use axum::body::{Body, Bytes};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde_json::{Map, Value};

/// `Plug.Parsers.JSON` and `MULTIPART` `:length` default.
pub const JSON_LIMIT: usize = 8_000_000;
/// `Plug.Parsers.URLENCODED` `:length` default.
pub const URLENCODED_LIMIT: usize = 1_000_000;
/// `Plug.Parsers.MULTIPART` `:length` default.
pub const MULTIPART_LIMIT: usize = 8_000_000;
/// `Plug.Conn.fetch_query_params/2` `:length` default.
pub const QUERY_LIMIT: usize = 1_000_000;

/// The content types the API router lets through unread.
pub const PASS_THROUGH: [&str; 3] = [
    "application/x-ndjson",
    "application/octet-stream",
    "application/vnd.mydia.backup",
];

/// `conn.body_params`: a JSON object (a JSON body that is not an object sits
/// under `"_json"`); urlencoded values are strings, lists and nested objects.
#[derive(Debug, Clone, PartialEq)]
pub struct BodyParams(pub Value);

impl BodyParams {
    pub fn empty() -> BodyParams {
        BodyParams(Value::Object(Map::new()))
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }
}

/// Extracts [`BodyParams`]; a request whose body was not parsed (a
/// pass-through type) yields empty params, as `conn.body_params` is `%{}`
/// after the router's parser.
impl<S: Send + Sync> FromRequestParts<S> for BodyParams {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<BodyParams>()
            .cloned()
            .unwrap_or_else(BodyParams::empty))
    }
}

/// `conn.request_path` before the router splits it into segments (the
/// routers match `/a//b/` as `/a/b`; cache keys use this raw path).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestPath(pub String);

/// The body is larger than the limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("request body too large")]
pub struct TooLarge;

/// Reads at most `limit` bytes of `body`.
pub async fn read_limited(body: Body, limit: usize) -> Result<Bytes, TooLarge> {
    axum::body::to_bytes(body, limit)
        .await
        .map_err(|_| TooLarge)
}

/// `Plug.Conn.Utils.content_type/1`: the lowercased `type` and `subtype`, or
/// `None` for a value that is not `type/subtype[; params]`.
pub fn content_type(value: &str) -> Option<(String, String)> {
    let media = value.split(';').next().unwrap_or("").trim();
    let (t, s) = media.split_once('/')?;
    let token = |x: &str| {
        !x.is_empty()
            && x.bytes()
                .all(|b| b.is_ascii_graphic() && !b"()<>@,;:\\\"/[]?={}".contains(&b))
    };
    (token(t) && token(s)).then(|| (t.to_ascii_lowercase(), s.to_ascii_lowercase()))
}

/// `URI.decode_www_form/1` (Elixir 1.13+): `+` is a space, `%XX` a byte, and
/// a `%` without two hex digits stays as is.
pub fn decode_www_form(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = |b: u8| (b as char).to_digit(16);
                if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push(u8::try_from(h * 16 + l).unwrap_or(0));
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

/// A key or value is not UTF-8 after decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid UTF-8 in urlencoded params")]
pub struct InvalidEncoding;

fn decode_utf8(s: &str) -> Result<String, InvalidEncoding> {
    String::from_utf8(decode_www_form(s)).map_err(|_| InvalidEncoding)
}

/// Each `key=value` pair of a query string or urlencoded body, decoded.
fn pairs(s: &str) -> Result<Vec<(String, String)>, InvalidEncoding> {
    s.split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (k, v) = part.split_once('=').unwrap_or((part, ""));
            Ok((decode_utf8(k)?, decode_utf8(v)?))
        })
        .collect()
}

/// `Plug.Conn.Query.decode/4` with UTF-8 validation, as the parsers run it
/// on query strings (failure: `InvalidQueryError`) and urlencoded bodies
/// (failure: `BadEncodingError`). `a[b]=1` nests, `a[]=1&a[]=2` is a list, and
/// a repeated plain key keeps its last value.
pub fn parse_urlencoded(s: &str) -> Result<Value, InvalidEncoding> {
    let mut root = Map::new();
    for (key, value) in pairs(s)? {
        insert(&mut root, &key, value);
    }
    Ok(Value::Object(root))
}

/// Only checks a query string (the endpoint never needs its values).
pub fn validate_query(s: &str) -> Result<(), InvalidEncoding> {
    pairs(s).map(|_| ())
}

/// Splits `a[b][]` into `a`, then `["b", ""]`. A key without a well-formed
/// bracket suffix is used whole.
fn split_key(key: &str) -> (&str, Vec<&str>) {
    let Some(open) = key.find('[') else {
        return (key, Vec::new());
    };
    if open == 0 {
        return (key, Vec::new());
    }
    let (root, mut rest) = key.split_at(open);
    let mut segments = Vec::new();
    while let Some(inner) = rest.strip_prefix('[') {
        let Some(close) = inner.find(']') else {
            return (key, Vec::new());
        };
        segments.push(&inner[..close]);
        rest = &inner[close + 1..];
    }
    if rest.is_empty() {
        (root, segments)
    } else {
        (key, Vec::new())
    }
}

fn insert(map: &mut Map<String, Value>, key: &str, value: String) {
    let (root, segments) = split_key(key);
    insert_path(map, root, &segments, value);
}

fn insert_path(map: &mut Map<String, Value>, key: &str, segments: &[&str], value: String) {
    let Some((first, rest)) = segments.split_first() else {
        map.insert(key.to_owned(), Value::String(value));
        return;
    };
    if first.is_empty() {
        let slot = map
            .entry(key.to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !slot.is_array() {
            *slot = Value::Array(Vec::new());
        }
        if let Value::Array(list) = slot {
            if rest.is_empty() {
                list.push(Value::String(value));
            } else {
                // `a[][x]=1&a[][y]=2` is one map: keys after `[]` go into the
                // list's last element while it is a map.
                if !matches!(list.last(), Some(Value::Object(_))) {
                    list.push(Value::Object(Map::new()));
                }
                if let Some(Value::Object(child)) = list.last_mut() {
                    let (next, tail) = (rest[0], &rest[1..]);
                    insert_path(child, next, tail, value);
                }
            }
        }
        return;
    }
    let slot = map
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !slot.is_object() {
        *slot = Value::Object(Map::new());
    }
    if let Value::Object(child) = slot {
        insert_path(child, first, rest, value);
    }
}

/// `Plug.Parsers.JSON`: an empty body is `{}`, a non-object sits under
/// `"_json"`.
pub fn parse_json(body: &[u8]) -> Result<Value, serde_json::Error> {
    if body.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    match serde_json::from_slice::<Value>(body)? {
        object @ Value::Object(_) => Ok(object),
        other => {
            let mut map = Map::new();
            map.insert("_json".to_owned(), other);
            Ok(Value::Object(map))
        }
    }
}
