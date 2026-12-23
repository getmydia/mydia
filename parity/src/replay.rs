//! `parity replay`: differential testing of two running servers.
//!
//! Every request in a [`RequestFile`] is sent to the left server (Elixir
//! mydia) and then to the right one (mydia-rs), in file order, with the same
//! `x-api-key`. The two answers must have the same status and the same JSON
//! body once each is normalized: the request's `ignore` paths are dropped, the
//! arrays named in `sort_arrays_by` are sorted by one field of their
//! elements, and object keys are put in a canonical order. A body that is not
//! JSON is compared as a string.
//!
//! Paths are a small `JSONPath` subset: `$`, then any number of `.field`,
//! `[*]`, `..field` (that field at any depth) and `[?(@.field=='text')]` steps (`$.data[*].updated_at`,
//! `$.data[?(@.key=='server.port')].value`). The filter keeps the array
//! elements whose `field` is the string `text`; as the last step of an
//! ignore it drops them.
//!
//! For the metadata relay, a request can also send a file's bytes as is
//! (`raw_body_file`, with `content_type`), sign itself with an Ed25519 key
//! from the keys directory (`sign`: `Authorization: MydiaSig ...`, computed
//! for each side at send time), send `--basic-auth` (`basic_auth`), and
//! capture values from each side's answer into that side's variables
//! (`capture`). Every key `<name>.key` in the keys directory also defines
//! `{key_<name>}`, its public key in unpadded base64url.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};

/// A replay request file (`parity/replay/*.toml`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestFile {
    /// The default of each request's `auth` (`true`).
    #[serde(default = "yes")]
    pub auth: bool,
    /// Response headers compared on every request, besides each request's
    /// own `compare_headers`.
    #[serde(default)]
    pub compare_headers: Vec<String>,
    #[serde(default)]
    pub request: Vec<Request>,
}

/// One `[[request]]`.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent TOML switch of the request file"
)]
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub name: String,
    /// Defaults to `POST` for a `document`.
    #[serde(default)]
    pub method: String,
    /// Path and query, with `{var}` placeholders. Defaults to `/api/graphql`
    /// for a `document`.
    #[serde(default)]
    pub path: String,
    /// JSON body: a TOML value, or a string holding JSON text. `{var}`
    /// placeholders are filled in its strings.
    pub body: Option<Value>,
    /// A GraphQL document file (relative to [`Replay::documents_root`]), with
    /// its `#import`ed fragments appended. The request is then
    /// `POST /api/graphql` (or `path`, when set) with the body
    /// `{"query": <document>, "variables": <variables>}`.
    pub document: Option<String>,
    /// `operationName` for a `document` with several operations.
    pub operation: Option<String>,
    /// GraphQL variables for `document`; `{var}` placeholders are filled in
    /// its strings.
    pub variables: Option<Value>,
    /// Extra request headers; `{var}` placeholders are filled in values.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Response headers compared too (names are case-insensitive).
    #[serde(default)]
    pub compare_headers: Vec<String>,
    /// The `document` is meant to answer with GraphQL `errors` (an invalid
    /// token, an unknown id). Without it, a request whose two answers both
    /// carry `errors` draws a warning: they match, but may prove nothing.
    #[serde(default)]
    pub expect_errors: bool,
    /// Compare status (and `compare_headers`) only, not the body.
    #[serde(default)]
    pub ignore_body: bool,
    /// Response headers left out of this request's comparison, though the
    /// file's `compare_headers` names them (a value that embeds a server
    /// clock, say).
    #[serde(default)]
    pub ignore_headers: Vec<String>,
    /// Compare a text body as its sorted lines (an order neither side
    /// promises, such as Prometheus series within a family).
    #[serde(default)]
    pub sort_lines: bool,
    /// Variables (`--var`s or earlier captures) whose value, wherever it
    /// appears in a string of this side's answer, is replaced by `{name}`
    /// before comparing: a per-side random value echoed back.
    #[serde(default)]
    pub unfill: Vec<String>,
    /// Paths removed from both bodies before comparing.
    #[serde(default)]
    pub ignore: Vec<String>,
    /// Array path to the element field it is sorted by.
    #[serde(default)]
    pub sort_arrays_by: BTreeMap<String, String>,
    /// Send the API key. `false` sends the request anonymously. Defaults to
    /// the file's `auth`.
    pub auth: Option<bool>,
    /// A file (relative to [`Replay::documents_root`]) whose bytes are the
    /// body, sent as they are, without placeholders.
    pub raw_body_file: Option<String>,
    /// The request's `content-type`. Defaults to `application/json` for a
    /// `body` or `document`, and to none for a `raw_body_file`. When it is
    /// set, a string `body` is sent as written (placeholders filled), not
    /// checked as JSON.
    pub content_type: Option<String>,
    /// The name of an Ed25519 key in [`Replay::keys_dir`]: the request gets
    /// `Authorization: MydiaSig signer=.., ts=.., sig=..` over
    /// `METHOD\nPATH\nhex(sha256(body))\nTS`, computed for each side when it
    /// is sent (`PATH` without the query).
    pub sign: Option<String>,
    /// Send `Authorization: Basic` with [`Replay::basic_auth`].
    #[serde(default)]
    pub basic_auth: bool,
    /// Variable name to where its value is in each side's answer: a body
    /// path (`$.code`, the first value it reaches) or `header:<name>`. Later
    /// requests use `{name}`, filled with that side's own value.
    #[serde(default)]
    pub capture: BTreeMap<String, String>,
}

fn yes() -> bool {
    true
}

impl RequestFile {
    pub fn parse(text: &str) -> Result<Self> {
        let file: Self = toml::from_str(text)?;
        for r in &file.request {
            if r.document.is_none() && (r.method.is_empty() || r.path.is_empty()) {
                bail!("request {:?} needs a method and a path", r.name);
            }
            if r.document.is_some() && r.body.is_some() {
                bail!("request {:?} sets both document and body", r.name);
            }
            if r.document.is_none() && (r.variables.is_some() || r.operation.is_some()) {
                bail!(
                    "request {:?} sets variables or operation without a document",
                    r.name
                );
            }
            if r.raw_body_file.is_some() && (r.body.is_some() || r.document.is_some()) {
                bail!(
                    "request {:?} sets raw_body_file with a body or document",
                    r.name
                );
            }
            for p in r.ignore.iter().chain(r.sort_arrays_by.keys()) {
                parse_path(p).with_context(|| format!("request {:?}", r.name))?;
            }
            if r.sort_lines && r.ignore_body {
                bail!("request {:?} sorts the lines of a body it ignores", r.name);
            }
            for name in &r.unfill {
                if !is_var_name(name) {
                    bail!("request {:?}: bad unfill name {name:?}", r.name);
                }
            }
            for (name, at) in &r.capture {
                if !is_var_name(name) {
                    bail!("request {:?}: bad capture name {name:?}", r.name);
                }
                if at.strip_prefix("header:").is_none() {
                    parse_path(at).with_context(|| format!("request {:?}", r.name))?;
                    if r.ignore_body {
                        bail!(
                            "request {:?} captures {name} from a body it ignores",
                            r.name
                        );
                    }
                }
            }
        }
        Ok(file)
    }
}

/// Where to send requests and what to fill in.
pub struct Replay {
    /// Base URL of the reference server (Elixir).
    pub left: String,
    /// Base URL of the server under test (Rust).
    pub right: String,
    /// Sent as `x-api-key` on every request with `auth = true`.
    pub api_key: Option<String>,
    /// Values for `{name}` placeholders in paths and bodies.
    pub vars: BTreeMap<String, String>,
    /// Directory `document` and `raw_body_file` paths are relative to.
    pub documents_root: PathBuf,
    /// `user:pass` sent as `Authorization: Basic` on `basic_auth` requests.
    pub basic_auth: Option<String>,
    /// Directory of the Ed25519 keys (`<name>.key`) `sign` names. A missing
    /// directory holds no keys.
    pub keys_dir: PathBuf,
}

/// One server's answer: the status and the body as received (parsed JSON,
/// or a string when the body is not JSON).
#[derive(Debug, Clone)]
pub struct Exchange {
    pub status: u16,
    pub body: Value,
    /// The response headers named by `compare_headers` (lowercase name, value).
    pub headers: BTreeMap<String, String>,
}

/// The result of one request.
#[derive(Debug)]
pub struct Outcome {
    pub name: String,
    pub method: String,
    pub path: String,
    pub left: Exchange,
    pub right: Exchange,
    /// A unified diff of the normalized answers, when they differ.
    pub diff: Option<String>,
}

impl Outcome {
    pub fn matched(&self) -> bool {
        self.diff.is_none()
    }
}

/// Everything a replay found.
#[derive(Debug)]
pub struct Report {
    pub outcomes: Vec<Outcome>,
    /// Things worth a look that do not fail the run: `--var`s no request
    /// uses, ignores that removed nothing on either side, and key-filter
    /// ignores that removed an element on both sides (the key may now be
    /// ported, and the ignore may be hiding a difference).
    pub warnings: Vec<String>,
}

/// Sends every request to both servers and compares the answers. A
/// placeholder without a value is an error, before anything is sent.
pub async fn run(cfg: &Replay, file: &RequestFile) -> Result<Report> {
    install_crypto_provider();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let keys = crate::keys::load_dir(&cfg.keys_dir)?;
    let key_vars: BTreeMap<String, String> = keys
        .iter()
        .map(|(name, key)| (format!("key_{name}"), crate::keys::public_b64url(key)))
        .collect();
    let mut base_vars = cfg.vars.clone();
    for (k, v) in &key_vars {
        base_vars.entry(k.clone()).or_insert_with(|| v.clone());
    }

    let (raw_bodies, used) = check_requests(cfg, file, &keys, &base_vars)?;
    let mut warnings: Vec<String> = cfg
        .vars
        .keys()
        .filter(|k| !used.contains(*k))
        .map(|k| format!("--var {k} is not used by any request"))
        .collect();

    let mut sides = [base_vars.clone(), base_vars];
    let mut outcomes = Vec::with_capacity(file.request.len());
    for (r, raw) in file.request.iter().zip(&raw_bodies) {
        let compare_headers: Vec<String> = file
            .compare_headers
            .iter()
            .chain(&r.compare_headers)
            .map(|h| h.to_ascii_lowercase())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let mut exchanges = Vec::with_capacity(2);
        let mut path = String::new();
        for (side, base) in [("left", &cfg.left), ("right", &cfg.right)] {
            let vars = &mut sides[usize::from(side == "right")];
            let ctx = || format!("request {:?} to the {side} server", r.name);
            let prepared =
                prepare(cfg, r, vars, &mut BTreeSet::new(), raw.as_deref()).with_context(ctx)?;
            let sent = Sent {
                key: if r.auth.unwrap_or(file.auth) {
                    cfg.api_key.as_deref()
                } else {
                    None
                },
                basic: if r.basic_auth {
                    cfg.basic_auth.as_deref()
                } else {
                    None
                },
                sign: r.sign.as_ref().and_then(|n| keys.get(n)),
                compare_headers: &compare_headers,
            };
            let (exchange, headers) = send(&client, r, base, &prepared, &sent)
                .await
                .with_context(ctx)?;
            for (name, at) in &r.capture {
                let value = capture(&exchange.body, &headers, at)
                    .with_context(|| format!("capture {name} = {at:?} found nothing"))
                    .with_context(ctx)?;
                vars.insert(name.clone(), value);
            }
            let mut exchange = exchange;
            for name in &r.unfill {
                if let Some(value) = vars.get(name).filter(|v| !v.is_empty()) {
                    unfill(&mut exchange.body, value, &format!("{{{name}}}"));
                }
            }
            if path.is_empty() {
                // The left side's path, as filled with its own captures.
                path = prepared.path;
            }
            exchanges.push(exchange);
        }
        let right = exchanges.pop().context("no right exchange")?;
        let left = exchanges.pop().context("no left exchange")?;
        if r.document.is_some()
            && !r.expect_errors
            && [&left, &right].iter().all(|e| has_graphql_errors(&e.body))
        {
            warnings.push(format!(
                "request {:?}: both servers answered with GraphQL errors; fix the request, \
                 or set expect_errors if that is the point",
                r.name
            ));
        }
        let (diff, ignore_warnings) = compare(r, &left, &right)?;
        warnings.extend(ignore_warnings);
        outcomes.push(Outcome {
            name: r.name.clone(),
            method: method_of(r),
            path,
            left,
            right,
            diff,
        });
    }
    Ok(Report { outcomes, warnings })
}

/// A request's `raw_body_file` bytes.
type RawBody = Option<Vec<u8>>;

/// Checks every request before anything is sent: placeholders resolve (a
/// captured variable counts from the request after the one capturing it),
/// raw body files exist, keys exist, credentials were given. Returns each
/// request's raw body and the `--var`s used.
fn check_requests(
    cfg: &Replay,
    file: &RequestFile,
    keys: &BTreeMap<String, ed25519_dalek::SigningKey>,
    base_vars: &BTreeMap<String, String>,
) -> Result<(Vec<RawBody>, BTreeSet<String>)> {
    let mut used = BTreeSet::new();
    let mut known = base_vars.clone();
    let mut raw_bodies = Vec::with_capacity(file.request.len());
    for r in &file.request {
        let ctx = || format!("request {:?}", r.name);
        let raw = match &r.raw_body_file {
            Some(f) => {
                let path = cfg.documents_root.join(f);
                Some(
                    std::fs::read(&path)
                        .with_context(|| format!("reading {}", path.display()))
                        .with_context(ctx)?,
                )
            }
            None => None,
        };
        prepare(cfg, r, &known, &mut used, raw.as_deref()).with_context(ctx)?;
        for name in &r.unfill {
            if !known.contains_key(name) {
                bail!(
                    "request {:?} unfills {{{name}}}, which has no value yet",
                    r.name
                );
            }
            used.insert(name.clone());
        }
        if let Some(name) = &r.sign
            && !keys.contains_key(name)
        {
            bail!(
                "request {:?} signs with {name:?}, which is not in {}",
                r.name,
                cfg.keys_dir.display()
            );
        }
        if r.basic_auth && cfg.basic_auth.is_none() {
            bail!("request {:?} needs --basic-auth and none was given", r.name);
        }
        if r.auth.unwrap_or(file.auth) && cfg.api_key.is_none() {
            bail!("request {:?} needs an API key and none was given", r.name);
        }
        for name in r.capture.keys() {
            // A placeholder value that fits both a JSON string and a number.
            known.insert(name.clone(), "0".to_owned());
        }
        raw_bodies.push(raw);
    }
    Ok((raw_bodies, used))
}

/// A request with its placeholders filled for one side.
struct Prepared {
    path: String,
    body: Option<Vec<u8>>,
    content_type: Option<String>,
    headers: Vec<(String, String)>,
}

/// What one side's send adds to a [`Prepared`] request.
struct Sent<'a> {
    key: Option<&'a str>,
    basic: Option<&'a str>,
    sign: Option<&'a ed25519_dalek::SigningKey>,
    compare_headers: &'a [String],
}

fn method_of(r: &Request) -> String {
    if r.method.is_empty() {
        "POST".to_owned()
    } else {
        r.method.to_uppercase()
    }
}

/// Fills `r`'s placeholders from `vars`, recording the names used.
fn prepare(
    cfg: &Replay,
    r: &Request,
    vars: &BTreeMap<String, String>,
    used: &mut BTreeSet<String>,
    raw: Option<&[u8]>,
) -> Result<Prepared> {
    let path = if r.path.is_empty() {
        "/api/graphql".to_owned()
    } else {
        fill(&r.path, vars, used)?
    };
    let json = || Some("application/json".to_owned());
    let (body, content_type) = if let Some(doc) = &r.document {
        let query = document_source(&cfg.documents_root, doc)?;
        let variables = match &r.variables {
            Some(v) => fill_value(v, vars, used)?,
            None => Value::Object(Map::new()),
        };
        let body = serde_json::to_string(
            &serde_json::json!({"query": query, "operationName": r.operation, "variables": variables}),
        )?;
        (
            Some(body.into_bytes()),
            r.content_type.clone().or_else(json),
        )
    } else if let Some(raw) = raw {
        (Some(raw.to_vec()), r.content_type.clone())
    } else if let Some(b) = &r.body {
        match (&r.content_type, b) {
            (Some(ct), Value::String(text)) => {
                (Some(fill(text, vars, used)?.into_bytes()), Some(ct.clone()))
            }
            (ct, b) => (
                Some(body_text(b, vars, used)?.into_bytes()),
                ct.clone().or_else(json),
            ),
        }
    } else {
        (None, r.content_type.clone())
    };
    let mut headers = Vec::with_capacity(r.headers.len());
    for (k, v) in &r.headers {
        headers.push((k.clone(), fill(v, vars, used)?));
    }
    Ok(Prepared {
        path,
        body,
        content_type,
        headers,
    })
}

/// The value `at` names in an answer: `header:<name>` or a body path.
fn capture(body: &Value, headers: &reqwest::header::HeaderMap, at: &str) -> Option<String> {
    if let Some(name) = at.strip_prefix("header:") {
        return headers.get(name)?.to_str().ok().map(str::to_owned);
    }
    let steps = parse_path(at).ok()?;
    let mut body = body.clone();
    let mut found = None;
    visit(&mut body, &steps, &mut |v| {
        if found.is_none() {
            found = Some(match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
        }
    });
    found
}

fn is_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

/// Replay speaks plain HTTP only, but in a workspace build reqwest has rustls
/// without a provider and will not build a client until one is installed.
/// An already installed provider is fine.
#[expect(
    deprecated,
    reason = "ring's provider lacks post-quantum key exchange; no TLS is ever negotiated here"
)]
pub(crate) fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// Replaces each `{name}` (a name is `[A-Za-z_][A-Za-z0-9_]*`) with its
/// value, recording the names used. A name with no value is an error.
fn fill(
    text: &str,
    vars: &BTreeMap<String, String>,
    used: &mut BTreeSet<String>,
) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let name_len = after
            .char_indices()
            .find(|&(i, c)| !(c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())))
            .map_or(after.len(), |(i, _)| i);
        if name_len > 0 && after[name_len..].starts_with('}') {
            let name = &after[..name_len];
            let value = vars
                .get(name)
                .with_context(|| format!("no --var for {{{name}}}"))?;
            used.insert(name.to_owned());
            out.push_str(value);
            rest = &after[name_len + 1..];
        } else {
            out.push('{');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

fn fill_value(
    v: &Value,
    vars: &BTreeMap<String, String>,
    used: &mut BTreeSet<String>,
) -> Result<Value> {
    Ok(match v {
        Value::String(s) => Value::String(fill(s, vars, used)?),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|i| fill_value(i, vars, used))
                .collect::<Result<_>>()?,
        ),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| Ok((k.clone(), fill_value(v, vars, used)?)))
                .collect::<Result<_>>()?,
        ),
        other => other.clone(),
    })
}

/// The JSON text of a request body. A string body is JSON text already.
fn body_text(
    body: &Value,
    vars: &BTreeMap<String, String>,
    used: &mut BTreeSet<String>,
) -> Result<String> {
    match body {
        Value::String(text) => {
            let text = fill(text, vars, used)?;
            serde_json::from_str::<Value>(&text).context("body is not JSON")?;
            Ok(text)
        }
        other => Ok(serde_json::to_string(&fill_value(other, vars, used)?)?),
    }
}

async fn send(
    client: &reqwest::Client,
    r: &Request,
    base: &str,
    p: &Prepared,
    sent: &Sent<'_>,
) -> Result<(Exchange, reqwest::header::HeaderMap)> {
    use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
    let url = format!("{}{}", base.trim_end_matches('/'), p.path);
    let method = method_of(r);
    let reqwest_method = reqwest::Method::from_bytes(method.as_bytes())
        .with_context(|| format!("bad method {method:?}"))?;
    let mut headers = HeaderMap::new();
    let mut put_header = |name: &str, value: &str| -> Result<()> {
        headers.insert(
            HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("bad header name {name:?}"))?,
            HeaderValue::from_str(value).with_context(|| format!("bad value for header {name}"))?,
        );
        Ok(())
    };
    put_header("accept", "application/json")?;
    if let Some(ct) = &p.content_type {
        put_header("content-type", ct)?;
    }
    if let Some(key) = sent.key {
        put_header("x-api-key", key)?;
    }
    if let Some(basic) = sent.basic {
        use base64::Engine as _;
        let token = base64::engine::general_purpose::STANDARD.encode(basic);
        put_header("authorization", &format!("Basic {token}"))?;
    }
    if let Some(key) = sent.sign {
        let request_path = p.path.split('?').next().unwrap_or_default();
        let body = p.body.as_deref().unwrap_or_default();
        let ts = crate::keys::now_ms();
        put_header(
            "authorization",
            &crate::keys::mydia_sig(key, &method, request_path, body, ts),
        )?;
    }
    // The request's own headers win over the defaults above.
    for (k, v) in &p.headers {
        put_header(k, v)?;
    }
    let mut req = client.request(reqwest_method, &url).headers(headers);
    if let Some(body) = &p.body {
        req = req.body(body.clone());
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("sending to {url}"))?;
    let status = resp.status().as_u16();
    let all_headers = resp.headers().clone();
    let headers = sent
        .compare_headers
        .iter()
        .filter_map(|name| {
            let value = all_headers.get(name)?.to_str().ok()?;
            Some((name.clone(), value.to_owned()))
        })
        .collect();
    let body = if r.ignore_body {
        Value::Null
    } else {
        body_value(&resp.bytes().await?)
    };
    Ok((
        Exchange {
            status,
            body,
            headers,
        },
        all_headers,
    ))
}

/// Replaces `value` by `with` in every string of `body`.
fn unfill(body: &mut Value, value: &str, with: &str) {
    match body {
        Value::String(s) if s.contains(value) => *s = s.replace(value, with),
        Value::Array(items) => items.iter_mut().for_each(|i| unfill(i, value, with)),
        Value::Object(m) => m.values_mut().for_each(|v| unfill(v, value, with)),
        _ => {}
    }
}

/// A body as compared: its JSON, else its text, else (not UTF-8) its length
/// and digest.
fn body_value(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned())),
        Err(_) => Value::String(format!(
            "<{} bytes, sha256 {}>",
            bytes.len(),
            crate::keys::sha256_hex(bytes)
        )),
    }
}

fn has_graphql_errors(body: &Value) -> bool {
    body.get("errors")
        .and_then(Value::as_array)
        .is_some_and(|e| !e.is_empty())
}

/// The document file at `root/name` followed by each `#import '<path>'` it
/// names (relative to the importing file, recursively, each file once), as
/// the player's build resolves them.
fn document_source(root: &Path, name: &str) -> Result<String> {
    fn visit(file: &Path, seen: &mut BTreeSet<PathBuf>, out: &mut String) -> Result<()> {
        let file = file
            .canonicalize()
            .with_context(|| format!("reading {}", file.display()))?;
        if !seen.insert(file.clone()) {
            return Ok(());
        }
        let text = std::fs::read_to_string(&file)
            .with_context(|| format!("reading {}", file.display()))?;
        out.push_str(&text);
        out.push('\n');
        let dir = file.parent().map(Path::to_path_buf).unwrap_or_default();
        for line in text.lines() {
            let Some(rest) = line.trim().strip_prefix("#import") else {
                continue;
            };
            let import = rest.trim().trim_matches(['\'', '"']);
            visit(&dir.join(import), seen, out)?;
        }
        Ok(())
    }
    let mut out = String::new();
    visit(&root.join(name), &mut BTreeSet::new(), &mut out)?;
    Ok(out)
}

/// `None` when both answers match after normalization, else their diff;
/// plus the warnings about this request's ignores.
fn compare(
    r: &Request,
    left: &Exchange,
    right: &Exchange,
) -> Result<(Option<String>, Vec<String>)> {
    let render = |e: &Exchange| -> Result<(String, Vec<usize>)> {
        let (mut body, removed) = normalize_counting(e.body.clone(), &r.ignore, &r.sort_arrays_by)?;
        if r.sort_lines
            && let Value::String(s) = &body
        {
            let mut lines: Vec<&str> = s.lines().collect();
            lines.sort_unstable();
            body = Value::String(lines.join("\n"));
        }
        let mut text = format!("status: {}\n", e.status);
        for (k, v) in &e.headers {
            if r.ignore_headers.iter().any(|h| h.eq_ignore_ascii_case(k)) {
                continue;
            }
            writeln!(text, "header {k}: {v}")?;
        }
        if !r.ignore_body {
            writeln!(text, "{}", serde_json::to_string_pretty(&body)?)?;
        }
        Ok((text, removed))
    };
    let (l, l_removed) = render(left)?;
    let (rt, r_removed) = render(right)?;
    let mut warnings = Vec::new();
    for (i, path) in r.ignore.iter().enumerate() {
        let (on_left, on_right) = (l_removed[i] > 0, r_removed[i] > 0);
        if !on_left && !on_right {
            warnings.push(format!(
                "request {:?}: ignore {path} matched nothing on either side",
                r.name
            ));
        } else if on_left && on_right && matches!(parse_path(path)?.last(), Some(Step::Where(..))) {
            warnings.push(format!(
                "request {:?}: ignore {path} matched on both sides; if the key is ported now, \
                 drop the ignore so it is compared",
                r.name
            ));
        }
    }
    Ok(((l != rt).then(|| unified_diff(&l, &rt)), warnings))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Field(String),
    /// `..field`: `field` of every object at any depth.
    Deep(String),
    Each,
    /// `[?(@.field=='text')]`
    Where(String, String),
}

pub(crate) fn parse_path(path: &str) -> Result<Vec<Step>> {
    let Some(mut rest) = path.strip_prefix('$') else {
        bail!("path {path:?} must start with `$`");
    };
    let mut steps = Vec::new();
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[*]") {
            steps.push(Step::Each);
            rest = r;
        } else if let Some(r) = rest.strip_prefix("[?(@.") {
            let (filter, r) = r
                .split_once("')]")
                .with_context(|| format!("path {path:?}: unterminated filter"))?;
            let Some((field, text)) = filter.split_once("=='") else {
                bail!("path {path:?}: a filter is [?(@.field=='text')]");
            };
            if field.is_empty() || text.contains('\'') {
                bail!("path {path:?}: a filter is [?(@.field=='text')]");
            }
            steps.push(Step::Where(field.to_owned(), text.to_owned()));
            rest = r;
        } else if let Some(r) = rest.strip_prefix("..") {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            if end == 0 {
                bail!("path {path:?} has an empty field name");
            }
            steps.push(Step::Deep(r[..end].to_owned()));
            rest = &r[end..];
        } else if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            if end == 0 {
                bail!("path {path:?} has an empty field name");
            }
            steps.push(Step::Field(r[..end].to_owned()));
            rest = &r[end..];
        } else {
            bail!("path {path:?}: expected `.field`, `[*]` or `[?(...)]` at {rest:?}");
        }
    }
    Ok(steps)
}

/// Drops the ignored paths, sorts the named arrays and puts every object's
/// keys in order.
pub fn normalize(
    body: Value,
    ignore: &[String],
    sort_arrays_by: &BTreeMap<String, String>,
) -> Result<Value> {
    Ok(normalize_counting(body, ignore, sort_arrays_by)?.0)
}

/// [`normalize`], also returning how many values each ignore removed.
fn normalize_counting(
    mut body: Value,
    ignore: &[String],
    sort_arrays_by: &BTreeMap<String, String>,
) -> Result<(Value, Vec<usize>)> {
    let mut removed = Vec::with_capacity(ignore.len());
    for p in ignore {
        let steps = parse_path(p)?;
        if steps.is_empty() {
            removed.push(usize::from(!body.is_null()));
            body = Value::Null;
        } else {
            removed.push(remove(&mut body, &steps));
        }
    }
    for (p, field) in sort_arrays_by {
        let steps = parse_path(p)?;
        visit(&mut body, &steps, &mut |v| {
            if let Value::Array(items) = v {
                items.sort_by_key(|item| sort_key(item, field));
            }
        });
    }
    Ok((canonical(body), removed))
}

fn sort_key(v: &Value, field: &str) -> String {
    v.get(field)
        .map(|k| canonical(k.clone()).to_string())
        .unwrap_or_default()
}

fn is_match(item: &Value, field: &str, text: &str) -> bool {
    item.get(field).and_then(Value::as_str) == Some(text)
}

/// Removes what `steps` points at. A trailing `[*]` empties the array; a
/// trailing filter drops the matching elements. Returns how many values it
/// removed.
fn remove(v: &mut Value, steps: &[Step]) -> usize {
    let Some((last, parents)) = steps.split_last() else {
        return 0;
    };
    let mut removed = 0;
    if let Step::Deep(f) = last {
        visit(v, parents, &mut |parent| removed += remove_deep(parent, f));
        return removed;
    }
    visit(v, parents, &mut |parent| match (last, parent) {
        (Step::Field(f), Value::Object(m)) => {
            removed += usize::from(m.remove(f).is_some());
        }
        (Step::Each, Value::Array(items)) => {
            removed += items.len();
            items.clear();
        }
        (Step::Where(field, text), Value::Array(items)) => {
            let before = items.len();
            items.retain(|item| !is_match(item, field, text));
            removed += before - items.len();
        }
        _ => {}
    });
    removed
}

/// Removes `field` from `v` and every object below it.
fn remove_deep(v: &mut Value, field: &str) -> usize {
    match v {
        Value::Object(m) => {
            let own = usize::from(m.remove(field).is_some());
            own + m.values_mut().map(|c| remove_deep(c, field)).sum::<usize>()
        }
        Value::Array(items) => items.iter_mut().map(|c| remove_deep(c, field)).sum(),
        _ => 0,
    }
}

/// Calls `f` on every value `steps` reaches; missing parts are skipped.
pub(crate) fn visit(v: &mut Value, steps: &[Step], f: &mut dyn FnMut(&mut Value)) {
    match steps.split_first() {
        None => f(v),
        Some((Step::Field(name), rest)) => {
            if let Some(child) = v.as_object_mut().and_then(|m| m.get_mut(name)) {
                visit(child, rest, f);
            }
        }
        Some((Step::Deep(name), rest)) => match v {
            Value::Object(m) => {
                if let Some(child) = m.get_mut(name) {
                    visit(child, rest, f);
                }
                for child in m.values_mut() {
                    visit(child, steps, f);
                }
            }
            Value::Array(items) => {
                for child in items {
                    visit(child, steps, f);
                }
            }
            _ => {}
        },
        Some((Step::Each, rest)) => {
            if let Some(items) = v.as_array_mut() {
                for item in items {
                    visit(item, rest, f);
                }
            }
        }
        Some((Step::Where(field, text), rest)) => {
            if let Some(items) = v.as_array_mut() {
                for item in items.iter_mut().filter(|i| is_match(i, field, text)) {
                    visit(item, rest, f);
                }
            }
        }
    }
}

/// The same value with every object's keys inserted in sorted order.
fn canonical(v: Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut entries: Vec<(String, Value)> = m.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, canonical(v)))
                    .collect::<Map<_, _>>(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// Lines of context kept around each change.
const CONTEXT: usize = 3;

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Same,
    Del,
    Add,
}

/// A unified diff (`--- left` / `+++ right`) of two texts, line by line.
pub fn unified_diff(left: &str, right: &str) -> String {
    let old: Vec<&str> = left.lines().collect();
    let new: Vec<&str> = right.lines().collect();
    // Longest common subsequence table, from the end.
    let mut lcs = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    // (op, left line index, right line index, text)
    let mut ops: Vec<(Op, usize, usize, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            ops.push((Op::Same, i, j, old[i]));
            i += 1;
            j += 1;
        } else if i < old.len() && (j == new.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // On a tie the deletion comes first: `-old` reads before `+new`.
            ops.push((Op::Del, i, j, old[i]));
            i += 1;
        } else {
            ops.push((Op::Add, i, j, new[j]));
            j += 1;
        }
    }
    let mut out = String::from("--- left\n+++ right\n");
    let changed: Vec<usize> = (0..ops.len()).filter(|&k| ops[k].0 != Op::Same).collect();
    let mut next = 0;
    while next < changed.len() {
        let start = changed[next].saturating_sub(CONTEXT);
        let mut end = changed[next];
        while next < changed.len() && changed[next] <= end + 2 * CONTEXT {
            end = changed[next];
            next += 1;
        }
        let end = (end + CONTEXT + 1).min(ops.len());
        let hunk = &ops[start..end];
        let count = |op: Op| hunk.iter().filter(|o| o.0 == op || o.0 == Op::Same).count();
        let (l0, r0) = (hunk[0].1, hunk[0].2);
        let _ = writeln!(
            out,
            "@@ -{},{} +{},{} @@",
            l0 + 1,
            count(Op::Del),
            r0 + 1,
            count(Op::Add)
        );
        for (op, _, _, text) in hunk {
            let sign = match op {
                Op::Same => ' ',
                Op::Del => '-',
                Op::Add => '+',
            };
            let _ = writeln!(out, "{sign}{text}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paths_parse() {
        assert_eq!(parse_path("$").unwrap(), vec![]);
        assert_eq!(
            parse_path("$.data[*].updated_at").unwrap(),
            vec![
                Step::Field("data".into()),
                Step::Each,
                Step::Field("updated_at".into())
            ]
        );
        assert_eq!(
            parse_path("$.data[?(@.key=='server.port')].value").unwrap(),
            vec![
                Step::Field("data".into()),
                Step::Where("key".into(), "server.port".into()),
                Step::Field("value".into())
            ]
        );
        assert!(parse_path("$.data[?(@.key==x)]").is_err());
        assert!(parse_path("$.data[?(@.key=='x'").is_err());
        assert!(parse_path("data").is_err());
        assert_eq!(parse_path("$..x").unwrap(), vec![Step::Deep("x".into())]);
        assert!(parse_path("$...x").is_err());
        assert!(parse_path("$[0]").is_err());
    }

    #[test]
    fn normalize_drops_sorts_and_orders() {
        let body = json!({"z": 1, "data": [{"k": "b", "t": 1}, {"k": "a", "t": 2}], "ts": 3});
        let out = normalize(
            body,
            &["$.ts".into(), "$.data[*].t".into()],
            &BTreeMap::from([("$.data".into(), "k".into())]),
        )
        .unwrap();
        assert_eq!(
            serde_json::to_string(&out).unwrap(),
            r#"{"data":[{"k":"a"},{"k":"b"}],"z":1}"#
        );
    }

    #[test]
    fn filters_select_array_elements() {
        let body = json!({"data": [
            {"key": "a", "value": 1},
            {"key": "b", "value": 2},
            {"key": "c", "value": 3}
        ]});
        let out = normalize(
            body,
            &[
                "$.data[?(@.key=='a')].value".into(),
                "$.data[?(@.key=='c')]".into(),
            ],
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(
            out,
            json!({"data": [{"key": "a"}, {"key": "b", "value": 2}]})
        );
    }

    #[test]
    fn diff_marks_changed_lines() {
        let d = unified_diff("a\nb\nc\n", "a\nx\nc\n");
        assert!(d.contains("-b\n+x\n"), "{d}");
        assert!(d.contains(" a\n"), "{d}");
        assert_eq!(unified_diff("a\n", "a\n"), "--- left\n+++ right\n");
    }
}
