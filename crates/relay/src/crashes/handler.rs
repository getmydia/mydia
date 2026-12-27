//! `POST /crashes/report` (`MetadataRelay.Router.handle_crash_report/1`):
//! rate limit, validation, then the report as `{error_type, error_message}`
//! with a stack synthesized from the body, into `ErrorTracker`.
//!
//! The context `ErrorTracker` stores is the router's five keys merged over the
//! request context `ErrorTracker.Integrations.Phoenix` sets when the Phoenix
//! router dispatches (`request.headers`, `request.host`, `request.ip`,
//! `request.method`, `request.params`, `request.path`, `request.query`), with
//! `authorization`, `cookie` and `set-cookie` redacted. Keys come in the order
//! the pinned relay wrote them: the five atom keys in its atom-table order,
//! then the string keys sorted.
//!
//! Where Elixir raises (a `file` that is not a string, a `line` that does not
//! cast to an integer, a blank `error_message`, a `module`, `function` or
//! `error_type` that `to_string/1` refuses), the answer is the same 500.
//! Deviation: Elixir's Phoenix integration then stores the raised exception
//! itself as an `ErrorTracker` error (with the BEAM stack trace); the relay
//! stores nothing.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::header::{HOST, RETRY_AFTER};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value};

use super::{CrashReport, Frame, report};
use crate::AppState;
use crate::ingest_rejection::{self, Caller, Detail, Reason};
use crate::ops::body::{BodyParams, RequestPath, parse_urlencoded};
use crate::ops::client_ip;
use crate::ops::json_response;
use crate::pairing::json_string;
use crate::proxy::tmdb::internal_server_error;
use crate::subtitles::parse_host_header;
use crate::{inspect, jason};

/// `RateLimiter`'s defaults.
const LIMIT: u32 = 10;
const WINDOW: Duration = Duration::from_mins(1);

/// The largest report stored ([`stored_bytes`]). Elixir has no limit of
/// its own, so anyone could write the 8 MB of a JSON body several times over
/// into the volume that pairing and backups share.
const MAX_REPORT_BYTES: usize = 256 * 1024;

/// The text of `report` that is stored. The kind and the frames count on their
/// own: the context, which repeats them, may have failed to encode.
fn stored_bytes(report: &CrashReport) -> usize {
    let frames: usize = report
        .frames
        .iter()
        .map(|f| {
            f.function.len() + f.arity.len() + f.file.len() + f.line.as_ref().map_or(0, String::len)
        })
        .sum();
    report.kind.len() + report.reason.len() + report.context.len() + frames
}

/// What `ErrorTracker.Occurrence` stores when the context does not encode.
const UNSERIALIZABLE: &str =
    r#"{"error":"Context not stored because it contains information not serializable to JSON."}"#;

pub async fn post_crash_report(State(state): State<AppState>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let caller = Caller::from_parts(&state, &parts);

    if state
        .rate_limiter
        .check(&caller.client_ip.to_string(), LIMIT, WINDOW)
        .is_err()
    {
        state.metrics.inc("metadata_relay_rate_limited_total", &[]);
        ingest_rejection::record(&state, &caller, Reason::RateLimited, 429, None);
        let mut resp = json_response(
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"error":"Too many requests","message":"Rate limit exceeded. Please try again later."}"#,
        );
        resp.headers_mut()
            .insert(RETRY_AFTER, HeaderValue::from_static("60"));
        return resp;
    }

    let empty = BodyParams::empty();
    let params = &parts.extensions.get::<BodyParams>().unwrap_or(&empty).0;
    let errors = validate(params);
    if !errors.is_empty() {
        let term = Value::Array(errors.iter().cloned().map(Value::String).collect());
        ingest_rejection::record(
            &state,
            &caller,
            Reason::Validation,
            400,
            Some(Detail::Term(&term)),
        );
        let list: Vec<String> = errors.iter().map(|e| json_string(e)).collect();
        return json_response(
            StatusCode::BAD_REQUEST,
            format!(
                r#"{{"error":"Validation failed","errors":[{}]}}"#,
                list.join(",")
            ),
        );
    }

    let request = RequestContext::from_parts(&parts);
    let Ok(input) = crash_report(params, Some(&request)) else {
        return internal_server_error();
    };
    if stored_bytes(&input) > MAX_REPORT_BYTES {
        return json_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            r#"{"error":"Payload too large","message":"The crash report is too large."}"#,
        );
    }
    match report(&state.db, &input, state.clock.now()).await {
        Ok(_) => {
            state.metrics.inc("metadata_relay_crash_reports_total", &[]);
            json_response(
                StatusCode::CREATED,
                r#"{"message":"Crash report received","status":"created"}"#,
            )
        }
        Err(error) => {
            // `Repo.insert!` raises: no IngestRejection, Phoenix's 500.
            tracing::error!(reason = %error, "Failed to store crash report");
            internal_server_error()
        }
    }
}

/// `validate_crash_report/1`: each missing key (a `null` value is present),
/// then a `stacktrace` that is not a list.
pub fn validate(params: &Value) -> Vec<String> {
    let mut errors: Vec<String> = ["error_type", "error_message", "stacktrace"]
        .into_iter()
        .filter(|field| params.get(field).is_none())
        .map(|field| format!("Missing required field: {field}"))
        .collect();
    if !params.get("stacktrace").is_some_and(Value::is_array) {
        errors.push("stacktrace must be a list".to_owned());
    }
    errors
}

/// An Elixir function raised on the input (the request ends in a 500).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Raise {
    /// `Protocol.UndefinedError` (`to_string/1` of a map).
    #[error("protocol String.Chars not implemented")]
    Undefined,
    /// `ArgumentError`, `FunctionClauseError` or a failed cast.
    #[error("argument error")]
    Argument,
}

/// The request as `ErrorTracker.Integrations.Plug.build_context/1` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestContext {
    /// `req_headers` as a map (the last of a repeated header wins), values
    /// redacted; `None` when a value is not UTF-8 (it does not encode).
    pub headers: Option<BTreeMap<String, String>>,
    pub host: String,
    pub ip: String,
    pub method: String,
    /// `conn.params`: query params with the body params merged over them.
    pub params: Option<Value>,
    pub path: String,
    pub query: String,
}

const SENSITIVE_HEADERS: [&str; 3] = ["authorization", "cookie", "set-cookie"];

impl RequestContext {
    pub fn from_parts(parts: &Parts) -> RequestContext {
        let mut headers = Some(BTreeMap::new());
        for (name, value) in &parts.headers {
            let name = name.as_str();
            let text = if SENSITIVE_HEADERS.contains(&name) {
                Some("[REDACTED]".to_owned())
            } else {
                std::str::from_utf8(value.as_bytes())
                    .ok()
                    .map(str::to_owned)
            };
            match (text, headers.as_mut()) {
                (Some(text), Some(map)) => {
                    map.insert(name.to_owned(), text);
                }
                (None, _) => headers = None,
                (Some(_), None) => {}
            }
        }
        let host = match parts.uri.authority() {
            Some(authority) => authority.host().to_owned(),
            None => parts
                .headers
                .get(HOST)
                .map(|v| parse_host_header(&String::from_utf8_lossy(v.as_bytes())).0)
                .unwrap_or_default(),
        };
        // `remote_ip/1`: the first X-Forwarded-For entry, whoever sent it.
        let ip = match parts.headers.get("x-forwarded-for") {
            Some(value) => String::from_utf8_lossy(value.as_bytes())
                .split(',')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            None => client_ip::peer(parts).to_string(),
        };
        let query = parts.uri.query().unwrap_or_default().to_owned();
        let params = parts.extensions.get::<BodyParams>().map(|body| {
            let mut merged = match parse_urlencoded(&query) {
                Ok(Value::Object(map)) => map,
                _ => Map::new(),
            };
            if let Value::Object(body) = &body.0 {
                for (k, v) in body {
                    merged.insert(k.clone(), v.clone());
                }
            }
            Value::Object(merged)
        });
        RequestContext {
            headers,
            host,
            ip,
            method: parts.method.as_str().to_owned(),
            params,
            path: parts
                .extensions
                .get::<RequestPath>()
                .map_or_else(|| parts.uri.path().to_owned(), |p| p.0.clone()),
            query,
        }
    }

    /// The `request.*` entries, or `None` when the context would not encode.
    fn write(&self, out: &mut String) -> Option<()> {
        let headers = self.headers.as_ref()?;
        out.push_str(r#","request.headers":{"#);
        for (i, (name, value)) in headers.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&json_string(name));
            out.push(':');
            out.push_str(&json_string(value));
        }
        out.push('}');
        let field = |out: &mut String, key: &str, value: &str| {
            let _ = write!(out, r#","request.{key}":{}"#, json_string(value));
        };
        field(out, "host", &self.host);
        field(out, "ip", &self.ip);
        field(out, "method", &self.method);
        out.push_str(r#","request.params":"#);
        match &self.params {
            Some(params) => jason::write(out, params),
            None => out.push_str("null"),
        }
        field(out, "path", &self.path);
        field(out, "query", &self.query);
        Some(())
    }
}

/// `store_crash_report/1` up to `ErrorTracker.report/3`: the kind, reason,
/// frames and context of a validated body.
pub fn crash_report(body: &Value, request: Option<&RequestContext>) -> Result<CrashReport, Raise> {
    let get = |key: &str| body.get(key);
    // `normalize_exception({kind, payload}, _)`: `Exception.normalize/3`
    // leaves a non-`:error` kind's payload alone.
    let kind = to_string(get("error_type").unwrap_or(&Value::Null))?;
    let reason = safe_to_string(get("error_message").unwrap_or(&Value::Null))?;

    let mut frames = Vec::new();
    if let Some(Value::Array(entries)) = get("stacktrace") {
        for entry in entries {
            if let Some(frame) = parse_stacktrace_entry(entry)? {
                frames.push(frame);
            }
        }
    }
    if frames.is_empty() {
        frames.extend(metadata_stack_frame(get("metadata"))?);
    }

    Ok(CrashReport {
        kind,
        reason,
        frames,
        context: context(body, request),
        breadcrumbs: Vec::new(),
    })
}

/// The occurrence's context JSON.
fn context(body: &Value, request: Option<&RequestContext>) -> String {
    let get = |key: &str| body.get(key).unwrap_or(&Value::Null);
    let source = if body.get("source").and_then(Value::as_str) == Some("player") {
        "player"
    } else {
        "server"
    };
    let empty = Value::Object(Map::new());
    let mut out = String::from(r#"{"version":"#);
    jason::write(&mut out, get("version"));
    out.push_str(r#","metadata":"#);
    jason::write(&mut out, body.get("metadata").unwrap_or(&empty));
    out.push_str(r#","source":"#);
    out.push_str(&json_string(source));
    out.push_str(r#","environment":"#);
    jason::write(&mut out, get("environment"));
    out.push_str(r#","occurred_at":"#);
    jason::write(&mut out, get("occurred_at"));
    if let Some(request) = request
        && request.write(&mut out).is_none()
    {
        return UNSERIALIZABLE.to_owned();
    }
    out.push('}');
    out
}

/// `parse_stacktrace_entry/1`: a map with both `file` and `line` keys.
fn parse_stacktrace_entry(entry: &Value) -> Result<Option<Frame>, Raise> {
    let Value::Object(map) = entry else {
        return Ok(None);
    };
    if !(map.contains_key("file") && map.contains_key("line")) {
        return Ok(None);
    }
    crash_frame(
        map.get("module"),
        map.get("function"),
        map.get("file"),
        map.get("line"),
    )
    .map(Some)
}

/// `metadata_stack_frame/1`: a frame when the metadata map has a truthy
/// `file` or `line`.
fn metadata_stack_frame(metadata: Option<&Value>) -> Result<Option<Frame>, Raise> {
    let Some(Value::Object(map)) = metadata else {
        return Ok(None);
    };
    let truthy = |v: Option<&Value>| !matches!(v, None | Some(Value::Null | Value::Bool(false)));
    let (file, line) = (map.get("file"), map.get("line"));
    if !(truthy(file) || truthy(line)) {
        return Ok(None);
    }
    crash_frame(map.get("module"), map.get("function"), file, line).map(Some)
}

/// `crash_frame/4` and what `Stacktrace.new/1` makes of it: `{nil,
/// qualify(module, name), arity, build_location(file, line)}`.
fn crash_frame(
    module: Option<&Value>,
    function: Option<&Value>,
    file: Option<&Value>,
    line: Option<&Value>,
) -> Result<Frame, Raise> {
    let (name, arity) = parse_function(nil_or(function))?;
    let function = qualify(nil_or(module), name)?;
    // `String.to_charlist/1` only takes a binary.
    let file = match nil_or(file) {
        None => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(_) => return Err(Raise::Argument),
    };
    let line = match nil_or(line) {
        None => None,
        Some(value) => Some(cast_integer(value).ok_or(Raise::Argument)?),
    };
    Ok(Frame {
        function,
        arity,
        file,
        line,
    })
}

/// A JSON `null` is `nil`, as a missing key is.
fn nil_or(value: Option<&Value>) -> Option<&Value> {
    value.filter(|v| !v.is_null())
}

/// `parse_function/1`: `"name/arity"` to `{name, arity}`, else arity 0.
fn parse_function(function: Option<&Value>) -> Result<(String, String), Raise> {
    match function {
        None => Ok(("unknown".to_owned(), "0".to_owned())),
        Some(Value::String(s)) => Ok(match s.split_once('/') {
            Some((name, arity)) => match parse_integer(arity) {
                Some(n) => (name.to_owned(), n),
                None => (s.clone(), "0".to_owned()),
            },
            None => (s.clone(), "0".to_owned()),
        }),
        Some(other) => Ok((to_string(other)?, "0".to_owned())),
    }
}

/// `qualify/2`: the module, without an `Elixir.` prefix, in front of the
/// name.
fn qualify(module: Option<&Value>, name: String) -> Result<String, Raise> {
    let Some(module) = module else {
        return Ok(name);
    };
    let module = to_string(module)?;
    Ok(match module.strip_prefix("Elixir.").unwrap_or(&module) {
        "" => name,
        m => format!("{m}.{name}"),
    })
}

/// `Integer.parse/1` that must consume the whole string: an optional sign,
/// then digits. Canonical decimal text.
fn parse_integer(s: &str) -> Option<String> {
    let (negative, digits) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let trimmed = digits.trim_start_matches('0');
    Some(match (trimmed, negative) {
        ("", _) => "0".to_owned(),
        (t, true) => format!("-{t}"),
        (t, false) => t.to_owned(),
    })
}

/// Ecto's `:integer` cast: an integer, or a string `Integer.parse/1` reads
/// whole.
fn cast_integer(value: &Value) -> Option<String> {
    match value {
        Value::Number(n) if !n.is_f64() => Some(n.to_string()),
        Value::String(s) => parse_integer(s),
        _ => None,
    }
}

/// `String.Chars.to_string/1` of a decoded JSON term.
pub fn to_string(value: &Value) -> Result<String, Raise> {
    match value {
        Value::Null => Ok(String::new()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Number(n) => Ok(jason::number(n)),
        Value::String(s) => Ok(s.clone()),
        Value::Array(items) => {
            let mut out = String::new();
            chardata(items, &mut out)?;
            Ok(out)
        }
        Value::Object(_) => Err(Raise::Undefined),
    }
}

/// `List.to_string/1`: strings, code points and nested lists.
fn chardata(items: &[Value], out: &mut String) -> Result<(), Raise> {
    for item in items {
        match item {
            Value::String(s) => out.push_str(s),
            Value::Array(nested) => chardata(nested, out)?,
            Value::Number(n) => {
                let c = n
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .and_then(char::from_u32)
                    .ok_or(Raise::Argument)?;
                out.push(c);
            }
            _ => return Err(Raise::Argument),
        }
    }
    Ok(())
}

/// `ErrorTracker`'s `safe_to_string/1`: `to_string/1`, or `inspect/1` when
/// `String.Chars` is not implemented.
fn safe_to_string(value: &Value) -> Result<String, Raise> {
    match to_string(value) {
        Err(Raise::Undefined) => Ok(inspect::value(value)),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn to_string_follows_string_chars() {
        assert_eq!(to_string(&json!(42)).unwrap(), "42");
        assert_eq!(to_string(&json!(1.5)).unwrap(), "1.5");
        assert_eq!(to_string(&json!(null)).unwrap(), "");
        assert_eq!(to_string(&json!(true)).unwrap(), "true");
        assert_eq!(to_string(&json!(["a", ["b", 99]])).unwrap(), "abc");
        assert_eq!(to_string(&json!([1.5])), Err(Raise::Argument));
        assert_eq!(to_string(&json!([{}])), Err(Raise::Argument));
        assert_eq!(to_string(&json!({"k": 1})), Err(Raise::Undefined));
        assert_eq!(safe_to_string(&json!({"k": 1})).unwrap(), r#"%{"k" => 1}"#);
    }

    #[test]
    fn integers_parse_like_integer_parse() {
        assert_eq!(parse_integer("+3").as_deref(), Some("3"));
        assert_eq!(parse_integer("-007").as_deref(), Some("-7"));
        assert_eq!(parse_integer("-0").as_deref(), Some("0"));
        assert_eq!(
            parse_integer("99999999999999999999").as_deref(),
            Some("99999999999999999999")
        );
        for bad in ["", "+", " 3", "3 ", "x", "1.0"] {
            assert_eq!(parse_integer(bad), None, "{bad:?}");
        }
    }

    /// Frames the pinned relay stored for these bodies (see the task report).
    #[test]
    fn frames_follow_crash_frame() {
        let frame = |entry: Value| parse_stacktrace_entry(&entry);
        assert_eq!(
            frame(json!({"file": "c.ex", "line": 3, "function": 7, "module": 8}))
                .unwrap()
                .unwrap()
                .function,
            "8.7"
        );
        assert_eq!(
            frame(json!({"file": "c.ex", "line": 3, "function": "g/1/2"}))
                .unwrap()
                .unwrap()
                .function,
            "g/1/2"
        );
        assert_eq!(
            frame(json!({"file": "a.ex", "line": "abc"})),
            Err(Raise::Argument)
        );
        assert_eq!(
            frame(json!({"file": "a.ex", "line": 1.5})),
            Err(Raise::Argument)
        );
        assert_eq!(frame(json!({"file": 5, "line": 1})), Err(Raise::Argument));
        assert_eq!(frame(json!({"file": "a.ex"})), Ok(None));
        let meta = |m: Value| metadata_stack_frame(Some(&m));
        assert_eq!(
            meta(json!({"file": false, "line": 9})),
            Err(Raise::Argument)
        );
        assert_eq!(meta(json!({"file": null, "line": false})), Ok(None));
        let f = meta(json!({"file": "m.ex", "line": -2, "function": "h/+3", "module": "Elixir.X"}))
            .unwrap()
            .unwrap();
        assert_eq!((f.function.as_str(), f.arity.as_str()), ("X.h", "3"));
        assert_eq!(f.line.as_deref(), Some("-2"));
    }
}
