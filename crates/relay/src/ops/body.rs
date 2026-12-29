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

/// `Plug.Conn.Query.decode/4` refused the string: a key or value is not UTF-8
/// after decoding, or a key nests deeper than Plug's `@max_nesting`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum InvalidQuery {
    /// `validate_utf8!` failed (`InvalidQueryError` for a query string,
    /// `BadEncodingError` for a urlencoded body).
    #[error("invalid UTF-8 in urlencoded params")]
    Encoding,
    /// `check_nesting!/1` (Plug 1.20.4 `conn/query.ex:244`): more than 32 keys
    /// in one name, always an `InvalidQueryError`.
    #[error("maximum query nesting is 32")]
    Nesting,
}

/// Plug 1.20.4 `Plug.Conn.Query` `@max_nesting` (`conn/query.ex:93`).
const MAX_NESTING: usize = 32;

fn decode_utf8(s: &str) -> Result<String, InvalidQuery> {
    String::from_utf8(decode_www_form(s)).map_err(|_| InvalidQuery::Encoding)
}

/// A decoder level: the root, or the key prefix that names one nested map or
/// list (`a`, `a[b]`, `a[]`), as `decode_each/2` keys them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Level {
    Root,
    Prefix(String),
}

#[derive(Debug, Clone)]
enum Slot {
    Value(String),
    Pointer(Level),
}

/// `decode_init/0`: each level's entries, newest first. A `None` key is a
/// list element (`[]`).
type Decoder = std::collections::HashMap<Level, Vec<(Option<String>, Slot)>>;

/// `decode_each/2`'s key split: `[(level, key)]`, deepest level first, ending
/// with `(Root, name)`.
fn split_keys(key: &str) -> Result<Vec<(Level, Option<String>)>, InvalidQuery> {
    let bytes = key.as_bytes();
    let root = vec![(Level::Root, Some(key.to_owned()))];
    if bytes.last() != Some(&b']') {
        return Ok(root);
    }
    let Some(open) = key.find('[').filter(|&p| p > 0) else {
        return Ok(root);
    };
    let name = &key[..open];
    let mut acc = vec![(Level::Root, Some(name.to_owned()))];
    let mut level = Level::Prefix(name.to_owned());
    let mut count = 1usize;
    let mut start = open + 1;
    let mut pos = start;
    let check = |count: usize| {
        if count > MAX_NESTING {
            Err(InvalidQuery::Nesting)
        } else {
            Ok(())
        }
    };
    let segment = |from: usize, to: usize| (from != to).then(|| key[from..to].to_owned());
    loop {
        let rest = &bytes[pos..];
        if rest.len() >= 2 && rest[0] == b']' && rest[1] == b'[' {
            count += 1;
            check(count)?;
            acc.push((level, segment(start, pos)));
            level = Level::Prefix(key[..=pos].to_owned());
            pos += 2;
            start = pos;
        } else if rest == b"]" {
            count += 1;
            check(count)?;
            acc.push((level, segment(start, pos)));
            break;
        } else {
            check(count)?;
            pos += 1;
        }
    }
    acc.reverse();
    Ok(acc)
}

/// `insert_keys/3`: stops at the first level that already exists, so a
/// level is linked to its parent only once.
fn insert_keys(keys: Vec<(Level, Option<String>)>, value: String, decoder: &mut Decoder) {
    let mut slot = Slot::Value(value);
    for (level, key) in keys {
        if let Some(entries) = decoder.get_mut(&level) {
            // Plug prepends; appending keeps a body of many parameters linear.
            entries.push((key, slot));
            return;
        }
        decoder.insert(level.clone(), vec![(key, slot)]);
        slot = Slot::Pointer(level);
    }
}

/// `finalize_pointer/2`: a level whose newest entry is a list element is a
/// list, otherwise a map.
fn finalize_pointer(level: &Level, decoder: &Decoder) -> Value {
    let entries = decoder.get(level).map_or(&[][..], Vec::as_slice);
    if matches!(entries.last(), Some((None, _))) {
        // `finalize_list/3`: elements in insertion order; named keys are dropped.
        let list = entries
            .iter()
            .filter(|(key, _)| key.is_none())
            .map(|(_, slot)| finalize_slot(slot, decoder))
            .collect();
        Value::Array(list)
    } else {
        finalize_map(entries, decoder)
    }
}

/// `finalize_map/3`: the newest entry of a key wins; list elements are dropped.
fn finalize_map(entries: &[(Option<String>, Slot)], decoder: &Decoder) -> Value {
    let mut map = Map::new();
    for (key, slot) in entries {
        if let Some(key) = key {
            map.insert(key.clone(), finalize_slot(slot, decoder));
        }
    }
    Value::Object(map)
}

fn finalize_slot(slot: &Slot, decoder: &Decoder) -> Value {
    match slot {
        Slot::Value(v) => Value::String(v.clone()),
        Slot::Pointer(level) => finalize_pointer(level, decoder),
    }
}

/// `Plug.Conn.Query.decode/4` with UTF-8 validation (Plug 1.20.4), as the
/// parsers run it on query strings and urlencoded bodies: `a[b]=1` nests,
/// `a[]=1&a[]=2` is a list, the newest assignment of a name wins, and a name
/// with more than 32 keys is refused.
pub fn parse_urlencoded(s: &str) -> Result<Value, InvalidQuery> {
    let mut decoder = Decoder::new();
    decoder.insert(Level::Root, Vec::new());
    for part in s.split('&').filter(|part| !part.is_empty()) {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let (key, value) = (decode_utf8(k)?, decode_utf8(v)?);
        let keys = if key.is_empty() {
            vec![(Level::Root, Some(String::new()))]
        } else {
            split_keys(&key)?
        };
        insert_keys(keys, value, &mut decoder);
    }
    let root = decoder.get(&Level::Root).map_or(&[][..], Vec::as_slice);
    Ok(finalize_map(root, &decoder))
}

/// Checks a query string as `Plug.Conn.fetch_query_params/2` decodes it.
pub fn validate_query(s: &str) -> Result<(), InvalidQuery> {
    parse_urlencoded(s).map(|_| ())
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
