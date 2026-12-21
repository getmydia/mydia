//! Cardigann login (`Mydia.Indexers.Cardigann.Login`), its HTTP session and
//! the `login:` definition block.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use mydia_net::{Client, Method, RawRequest};
use scraper::ElementRef;
use serde_json::Value;
use serde_yaml::Value as Yaml;

use super::charset;
use super::result::apply_filters;
use super::scope::{allows, cleartext, resolve, resolve_page, trusted_origins};
use super::selector::HtmlDocument;
use super::template::{TemplateContext, try_render};
use super::{FilterSpec, ParsedDefinition, build_context};
use crate::error::IndexerError;

use super::{map_get, parse_filters, value_to_string, yaml_bool, yaml_string};

/// `Login.Http`'s request timeout.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// `Login.Http.@max_hops`.
const MAX_LOGIN_HOPS: usize = 5;
/// `Login.Form.@twofa_keys`.
const TWOFA_KEYS: [&str; 3] = ["2facode", "2fa_code", "alt2fatoken"];

/// A `login.selectorinputs` / `login.getselectorinputs` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectorInput {
    pub selector: String,
    pub attribute: Option<String>,
    pub filters: Vec<FilterSpec>,
    pub optional: bool,
}

/// A `login.error` block: an element whose presence fails the login, with an
/// optional selector naming the message to show.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginErrorSelector {
    pub selector: String,
    pub message: Option<String>,
}

/// `login.test`: the page a logged-in session must show.
#[derive(Debug, Clone, PartialEq)]
pub struct LoginTest {
    pub path: Option<String>,
    pub selector: Option<String>,
}

/// `login.captcha`.
#[derive(Debug, Clone, PartialEq)]
pub struct CaptchaSpec {
    pub kind: String,
    pub selector: Option<String>,
    pub input: Option<String>,
}

/// The parsed `login:` block (`CardigannParser.parse_login_config/1`).
#[derive(Debug, Clone, PartialEq)]
pub struct LoginSpec {
    pub method: String,
    pub path: Option<String>,
    pub submitpath: Option<String>,
    pub form: String,
    pub selectors: bool,
    pub inputs: BTreeMap<String, String>,
    pub selectorinputs: BTreeMap<String, SelectorInput>,
    pub getselectorinputs: BTreeMap<String, SelectorInput>,
    pub errors: Vec<LoginErrorSelector>,
    pub test: Option<LoginTest>,
    pub cookies: Vec<String>,
    pub captcha: Option<CaptchaSpec>,
    pub headers: BTreeMap<String, Vec<String>>,
}

impl LoginSpec {
    /// A login input that renders one of the 2FA config keys.
    fn twofa_key(&self) -> Option<String> {
        TWOFA_KEYS.iter().find_map(|key| {
            let needle = format!(".Config.{key}");
            self.inputs
                .values()
                .any(|value| value.contains(&needle))
                .then(|| (*key).to_owned())
        })
    }

    /// `Login.needs_person?/1`: true when a form login needs a person (an image
    /// captcha or a one-time 2FA code).
    pub fn needs_person(&self) -> bool {
        self.method == "form"
            && (self
                .captcha
                .as_ref()
                .is_some_and(|captcha| captcha.kind == "image")
                || self.twofa_key().is_some())
    }
}

fn normalize_selector(value: Option<&Yaml>) -> SelectorInput {
    match value {
        Some(Yaml::String(selector)) => SelectorInput {
            selector: selector.clone(),
            attribute: None,
            filters: Vec::new(),
            optional: false,
        },
        Some(Yaml::Mapping(map)) => SelectorInput {
            selector: yaml_string(map_get(map, "selector")).unwrap_or_default(),
            attribute: yaml_string(map_get(map, "attribute")),
            filters: parse_filters(map_get(map, "filters")),
            optional: yaml_bool(map_get(map, "optional"), false),
        },
        _ => SelectorInput {
            selector: String::new(),
            attribute: None,
            filters: Vec::new(),
            optional: false,
        },
    }
}

fn parse_selector_inputs(value: Option<&Yaml>) -> BTreeMap<String, SelectorInput> {
    let Some(Yaml::Mapping(map)) = value else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(name, block)| (value_to_string(name), normalize_selector(Some(block))))
        .collect()
}

fn parse_login_inputs(value: Option<&Yaml>) -> BTreeMap<String, String> {
    let Some(Yaml::Mapping(map)) = value else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(name, value)| {
            let rendered = match value {
                Yaml::Null => String::new(),
                other => value_to_string(other),
            };
            (value_to_string(name), rendered)
        })
        .collect()
}

fn parse_error_selectors(value: Option<&Yaml>) -> Vec<LoginErrorSelector> {
    let entries: Vec<&Yaml> = match value {
        None | Some(Yaml::Null) => Vec::new(),
        Some(Yaml::Sequence(items)) => items.iter().collect(),
        Some(other) => vec![other],
    };
    entries
        .into_iter()
        .map(|entry| {
            let block = normalize_selector(Some(entry));
            let message = entry
                .as_mapping()
                .and_then(|map| map_get(map, "message"))
                .map(|message| normalize_selector(Some(message)).selector)
                .filter(|selector| !selector.is_empty());
            LoginErrorSelector {
                selector: block.selector,
                message,
            }
        })
        .collect()
}

fn parse_login_test(value: Option<&Yaml>) -> Option<LoginTest> {
    let map = value?.as_mapping()?;
    Some(LoginTest {
        path: yaml_string(map_get(map, "path")),
        selector: yaml_string(map_get(map, "selector")),
    })
}

fn parse_captcha(value: Option<&Yaml>) -> Option<CaptchaSpec> {
    let map = value?.as_mapping()?;
    Some(CaptchaSpec {
        kind: yaml_string(map_get(map, "type")).unwrap_or_else(|| "image".to_owned()),
        selector: yaml_string(map_get(map, "selector")),
        input: yaml_string(map_get(map, "input")),
    })
}

fn parse_login_cookies(value: Option<&Yaml>) -> Vec<String> {
    match value {
        Some(Yaml::Sequence(items)) => items.iter().map(value_to_string).collect(),
        Some(Yaml::String(cookie)) => vec![cookie.clone()],
        _ => Vec::new(),
    }
}

fn parse_login_headers(value: Option<&Yaml>) -> BTreeMap<String, Vec<String>> {
    let Some(Yaml::Mapping(map)) = value else {
        return BTreeMap::new();
    };
    map.iter()
        .map(|(name, values)| {
            let values = match values {
                Yaml::Sequence(items) => items.iter().map(value_to_string).collect(),
                other => vec![value_to_string(other)],
            };
            (value_to_string(name), values)
        })
        .collect()
}

/// `CardigannParser.parse_login_config/1`: `Ok(None)` for a public definition.
pub(crate) fn parse_login(map: &serde_yaml::Mapping) -> Result<Option<LoginSpec>, String> {
    match map_get(map, "login") {
        None | Some(Yaml::Null) => Ok(None),
        Some(Yaml::Mapping(login)) => {
            let method = yaml_string(map_get(login, "method"))
                .ok_or_else(|| "missing_login_method".to_owned())?;
            Ok(Some(LoginSpec {
                method,
                path: yaml_string(map_get(login, "path")),
                submitpath: yaml_string(map_get(login, "submitpath")),
                form: yaml_string(map_get(login, "form")).unwrap_or_else(|| "form".to_owned()),
                selectors: yaml_bool(map_get(login, "selectors"), false),
                inputs: parse_login_inputs(map_get(login, "inputs")),
                selectorinputs: parse_selector_inputs(map_get(login, "selectorinputs")),
                getselectorinputs: parse_selector_inputs(map_get(login, "getselectorinputs")),
                errors: parse_error_selectors(map_get(login, "error")),
                test: parse_login_test(map_get(login, "test")),
                cookies: parse_login_cookies(map_get(login, "cookies")),
                captcha: parse_captcha(map_get(login, "captcha")),
                headers: parse_login_headers(map_get(login, "headers")),
            }))
        }
        Some(_) => Err("invalid_login_config".to_owned()),
    }
}

/// The login strategy a definition declares (`login.method`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMethod {
    None,
    Cookie,
    Get,
    Post,
    Form,
}

impl LoginMethod {
    fn parse(method: &str) -> Option<Self> {
        match method {
            "cookie" => Some(Self::Cookie),
            "get" => Some(Self::Get),
            "post" => Some(Self::Post),
            "form" => Some(Self::Form),
            _ => None,
        }
    }
}

/// An established login: the cookies to send with searches
/// (`Login.Session`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoginSession {
    pub cookies: Vec<String>,
    pub method: Option<LoginMethod>,
}

impl LoginSession {
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    fn new(cookies: Vec<String>, method: LoginMethod) -> Self {
        Self {
            cookies,
            method: Some(method),
        }
    }
}

/// What `begin` produced: a session, or a form login waiting for a person.
#[derive(Debug, Clone)]
pub enum LoginBegin {
    Session(LoginSession),
    NeedsInput(Box<LoginChallenge>),
}

/// A form login paused for a person: an image captcha or a one-time 2FA code
/// (`Login.Challenge`). Hand it to [`complete`] with their answers.
#[derive(Debug, Clone)]
pub struct LoginChallenge {
    pub definition_id: String,
    pub fields: Vec<String>,
    pub image: Option<Vec<u8>>,
    pub image_type: Option<String>,
    pending: PendingForm,
}

#[derive(Debug, Clone)]
struct PendingForm {
    parsed: ParsedDefinition,
    config: Value,
    base: String,
    document: String,
    http: LoginHttp,
    scraped: BTreeMap<String, String>,
    submit_url: String,
    twofa_key: Option<String>,
}

/// Authenticate against a definition (`Login.begin/2`).
pub async fn begin(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    active_link: Option<&str>,
) -> Result<LoginBegin, IndexerError> {
    let Some(login) = parsed.login.as_ref() else {
        return Ok(LoginBegin::Session(LoginSession::none()));
    };
    let base = base_url(parsed, config, active_link)?;
    let Some(method) = LoginMethod::parse(&login.method) else {
        return Err(IndexerError::InvalidConfig(format!(
            "Login method \"{}\" is not supported",
            login.method
        )));
    };
    match method {
        LoginMethod::Cookie => cookie_session(config),
        LoginMethod::Get | LoginMethod::Post => {
            simple_login(net, parsed, config, &base, method).await
        }
        LoginMethod::Form => form_begin(net, parsed, config, &base).await,
        LoginMethod::None => Ok(LoginBegin::Session(LoginSession::none())),
    }
}

/// Finish a form login a person answered (`Login.complete/2`).
pub async fn complete(
    net: &Client,
    challenge: &LoginChallenge,
    answers: &BTreeMap<String, String>,
) -> Result<LoginSession, IndexerError> {
    submit(net, challenge.pending.clone(), answers).await
}

/// The login's base URL: the active link when it is one of the definition's
/// own origins, else the first current link (`Login.Inputs.base_url/2`).
fn base_url(
    parsed: &ParsedDefinition,
    config: &Value,
    active_link: Option<&str>,
) -> Result<String, IndexerError> {
    let origins = trusted_origins(parsed, config);
    if let Some(active) = active_link.map(str::trim).filter(|link| !link.is_empty()) {
        let trimmed = active.trim_end_matches('/');
        if allows(&origins, trimmed) {
            return Ok(trimmed.to_owned());
        }
    }
    parsed
        .current_links()
        .into_iter()
        .next()
        .ok_or_else(|| IndexerError::InvalidConfig("No site link configured".to_owned()))
}

fn login_context(parsed: &ParsedDefinition, config: &Value) -> TemplateContext {
    build_context(parsed, "", config, None, None, None, None, None, &[], None)
}

fn render_login(template: Option<&str>, context: &TemplateContext) -> Result<String, IndexerError> {
    let Some(template) = template else {
        return Ok(String::new());
    };
    try_render(template, context)
        .ok_or_else(|| IndexerError::InvalidConfig("Could not render login template".to_owned()))
}

fn render_login_inputs(
    inputs: &BTreeMap<String, String>,
    context: &TemplateContext,
) -> Result<BTreeMap<String, String>, IndexerError> {
    let mut rendered = BTreeMap::new();
    for (key, template) in inputs {
        rendered.insert(
            key.clone(),
            try_render(template, context).ok_or_else(|| {
                IndexerError::InvalidConfig("Could not render login template".to_owned())
            })?,
        );
    }
    Ok(rendered)
}

fn login_headers(parsed: &ParsedDefinition, config: &Value) -> Vec<(String, String)> {
    let login_headers = parsed
        .login
        .as_ref()
        .map(|login| &login.headers)
        .filter(|headers| !headers.is_empty());
    let source = login_headers.unwrap_or(&parsed.search.headers);
    let context = login_context(parsed, config);
    let mut out = Vec::new();
    for (name, values) in source {
        for value in values {
            if let Some(rendered) = try_render(value, &context) {
                out.push((name.clone(), rendered));
            }
        }
    }
    out
}

/// `Login.Simple.run(:cookie, _)`: the operator pasted a Cookie header.
fn cookie_session(config: &Value) -> Result<LoginBegin, IndexerError> {
    match config.get("cookie").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => {
            let jar = put_cookies(&BTreeMap::new(), &[value.to_owned()]);
            Ok(LoginBegin::Session(LoginSession::new(
                jar_cookies(&jar),
                LoginMethod::Cookie,
            )))
        }
        _ => Err(IndexerError::AuthenticationFailed(
            "Paste the Cookie header from a logged-in browser into this indexer's cookie setting"
                .to_owned(),
        )),
    }
}

/// `Login.Simple.run/2` for the `get` and `post` login methods.
async fn simple_login(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    base: &str,
    method: LoginMethod,
) -> Result<LoginBegin, IndexerError> {
    let Some(login) = parsed.login.as_ref() else {
        return Ok(LoginBegin::Session(LoginSession::none()));
    };
    let context = login_context(parsed, config);
    let path = render_login(login.path.as_deref(), &context)?;
    let params = render_login_inputs(&login.inputs, &context)?;
    let mut http = LoginHttp::new(parsed, config);
    let url = resolve(base, &path);
    let (http_method, params) = match method {
        LoginMethod::Get => (Method::Get, LoginParams::Query(&params)),
        _ => (Method::Post, LoginParams::Form(&params)),
    };
    let reply = http.request(net, http_method, &url, params).await?;
    verify(net, parsed, &reply, &mut http, base).await?;
    Ok(LoginBegin::Session(LoginSession::new(
        http.cookies(),
        method,
    )))
}

// ---- Form login (Login.Form) ----

async fn form_begin(
    net: &Client,
    parsed: &ParsedDefinition,
    config: &Value,
    base: &str,
) -> Result<LoginBegin, IndexerError> {
    let Some(login) = parsed.login.as_ref() else {
        return Ok(LoginBegin::Session(LoginSession::none()));
    };
    let context = login_context(parsed, config);
    let path = render_login(login.path.as_deref(), &context)?;
    let submitpath = render_login(login.submitpath.as_deref(), &context)?;
    let login_url = resolve(base, &path);
    let mut http = LoginHttp::new(parsed, config);
    let landing = http
        .request(net, Method::Get, &login_url, LoginParams::None)
        .await?;
    let document = landing.text(&parsed.encoding);
    // The parsed page never crosses a request: a scraper tree is not `Send`.
    let (scraped, submit_url, captcha_src) = {
        let doc = HtmlDocument::parse(&document, &login_form_selectors(login));
        let form = find_form(&doc, &login.form, &login_url, &parsed.id)?;
        let scraped =
            apply_selector_inputs(scrape(&doc, &form), &login.selectorinputs, &doc, &context)?;
        let query =
            apply_selector_inputs(BTreeMap::new(), &login.getselectorinputs, &doc, &context)?;
        let submit_url = submit_url(&submitpath, &form, &login_url, &query);
        let captcha_src = captcha_url(login.captcha.as_ref(), &doc, &login_url)?;
        (scraped, submit_url, captcha_src)
    };
    let image = match captcha_src {
        Some(src) => {
            let reply = http
                .request(net, Method::Get, &src, LoginParams::None)
                .await?;
            let content_type = reply
                .header("content-type")
                .map(|value| value.split(';').next().unwrap_or(value).trim().to_owned())
                .unwrap_or_else(|| "application/octet-stream".to_owned());
            Some((reply.body, content_type))
        }
        None => None,
    };
    let twofa_key = login.twofa_key();
    let pending = PendingForm {
        parsed: parsed.clone(),
        config: config.clone(),
        base: base.to_owned(),
        document,
        http,
        scraped,
        submit_url,
        twofa_key: twofa_key.clone(),
    };
    let mut fields = Vec::new();
    if image.is_some() {
        fields.push("captcha".to_owned());
    }
    if let Some(key) = twofa_key {
        fields.push(key);
    }
    if fields.is_empty() {
        let session = submit(net, pending, &BTreeMap::new()).await?;
        return Ok(LoginBegin::Session(session));
    }
    let (image, image_type) = match image {
        Some((body, content_type)) => (Some(body), Some(content_type)),
        None => (None, None),
    };
    Ok(LoginBegin::NeedsInput(Box::new(LoginChallenge {
        definition_id: parsed.id.clone(),
        fields,
        image,
        image_type,
        pending,
    })))
}

async fn submit(
    net: &Client,
    pending: PendingForm,
    answers: &BTreeMap<String, String>,
) -> Result<LoginSession, IndexerError> {
    let Some(login) = pending.parsed.login.as_ref() else {
        return Ok(LoginSession::none());
    };
    let config = match pending.twofa_key.as_deref() {
        Some(key) => {
            let mut config = pending.config.clone();
            let code = answers.get("2facode").cloned().unwrap_or_default();
            if let Some(object) = config.as_object_mut() {
                object.insert(key.to_owned(), Value::String(code));
            }
            config
        }
        None => pending.config.clone(),
    };
    let context = login_context(&pending.parsed, &config);
    let rendered = render_login_inputs(&login.inputs, &context)?;
    // The form's field names come off the landing page; the parsed page never
    // crosses the submit request, since a scraper tree is not `Send`.
    let pairs = {
        let mut selectors: Vec<String> = if login.selectors {
            rendered.keys().cloned().collect()
        } else {
            Vec::new()
        };
        if login.selectors
            && let Some(input) = login
                .captcha
                .as_ref()
                .and_then(|captcha| captcha.input.clone())
        {
            selectors.push(input);
        }
        let doc = HtmlDocument::parse(&pending.document, &selectors);
        let named = if login.selectors {
            let mut named = BTreeMap::new();
            for (selector, value) in rendered {
                named.insert(field_name(&doc, &selector)?, value);
            }
            named
        } else {
            rendered
        };
        let mut pairs = pending.scraped.clone();
        pairs.extend(named);
        if let Some(captcha) = login.captcha.as_ref() {
            let name = match (&captcha.input, login.selectors) {
                (Some(input), true) => field_name(&doc, input)?,
                (Some(input), false) => input.clone(),
                (None, _) => {
                    return Err(IndexerError::AuthenticationFailed(
                        "Login page has no input matching ".to_owned(),
                    ));
                }
            };
            pairs.insert(name, answers.get("captcha").cloned().unwrap_or_default());
        }
        pairs
    };
    let mut http = pending.http.clone();
    let reply = http
        .request(
            net,
            Method::Post,
            &pending.submit_url,
            LoginParams::Form(&pairs),
        )
        .await?;
    verify(net, &pending.parsed, &reply, &mut http, &pending.base).await?;
    Ok(LoginSession::new(http.cookies(), LoginMethod::Form))
}

fn attr(element: &ElementRef<'_>, name: &str) -> Option<String> {
    element.value().attr(name).map(str::to_owned)
}

fn login_form_selectors(login: &LoginSpec) -> Vec<String> {
    let mut selectors = vec![login.form.clone(), "input".to_owned()];
    selectors.extend(
        login
            .selectorinputs
            .values()
            .map(|block| block.selector.clone()),
    );
    selectors.extend(
        login
            .getselectorinputs
            .values()
            .map(|block| block.selector.clone()),
    );
    if let Some(selector) = login
        .captcha
        .as_ref()
        .and_then(|captcha| captcha.selector.clone())
    {
        selectors.push(selector);
    }
    selectors
}

fn find_form<'a>(
    doc: &'a HtmlDocument,
    selector: &str,
    url: &str,
    definition_id: &str,
) -> Result<ElementRef<'a>, IndexerError> {
    doc.find(None, selector)
        .map_err(|error| {
            IndexerError::InvalidConfig(format!(
                "Invalid selector in the {definition_id} login definition: {error}"
            ))
        })?
        .into_iter()
        .next()
        .ok_or_else(|| {
            IndexerError::AuthenticationFailed(format!(
                "No login form found on {url} using {selector}"
            ))
        })
}

fn scrape(doc: &HtmlDocument, form: &ElementRef<'_>) -> BTreeMap<String, String> {
    let mut scraped = BTreeMap::new();
    let Ok(inputs) = doc.find(Some(*form), "input") else {
        return scraped;
    };
    for input in inputs {
        let Some(name) = attr(&input, "name") else {
            continue;
        };
        if attr(&input, "disabled").is_some() {
            continue;
        }
        let kind = attr(&input, "type")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if (kind == "checkbox" || kind == "radio") && attr(&input, "checked").is_none() {
            continue;
        }
        scraped.insert(name, attr(&input, "value").unwrap_or_default());
    }
    scraped
}

fn apply_selector_inputs(
    mut acc: BTreeMap<String, String>,
    blocks: &BTreeMap<String, SelectorInput>,
    doc: &HtmlDocument,
    context: &TemplateContext,
) -> Result<BTreeMap<String, String>, IndexerError> {
    for (name, block) in blocks {
        match extract(doc, block, context) {
            Some(value) => {
                acc.insert(name.clone(), value);
            }
            None if block.optional => {}
            None => {
                return Err(IndexerError::AuthenticationFailed(format!(
                    "Login page has no {} for {name}",
                    block.selector
                )));
            }
        }
    }
    Ok(acc)
}

fn extract(doc: &HtmlDocument, block: &SelectorInput, context: &TemplateContext) -> Option<String> {
    let element = doc.find(None, &block.selector).ok()?.into_iter().next()?;
    let raw = match block.attribute.as_deref() {
        Some(attribute) => element.value().attr(attribute).unwrap_or("").to_owned(),
        None => element.text().collect::<String>().trim().to_owned(),
    };
    Some(apply_filters(raw, &block.filters, context))
}

fn field_name(doc: &HtmlDocument, selector: &str) -> Result<String, IndexerError> {
    let failed = || {
        IndexerError::AuthenticationFailed(format!("Login page has no input matching {selector}"))
    };
    doc.find(None, selector)
        .map_err(|_| failed())?
        .into_iter()
        .next()
        .and_then(|element| attr(&element, "name"))
        .ok_or_else(failed)
}

/// `Login.Form.maybe_captcha/4`: where the captcha image lives, or `None` when
/// the page shows none.
fn captcha_url(
    captcha: Option<&CaptchaSpec>,
    doc: &HtmlDocument,
    login_url: &str,
) -> Result<Option<String>, IndexerError> {
    let Some(captcha) = captcha else {
        return Ok(None);
    };
    if captcha.kind != "image" {
        return Err(IndexerError::InvalidConfig(format!(
            "Captcha type \"{}\" is not supported",
            captcha.kind
        )));
    }
    let Some(selector) = captcha.selector.as_deref() else {
        return Ok(None);
    };
    let Ok(found) = doc.find(None, selector) else {
        return Ok(None);
    };
    let Some(element) = found.into_iter().next() else {
        // Prowlarr carries on: some trackers show the captcha only after a
        // failed attempt.
        return Ok(None);
    };
    Ok(Some(resolve_page(
        login_url,
        &attr(&element, "src").unwrap_or_default(),
    )))
}

/// `Login.Form.submit_url/4`: the rendered `submitpath`, else the form's own
/// action, with `getselectorinputs` appended as a query string.
fn submit_url(
    submitpath: &str,
    form: &ElementRef<'_>,
    login_url: &str,
    query: &BTreeMap<String, String>,
) -> String {
    let path = if submitpath.is_empty() {
        attr(form, "action").unwrap_or_default()
    } else {
        submitpath.to_owned()
    };
    let url = resolve_page(login_url, &path);
    if query.is_empty() {
        return url;
    }
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in query {
        serializer.append_pair(key, value);
    }
    let separator = if url.contains('?') { '&' } else { '?' };
    format!("{url}{separator}{}", serializer.finish())
}

// ---- Verification (Login.Verify) ----

/// Applies a definition's `login.error` and `login.test` blocks to a login
/// response (`Login.Verify.check/4`).
async fn verify(
    net: &Client,
    parsed: &ParsedDefinition,
    reply: &Reply,
    http: &mut LoginHttp,
    base: &str,
) -> Result<(), IndexerError> {
    if reply.status == 401 {
        return Err(IndexerError::AuthenticationFailed(
            "The tracker rejected the login (HTTP 401)".to_owned(),
        ));
    }
    check_errors(parsed, reply)?;
    check_test(net, parsed, http, base).await
}

fn check_errors(parsed: &ParsedDefinition, reply: &Reply) -> Result<(), IndexerError> {
    let Some(login) = parsed.login.as_ref() else {
        return Ok(());
    };
    if login.errors.is_empty() {
        return Ok(());
    }
    let mut selectors = Vec::new();
    for error in &login.errors {
        if error.selector.trim().is_empty() {
            continue;
        }
        selectors.push(error.selector.clone());
        if let Some(message) = error
            .message
            .as_deref()
            .filter(|selector| !selector.is_empty())
        {
            selectors.push(message.to_owned());
        }
    }
    let doc = HtmlDocument::parse(&reply.text(&parsed.encoding), &selectors);
    for error in &login.errors {
        if error.selector.trim().is_empty() {
            continue;
        }
        let Ok(found) = doc.find(None, &error.selector) else {
            // A selector the parser rejects says nothing about the page, so it
            // is not a login failure.
            tracing::warn!(
                definition = %parsed.id,
                selector = %error.selector,
                "Cardigann login error selector ignored"
            );
            continue;
        };
        let Some(found) = found.into_iter().next() else {
            continue;
        };
        let message = error
            .message
            .as_deref()
            .filter(|selector| !selector.is_empty())
            .and_then(|selector| {
                doc.find(None, selector)
                    .ok()?
                    .into_iter()
                    .next()
                    .map(|element| element.text().collect::<String>())
            })
            .unwrap_or_else(|| found.text().collect::<String>());
        return Err(IndexerError::AuthenticationFailed(format!(
            "Login failed: {}",
            message.trim()
        )));
    }
    Ok(())
}

async fn check_test(
    net: &Client,
    parsed: &ParsedDefinition,
    http: &mut LoginHttp,
    base: &str,
) -> Result<(), IndexerError> {
    let Some(test) = parsed.login.as_ref().and_then(|login| login.test.as_ref()) else {
        return Ok(());
    };
    let Some(selector) = test
        .selector
        .as_deref()
        .filter(|selector| !selector.trim().is_empty())
    else {
        return Ok(());
    };
    let url = resolve(base, test.path.as_deref().unwrap_or("/"));
    let reply = http
        .request(net, Method::Get, &url, LoginParams::None)
        .await?;
    match selector_matches(&reply.text(&parsed.encoding), selector) {
        Ok(true) => Ok(()),
        Ok(false) => Err(IndexerError::AuthenticationFailed(
            "Logged in, but the tracker does not show a logged-in page".to_owned(),
        )),
        Err(error) => Err(IndexerError::AuthenticationFailed(format!(
            "Invalid login test selector in the {} definition: {error}",
            parsed.id
        ))),
    }
}

/// Whether `body` matches `selector`; an invalid selector is an error.
pub(crate) fn selector_matches(body: &str, selector: &str) -> Result<bool, String> {
    let doc = HtmlDocument::parse(body, &[selector.to_owned()]);
    Ok(!doc.find(None, selector)?.is_empty())
}

// ---- Logged-out detection (Cardigann.LoggedOut) ----

/// `LoggedOut.check/3` for a search that answered: a page without the login
/// test's selector is the tracker's logged-out view.
pub(crate) fn logged_out_reply(
    parsed: &ParsedDefinition,
    headers: &[(String, String)],
    body: &str,
    session_sent: bool,
) -> bool {
    if !session_sent {
        return false;
    }
    let Some(login) = parsed.login.as_ref() else {
        return false;
    };
    let Some(selector) = login
        .test
        .as_ref()
        .and_then(|test| test.selector.as_deref())
        .filter(|selector| !selector.trim().is_empty())
    else {
        return false;
    };
    if data_paths(parsed) || !html_response(headers) {
        return false;
    }
    match selector_matches(body, selector) {
        Ok(found) => !found,
        Err(error) => {
            tracing::warn!(
                definition = %parsed.id,
                selector = %selector,
                %error,
                "Cardigann login test selector is invalid, so the session is not treated as logged out"
            );
            false
        }
    }
}

/// `LoggedOut.check/3` for a search that failed: a cookie-bearing request the
/// tracker answered with a redirect or an authentication failure.
pub(crate) fn logged_out_error(error: &IndexerError, has_login: bool, session_sent: bool) -> bool {
    if !has_login || !session_sent {
        return false;
    }
    match error {
        IndexerError::SearchFailed { message, .. } => message.starts_with("Redirected (HTTP 3"),
        IndexerError::ConnectionFailed(message) => message == "Authentication failed",
        _ => false,
    }
}

fn data_paths(parsed: &ParsedDefinition) -> bool {
    !parsed.search.paths.is_empty()
        && parsed
            .search
            .paths
            .iter()
            .all(|path| matches!(path.response_type.as_deref(), Some("json" | "xml")))
}

fn html_response(headers: &[(String, String)]) -> bool {
    match headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
    {
        Some((_, value)) => value.to_ascii_lowercase().contains("html"),
        None => true,
    }
}

// ---- Login HTTP (Login.Http) ----

struct Reply {
    status: u16,
    body: Vec<u8>,
    headers: Vec<(String, String)>,
}

impl Reply {
    fn text(&self, encoding: &str) -> String {
        charset::decode(&self.body, encoding)
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

enum LoginParams<'a> {
    None,
    Query(&'a BTreeMap<String, String>),
    Form(&'a BTreeMap<String, String>),
}

/// The cookie jar, headers and trusted origins of one login.
#[derive(Debug, Clone)]
struct LoginHttp {
    jar: BTreeMap<String, String>,
    headers: Vec<(String, String)>,
    origins: HashSet<String>,
}

impl LoginHttp {
    fn new(parsed: &ParsedDefinition, config: &Value) -> Self {
        let seed = parsed
            .login
            .as_ref()
            .map(|login| login.cookies.as_slice())
            .unwrap_or(&[]);
        Self {
            jar: put_cookies(&BTreeMap::new(), seed),
            headers: login_headers(parsed, config),
            origins: trusted_origins(parsed, config),
        }
    }

    fn cookies(&self) -> Vec<String> {
        jar_cookies(&self.jar)
    }

    /// Follows redirects one hop at a time, re-checking every hop before
    /// anything is sent (`Login.Http.request/4`).
    async fn request(
        &mut self,
        net: &Client,
        method: Method,
        url: &str,
        params: LoginParams<'_>,
    ) -> Result<Reply, IndexerError> {
        let mut method = method;
        let mut url = url.to_owned();
        let mut params = params;
        let mut hops_left = MAX_LOGIN_HOPS;
        loop {
            if hops_left == 0 {
                return Err(IndexerError::ConnectionFailed(format!(
                    "Too many redirects during login at {url}"
                )));
            }
            if cleartext(&url) {
                return Err(IndexerError::ConnectionFailed(format!(
                    "Refusing to send credentials to {url} over an unencrypted connection. \
                     Configure an https link for this indexer."
                )));
            }
            if !allows(&self.origins, &url) {
                return Err(IndexerError::ConnectionFailed(format!(
                    "Login redirected to {url}, which is not one of this indexer's hosts"
                )));
            }
            let reply = self.send(net, method, &url, &params).await?;
            let set_cookies: Vec<String> = reply
                .headers
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
                .map(|(_, value)| value.clone())
                .collect();
            self.jar = put_cookies(&self.jar, &set_cookies);
            if (300..400).contains(&reply.status)
                && let Some(location) = reply.header("location")
            {
                // A redirect after a POST becomes a GET, as browsers do.
                url = resolve_page(&url, location);
                method = Method::Get;
                params = LoginParams::None;
                hops_left -= 1;
                continue;
            }
            return Ok(reply);
        }
    }

    async fn send(
        &self,
        net: &Client,
        method: Method,
        url: &str,
        params: &LoginParams<'_>,
    ) -> Result<Reply, IndexerError> {
        let mut request = RawRequest::method(method, url.to_owned(), LOGIN_TIMEOUT).no_redirects();
        let mut form_body = None;
        match params {
            LoginParams::None => {}
            LoginParams::Query(pairs) => {
                for (key, value) in *pairs {
                    request = request.query(key.clone(), value.clone());
                }
            }
            LoginParams::Form(pairs) => {
                let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                for (key, value) in *pairs {
                    serializer.append_pair(key, value);
                }
                form_body = Some(serializer.finish());
            }
        }
        if let Some(body) = form_body
            && method == Method::Post
        {
            request =
                request.raw_body(body.into_bytes(), Some("application/x-www-form-urlencoded"));
        }
        for (name, value) in &self.headers {
            request = request.header(name.clone(), value.clone());
        }
        if let Some(cookie) = cookie_header(&self.jar) {
            request = request.header("Cookie", cookie);
        }
        match net.raw(request).await {
            Ok(reply) => Ok(Reply {
                status: reply.status,
                body: reply.body,
                headers: reply.headers,
            }),
            Err(error) => Err(IndexerError::ConnectionFailed(format!(
                "Login request failed: {error}"
            ))),
        }
    }
}

fn jar_cookies(jar: &BTreeMap<String, String>) -> Vec<String> {
    jar.iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}

fn cookie_header(jar: &BTreeMap<String, String>) -> Option<String> {
    if jar.is_empty() {
        return None;
    }
    Some(
        jar.iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// Cookie attributes, never a cookie's name (`Login.Http.@attributes`).
const COOKIE_ATTRIBUTES: [&str; 10] = [
    "path",
    "domain",
    "expires",
    "max-age",
    "secure",
    "httponly",
    "samesite",
    "priority",
    "partitioned",
    "version",
];

/// Folds cookie strings into a jar of `name => value` (`Login.Http.put_cookies/2`).
pub(crate) fn put_cookies(
    jar: &BTreeMap<String, String>,
    cookie_strings: &[String],
) -> BTreeMap<String, String> {
    let mut out = jar.clone();
    for raw in cookie_strings {
        for segment in raw.split(';') {
            let Some((name, value)) = segment.trim().split_once('=') else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() || COOKIE_ATTRIBUTES.contains(&name.to_ascii_lowercase().as_str()) {
                continue;
            }
            out.insert(name.to_owned(), value.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_cookies_keeps_pairs_and_drops_attributes() {
        let jar = put_cookies(
            &BTreeMap::new(),
            &["uid=7; Path=/; HttpOnly".to_owned(), "pass=abc".to_owned()],
        );
        assert_eq!(
            jar.into_iter().collect::<Vec<_>>(),
            vec![
                ("pass".to_owned(), "abc".to_owned()),
                ("uid".to_owned(), "7".to_owned())
            ]
        );
    }

    #[test]
    fn parse_login_reads_the_login_block() {
        let yaml = r##"
id: private
name: Private
description: d
language: en-US
type: private
encoding: UTF-8
links:
  - https://example.test/
login:
  method: form
  path: login
  submitpath: login/do
  selectors: true
  cookies: ["seed=1"]
  inputs:
    username: "{{ .Config.username }}"
    twofactor: "{{ .Config.2facode }}"
  selectorinputs:
    csrf:
      selector: input[name=token]
      attribute: value
  error:
    - selector: div.error
      message:
        selector: span.msg
  test:
    path: /
    selector: a[href="/logout"]
  captcha:
    type: image
    selector: img.captcha
    input: "#captcha"
caps:
  categorymappings: []
search:
  path: search
  rows:
    selector: tr
  fields:
    title:
      selector: a
"##;
        let parsed = super::super::parse_definition(yaml).unwrap();
        let login = parsed.login.expect("login block");
        assert_eq!(login.method, "form");
        assert_eq!(login.path.as_deref(), Some("login"));
        assert_eq!(login.submitpath.as_deref(), Some("login/do"));
        assert!(login.selectors);
        assert_eq!(login.cookies, vec!["seed=1".to_owned()]);
        assert_eq!(
            login.selectorinputs["csrf"].attribute.as_deref(),
            Some("value")
        );
        assert_eq!(login.errors.len(), 1);
        assert_eq!(login.errors[0].selector, "div.error");
        assert_eq!(login.errors[0].message.as_deref(), Some("span.msg"));
        assert_eq!(
            login.test.as_ref().and_then(|t| t.selector.as_deref()),
            Some("a[href=\"/logout\"]")
        );
        assert!(login.needs_person());
    }

    #[test]
    fn parse_login_requires_a_method() {
        let yaml = r"
id: private
name: Private
description: d
language: en-US
type: private
encoding: UTF-8
links:
  - https://example.test/
login:
  path: login
caps:
  categorymappings: []
search:
  path: search
  rows:
    selector: tr
  fields:
    title:
      selector: a
";
        let error = super::super::parse_definition(yaml).unwrap_err();
        assert_eq!(error.to_string(), "missing_login_method");
    }
}
