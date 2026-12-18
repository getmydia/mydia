//! A compact Go text/template subset used by Cardigann definitions
//! (`Mydia.Indexers.CardigannTemplate`).
//!
//! SIMPLIFIED(cardigann): supports variables, `if`/`else`/`end`, the common
//! pipeline-free function calls (`or`, `and`, `not`, `eq`/`ne`/`lt`/`le`/
//! `gt`/`ge`, `re_replace`, `replace`, `join`, `len`, `index`, `print`,
//! `printf`, `urlencode`, `tolower`, `toupper`, `trim`) and nested
//! parenthesized expressions. `range`/`with`, arithmetic, variable assignment
//! and full Go pipelines are not implemented; Elixir's parser supports them.

use std::collections::BTreeMap;

use chrono::Datelike;
use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub struct TemplateContext {
    pub keywords: String,
    pub config: BTreeMap<String, Value>,
    pub query: BTreeMap<String, String>,
    pub categories: Vec<i32>,
    pub result: BTreeMap<String, String>,
    /// `.DownloadUri` parts (`AbsoluteUri`, `AbsolutePath`, ...) for a
    /// Cardigann `download:` block's `before` request.
    pub download_uri: BTreeMap<String, String>,
}

impl TemplateContext {
    #[must_use]
    pub fn with_result(&self) -> Self {
        self.clone()
    }
}

fn field_value(path: &str, ctx: &TemplateContext) -> String {
    let path = path.trim();
    if path == "." {
        return ctx.result.values().cloned().collect::<Vec<_>>().join(" ");
    }
    let lower = path.to_ascii_lowercase();
    match lower.as_str() {
        ".true" => return "true".to_owned(),
        ".false" => return "false".to_owned(),
        _ => {}
    }
    if let Some(rest) = path
        .strip_prefix(".Config.")
        .or_else(|| path.strip_prefix(".config."))
    {
        return ctx.config.get(rest).map(json_to_string).unwrap_or_default();
    }
    if let Some(rest) = path
        .strip_prefix(".Result.")
        .or_else(|| path.strip_prefix(".result."))
    {
        return ctx.result.get(rest).cloned().unwrap_or_default();
    }
    if let Some(rest) = path
        .strip_prefix(".Query.")
        .or_else(|| path.strip_prefix(".query."))
    {
        return query_value(rest, ctx);
    }
    if let Some(rest) = path
        .strip_prefix(".DownloadUri.")
        .or_else(|| path.strip_prefix(".downloaduri."))
    {
        return ctx.download_uri.get(rest).cloned().unwrap_or_default();
    }
    match lower.as_str() {
        ".keywords" => return ctx.keywords.clone(),
        ".categories" => {
            return ctx
                .categories
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
        }
        _ => {}
    }
    if let Some(rest) = path
        .strip_prefix(".Today.")
        .or_else(|| path.strip_prefix(".today."))
    {
        let now = chrono::Utc::now();
        return match rest.to_ascii_lowercase().as_str() {
            "year" => now.year().to_string(),
            "month" => format!("{:02}", now.month()),
            "day" => format!("{:02}", now.day()),
            _ => String::new(),
        };
    }
    String::new()
}

/// `CardigannTemplate.get_query_value/2`: maps a `.Query.<Name>` segment to its
/// context value, including Prowlarr's id aliases (`IMDB`, `IMDBIDShort`,
/// `TMDB`, `TMDBID`, `TVDB`, `TVDBID`).
fn query_value(key: &str, ctx: &TemplateContext) -> String {
    let lower = key.to_ascii_lowercase();
    let get = |names: &[&str]| -> String {
        names
            .iter()
            .find_map(|name| ctx.query.get(*name))
            .cloned()
            .unwrap_or_default()
    };
    match lower.as_str() {
        "series" | "keywords" => ctx.keywords.clone(),
        "season" => get(&["season"]),
        "ep" | "episode" => get(&["episode", "ep"]),
        "imdb" | "imdbid" | "imdb_id" => get(&["imdb_id", "imdbid"]),
        "imdbidshort" => get(&["imdb_id", "imdbid"]).replace("tt", ""),
        "tmdb" | "tmdbid" | "tmdb_id" => get(&["tmdb_id", "tmdbid"]),
        "tvdb" | "tvdbid" | "tvdb_id" => get(&["tvdb_id", "tvdbid"]),
        other => get(&[other]),
    }
}

pub fn json_to_string(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(json_to_string)
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(map) => Value::Object(map.clone()).to_string(),
    }
}

fn truthy(value: &str) -> bool {
    !value.is_empty() && value != "false" && value != "0" && value != "<no value>"
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    LParen,
    RParen,
    Quoted(String),
    Word(String),
}

fn tokenize(expr: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                tokens.push(Token::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Token::RParen);
                i += 1;
            }
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut value = String::new();
                while i < chars.len() {
                    let ch = chars[i];
                    if ch == '\\' && i + 1 < chars.len() {
                        let next = chars[i + 1];
                        match next {
                            'n' => value.push('\n'),
                            't' => value.push('\t'),
                            'r' => value.push('\r'),
                            other => value.push(other),
                        }
                        i += 2;
                        continue;
                    }
                    if ch == quote {
                        i += 1;
                        break;
                    }
                    value.push(ch);
                    i += 1;
                }
                tokens.push(Token::Quoted(value));
            }
            _ => {
                let mut word = String::new();
                while i < chars.len() {
                    let ch = chars[i];
                    if ch.is_whitespace() || ch == '(' || ch == ')' {
                        break;
                    }
                    if ch == '"' || ch == '\'' {
                        break;
                    }
                    word.push(ch);
                    i += 1;
                }
                if word.is_empty() {
                    i += 1;
                } else {
                    tokens.push(Token::Word(word));
                }
            }
        }
    }
    tokens
}

fn eval_expr(expr: &str, ctx: &TemplateContext) -> String {
    let tokens = tokenize(expr);
    if tokens.is_empty() {
        return String::new();
    }
    // Split on top-level pipes: evaluate each stage.
    let mut stages: Vec<Vec<Token>> = vec![Vec::new()];
    let mut depth = 0i32;
    for token in tokens {
        match &token {
            Token::LParen => {
                depth += 1;
                if let Some(stage) = stages.last_mut() {
                    stage.push(token);
                }
            }
            Token::RParen => {
                depth -= 1;
                if let Some(stage) = stages.last_mut() {
                    stage.push(token);
                }
            }
            Token::Word(w) if w == "|" => {
                if depth == 0 {
                    stages.push(Vec::new());
                } else if let Some(stage) = stages.last_mut() {
                    stage.push(token);
                }
            }
            _ => {
                if let Some(stage) = stages.last_mut() {
                    stage.push(token);
                }
            }
        }
    }
    let mut value = String::new();
    for (idx, stage) in stages.iter().enumerate() {
        if stage.is_empty() {
            continue;
        }
        let stage = stage.clone();
        if idx > 0 {
            if let Token::Word(func) = &stage[0] {
                let rest = &stage[1..];
                let mut pos = 0;
                let mut args = parse_values(rest, &mut pos, ctx, false);
                args.insert(0, value.clone());
                value = call_function(func, &args);
                continue;
            }
        }
        let mut pos = 0;
        let args = parse_values(&stage, &mut pos, ctx, false);
        value = args.into_iter().next().unwrap_or_default();
    }
    value
}

/// Parses values/functions until the matching `)` when `stop_at_rparen`.
fn parse_values(
    tokens: &[Token],
    pos: &mut usize,
    ctx: &TemplateContext,
    stop_at_rparen: bool,
) -> Vec<String> {
    let mut values = Vec::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            Token::RParen => {
                *pos += 1;
                if stop_at_rparen {
                    return values;
                }
            }
            Token::LParen => {
                *pos += 1;
                let inner = parse_values(tokens, pos, ctx, true);
                values.push(if inner.len() == 1 {
                    inner[0].clone()
                } else {
                    inner.join(" ")
                });
            }
            Token::Quoted(q) => {
                *pos += 1;
                values.push(q.clone());
            }
            Token::Word(word) => {
                *pos += 1;
                if is_function(word) {
                    let args = parse_values(tokens, pos, ctx, stop_at_rparen);
                    values.push(call_function(word, &args));
                    return values;
                }
                values.push(eval_word(word, ctx));
            }
        }
    }
    values
}

fn eval_word(word: &str, ctx: &TemplateContext) -> String {
    if word.starts_with('.') {
        field_value(word, ctx)
    } else {
        match word {
            "true" | "True" => "true".to_owned(),
            "false" | "False" => "false".to_owned(),
            _ => word.to_owned(),
        }
    }
}

fn is_function(word: &str) -> bool {
    matches!(
        word,
        "or" | "and"
            | "not"
            | "eq"
            | "ne"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "re_replace"
            | "replace"
            | "join"
            | "len"
            | "index"
            | "print"
            | "printf"
            | "urlencode"
            | "urldecode"
            | "tolower"
            | "toupper"
            | "trim"
            | "contains"
    )
}

fn call_function(name: &str, args: &[String]) -> String {
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match name {
        "or" => args.iter().find(|a| truthy(a)).cloned().unwrap_or_default(),
        "and" => {
            if args.iter().all(|a| truthy(a)) {
                args.last().cloned().unwrap_or_default()
            } else {
                "false".to_owned()
            }
        }
        "not" => (!truthy(arg(0))).to_string(),
        "eq" => (arg(0) == arg(1)).to_string(),
        "ne" => (arg(0) != arg(1)).to_string(),
        "lt" | "le" | "gt" | "ge" => {
            let a = arg(0).parse::<f64>().ok();
            let b = arg(1).parse::<f64>().ok();
            let result = match (a, b) {
                (Some(a), Some(b)) => match name {
                    "lt" => a < b,
                    "le" => a <= b,
                    "gt" => a > b,
                    _ => a >= b,
                },
                _ => match name {
                    "lt" => arg(0) < arg(1),
                    "le" => arg(0) <= arg(1),
                    "gt" => arg(0) > arg(1),
                    _ => arg(0) >= arg(1),
                },
            };
            result.to_string()
        }
        "re_replace" => {
            let value = arg(0);
            let pattern = arg(1);
            let replacement = arg(2);
            match regex::Regex::new(pattern) {
                Ok(re) => re.replace_all(value, replacement).to_string(),
                Err(_) => value.to_owned(),
            }
        }
        "replace" => {
            let value = arg(0);
            let old = arg(1);
            let new = arg(2);
            if old.is_empty() {
                value.to_owned()
            } else {
                value.replace(old, new)
            }
        }
        "join" => arg(0).to_owned(),
        "len" => arg(0).chars().count().to_string(),
        "index" => match arg(1).parse::<usize>() {
            Ok(i) => {
                let items: Vec<&str> = arg(0).split(',').collect();
                items.get(i).copied().unwrap_or("").to_owned()
            }
            Err(_) => arg(0).to_owned(),
        },
        "print" | "printf" => args.join(" "),
        "urlencode" => encode_www_form(arg(0)),
        "urldecode" => urldecode(arg(0)),
        "tolower" => arg(0).to_lowercase(),
        "toupper" => arg(0).to_uppercase(),
        "trim" => arg(0).trim().to_owned(),
        "contains" => arg(0).contains(arg(1)).to_string(),
        _ => String::new(),
    }
}

pub fn encode_www_form(value: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    encoded.replace("%20", "+")
}

pub fn urldecode(value: &str) -> String {
    let mut bytes = Vec::new();
    let src = value.as_bytes();
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < src.len() => {
                let hex = &value[i + 1..i + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    bytes.push(byte);
                    i += 3;
                } else {
                    bytes.push(b'%');
                    i += 1;
                }
            }
            other => {
                bytes.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn evaluate_condition(expr: &str, ctx: &TemplateContext) -> bool {
    let expr = expr.trim();
    let tokens = tokenize(expr);
    if tokens.is_empty() {
        return false;
    }
    let mut pos = 0;
    let values = parse_values(&tokens, &mut pos, ctx, false);
    if let Some(Token::Word(first)) = tokens.first()
        && !is_function(first)
    {
        return values.first().is_some_and(|v| truthy(v));
    }
    values.last().is_some_and(|v| truthy(v))
}

/// Render a template string with `ctx` without URL-encoding interpolated
/// values (`CardigannTemplate.render/3` with `url_encode: false`).
pub fn render(template: &str, ctx: &TemplateContext) -> String {
    render_with(template, ctx, false)
}

/// Render a template string with `URL-encoded` interpolated values
/// (`CardigannTemplate.render/3`'s default for search path templates).
pub fn render_encoded(template: &str, ctx: &TemplateContext) -> String {
    render_with(template, ctx, true)
}

/// Render `template` exactly as `render/2`, or `None` when the template fails
/// to parse (Elixir's `{:error, ...}` branch).
pub fn try_render(template: &str, ctx: &TemplateContext) -> Option<String> {
    validate_template(template).then(|| render(template, ctx))
}

/// Like [`try_render`], with URL-encoded interpolated values.
pub fn try_render_encoded(template: &str, ctx: &TemplateContext) -> Option<String> {
    validate_template(template).then(|| render_encoded(template, ctx))
}

fn render_with(template: &str, ctx: &TemplateContext, url_encode: bool) -> String {
    render_inner(template, ctx, url_encode, 0)
}

/// A small template syntax check: unclosed tags, unbalanced quotes/parens in a
/// tag, or unmatched `if`/`range`/`with`/`end` blocks make a render fail.
fn validate_template(template: &str) -> bool {
    let mut pos = 0;
    let mut depth = 0i32;
    while let Some(open_rel) = template[pos..].find("{{") {
        let open = pos + open_rel;
        let Some(close_rel) = template[open + 2..].find("}}") else {
            return false;
        };
        let close = open + 2 + close_rel;
        let raw_tag = template[open + 2..close].trim();
        let tag = raw_tag.trim_start_matches('-').trim_end_matches('-').trim();
        if tag.is_empty() {
            return false;
        }
        let mut paren_depth = 0i32;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        for ch in tag.chars() {
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => quote = Some(ch),
                '(' => paren_depth += 1,
                ')' => {
                    paren_depth -= 1;
                    if paren_depth < 0 {
                        return false;
                    }
                }
                _ => {}
            }
        }
        if quote.is_some() || paren_depth != 0 {
            return false;
        }
        match tag.split_whitespace().next().unwrap_or("") {
            "if" | "range" | "with" => depth += 1,
            "end" => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => {}
        }
        pos = close + 2;
    }
    depth == 0
}

fn render_inner(template: &str, ctx: &TemplateContext, url_encode: bool, depth: usize) -> String {
    if depth > 32 {
        return String::new();
    }
    let mut out = String::new();
    let mut pos = 0;
    while let Some(open_rel) = template[pos..].find("{{") {
        let open = pos + open_rel;
        out.push_str(&template[pos..open]);
        let Some(close_rel) = template[open + 2..].find("}}") else {
            out.push_str(&template[open..]);
            return out;
        };
        let close = open + 2 + close_rel;
        let raw_tag = template[open + 2..close].trim();
        let trim_left = raw_tag.starts_with('-');
        let trim_right = raw_tag.ends_with('-');
        let tag = raw_tag.trim_start_matches('-').trim_end_matches('-').trim();
        if trim_left {
            while out.ends_with(char::is_whitespace) {
                out.pop();
            }
        }
        let after_tag = close + 2;
        let keyword = tag.split_whitespace().next().unwrap_or("");
        match keyword {
            "if" => {
                let condition = tag.strip_prefix("if").unwrap_or("").trim();
                if let Some(blocks) = find_if_blocks(template, after_tag) {
                    let if_body = &template[after_tag..blocks.if_end];
                    let rendered = if evaluate_condition(condition, ctx) {
                        render_inner(if_body, ctx, url_encode, depth + 1)
                    } else if let Some((else_start, else_end)) = blocks.else_body {
                        render_inner(&template[else_start..else_end], ctx, url_encode, depth + 1)
                    } else {
                        String::new()
                    };
                    if trim_right {
                        out.push_str(rendered.trim_end());
                    } else {
                        out.push_str(&rendered);
                    }
                    pos = blocks.end_pos;
                    continue;
                }
                pos = after_tag;
            }
            "else" | "end" => {
                out.push_str(&template[open..after_tag]);
                pos = after_tag;
            }
            "range" | "with" => {
                // SIMPLIFIED(cardigann): range/with blocks are dropped.
                if let Some(blocks) = find_if_blocks(template, after_tag) {
                    pos = blocks.end_pos;
                } else {
                    pos = after_tag;
                }
            }
            _ => {
                let value = eval_expr(tag, ctx);
                let value = if url_encode {
                    percent_encode_unreserved(&value)
                } else {
                    value
                };
                if trim_right {
                    out.push_str(value.trim_end());
                } else {
                    out.push_str(&value);
                }
                pos = after_tag;
            }
        }
    }
    out.push_str(&template[pos..]);
    out
}

/// `CardigannTemplate.url_encode/1`: percent-encodes bytes outside the URI
/// unreserved set (`A-Z a-z 0-9 - . _ ~`).
pub fn percent_encode_unreserved(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

struct IfBlocks {
    if_end: usize,
    else_body: Option<(usize, usize)>,
    end_pos: usize,
}

/// Finds the matching else/end for an `if` opened before `start`.
fn find_if_blocks(template: &str, start: usize) -> Option<IfBlocks> {
    let mut depth = 1i32;
    let mut else_tag: Option<(usize, usize)> = None;
    let mut pos = start;
    while let Some(open_rel) = template[pos..].find("{{") {
        let open = pos + open_rel;
        let close_rel = template[open + 2..].find("}}")?;
        let close = open + 2 + close_rel;
        let tag = template[open + 2..close]
            .trim()
            .trim_start_matches('-')
            .trim_end_matches('-')
            .trim();
        let keyword = tag.split_whitespace().next().unwrap_or("");
        match keyword {
            "if" | "range" | "with" => depth += 1,
            "else" if depth == 1 && else_tag.is_none() => {
                else_tag = Some((open, close + 2));
            }
            "end" => {
                depth -= 1;
                if depth == 0 {
                    let if_end = else_tag.map_or(open, |(start, _)| start);
                    let else_body = else_tag.map(|(_, after_else)| (after_else, open));
                    return Some(IfBlocks {
                        if_end,
                        else_body,
                        end_pos: close + 2,
                    });
                }
            }
            _ => {}
        }
        pos = close + 2;
    }
    None
}

/// Apply a keyword filter chain to the query (`keywordsfilters`).
pub fn apply_keywords_filters(
    query: &str,
    filters: &[crate::cardigann::FilterSpec],
    ctx: &TemplateContext,
) -> String {
    let mut value = query.to_owned();
    for filter in filters {
        let args: Vec<String> = filter
            .args
            .iter()
            .map(|arg| render(&crate::cardigann::value_to_string(arg), ctx))
            .collect();
        value = crate::cardigann::filters::apply(&filter.name, &args, &value);
    }
    value
}

/// Render a template that only contributes if it contains `{{`.
pub fn render_optional(value: &str, ctx: &TemplateContext) -> String {
    if value.contains("{{") {
        render(value, ctx)
    } else {
        value.to_owned()
    }
}

#[allow(dead_code, reason = "helper retained for tests")]
fn _unused(ctx: &TemplateContext) -> String {
    field_value(".Keywords", ctx)
}
