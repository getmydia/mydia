//! Go text/template subset used by Cardigann definitions
//! (`Mydia.Indexers.CardigannTemplate`).

use std::collections::BTreeMap;

use chrono::Datelike;
use serde_json::Value;

use super::charset;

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
    /// Definition setting defaults for `.Config.<name>` lookups.
    pub settings: BTreeMap<String, Value>,
    /// Extra context values reachable as `.<name>`.
    pub extra: BTreeMap<String, Value>,
}

impl TemplateContext {
    #[must_use]
    pub fn with_result(&self) -> Self {
        self.clone()
    }
}

#[derive(Debug, Clone)]
enum TplValue {
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    List(Vec<TplValue>),
    Map(BTreeMap<String, TplValue>),
}

impl TplValue {
    fn from_json(value: &Value) -> Self {
        match value {
            Value::Null => Self::Nil,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Int(i)
                } else if let Some(u) = n.as_u64() {
                    i64::try_from(u).map_or_else(|_| Self::Float(number_as_f64(n)), Self::Int)
                } else {
                    Self::Float(number_as_f64(n))
                }
            }
            Value::String(s) => Self::String(s.clone()),
            Value::Array(items) => Self::List(items.iter().map(Self::from_json).collect()),
            Value::Object(map) => Self::Map(
                map.iter()
                    .map(|(key, value)| (key.clone(), Self::from_json(value)))
                    .collect(),
            ),
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Nil => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Int(i) => Value::Number((*i).into()),
            Self::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
            Self::String(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().map(Self::to_json).collect()),
            Self::Map(map) => Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), value.to_json()))
                    .collect(),
            ),
        }
    }

    fn plain_string(&self) -> String {
        match self {
            Self::Nil => String::new(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => format_float(*f),
            Self::String(s) => s.clone(),
            Self::List(items) => items
                .iter()
                .map(Self::plain_string)
                .collect::<Vec<_>>()
                .join(","),
            Self::Map(_) => self.to_json().to_string(),
        }
    }
}

fn number_as_f64(number: &serde_json::Number) -> f64 {
    number.as_f64().unwrap_or(0.0)
}

fn format_float(value: f64) -> String {
    format!("{value}")
}

fn truthy(value: &TplValue) -> bool {
    match value {
        TplValue::Nil => false,
        TplValue::Bool(b) => *b,
        TplValue::String(s) => !s.is_empty(),
        TplValue::List(items) => !items.is_empty(),
        TplValue::Int(0) => false,
        TplValue::Float(f) => *f != 0.0,
        TplValue::Int(_) | TplValue::Map(_) => true,
    }
}

fn format_output(value: &TplValue, url_encode: bool, definition_encoding: Option<&str>) -> String {
    match value {
        TplValue::Nil => String::new(),
        TplValue::String(s) if s.is_empty() => String::new(),
        TplValue::String(s) => {
            if url_encode {
                match definition_encoding {
                    Some(encoding) => percent_encode_bytes(&charset::encode(s, encoding)),
                    None => percent_encode_unreserved(s),
                }
            } else {
                s.clone()
            }
        }
        TplValue::List(items) => items
            .iter()
            .map(TplValue::plain_string)
            .collect::<Vec<_>>()
            .join(","),
        other => other.plain_string(),
    }
}

/// `CardigannTemplate.get_query_value/2`: maps a `.Query.<Name>` segment to its
/// context value, including Prowlarr's id aliases (`IMDB`, `IMDBIDShort`,
/// `TMDB`, `TMDBID`, `TVDB`, `TVDBID`).
fn query_value(key: &str, ctx: &TemplateContext) -> TplValue {
    let lower = key.to_ascii_lowercase();
    let get = |names: &[&str]| -> TplValue {
        names
            .iter()
            .find_map(|name| ctx.query.get(*name))
            .map_or(TplValue::Nil, |value| TplValue::String(value.clone()))
    };
    match lower.as_str() {
        "series" | "keywords" => ctx
            .query
            .get("series")
            .or_else(|| ctx.query.get("keywords"))
            .map_or_else(
                || TplValue::String(ctx.keywords.clone()),
                |value| TplValue::String(value.clone()),
            ),
        "season" => get(&["season"]),
        "ep" | "episode" => get(&["episode", "ep"]),
        "imdb" | "imdbid" | "imdb_id" => get(&["imdb_id", "imdbid"]),
        "imdbidshort" => match get(&["imdb_id", "imdbid"]) {
            TplValue::String(value) => TplValue::String(value.replace("tt", "")),
            other => other,
        },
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

fn lookup_value<'a>(map: &'a BTreeMap<String, TplValue>, key: &str) -> Option<&'a TplValue> {
    map.get(key).or_else(|| {
        let lower = key.to_ascii_lowercase();
        map.get(&lower).or_else(|| {
            map.iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
                .map(|(_, value)| value)
        })
    })
}

fn lookup_json<'a>(map: &'a BTreeMap<String, Value>, key: &str) -> Option<&'a Value> {
    map.get(key).or_else(|| {
        let lower = key.to_ascii_lowercase();
        map.get(&lower).or_else(|| {
            map.iter()
                .find(|(candidate, _)| candidate.eq_ignore_ascii_case(key))
                .map(|(_, value)| value)
        })
    })
}

fn config_map(ctx: &TemplateContext) -> TplValue {
    TplValue::Map(
        ctx.config
            .iter()
            .map(|(key, value)| (key.clone(), TplValue::from_json(value)))
            .collect(),
    )
}

fn settings_map(ctx: &TemplateContext) -> TplValue {
    TplValue::Map(
        ctx.settings
            .iter()
            .map(|(key, value)| (key.clone(), TplValue::from_json(value)))
            .collect(),
    )
}

fn query_map(ctx: &TemplateContext) -> TplValue {
    TplValue::Map(
        ctx.query
            .iter()
            .map(|(key, value)| (key.clone(), TplValue::String(value.clone())))
            .collect(),
    )
}

fn result_map(ctx: &TemplateContext) -> TplValue {
    TplValue::Map(
        ctx.result
            .iter()
            .map(|(key, value)| (key.clone(), TplValue::String(value.clone())))
            .collect(),
    )
}

fn download_uri_map(ctx: &TemplateContext) -> TplValue {
    TplValue::Map(
        ctx.download_uri
            .iter()
            .map(|(key, value)| (key.clone(), TplValue::String(value.clone())))
            .collect(),
    )
}

fn categories_value(ctx: &TemplateContext) -> TplValue {
    TplValue::List(
        ctx.categories
            .iter()
            .map(|category| TplValue::Int(i64::from(*category)))
            .collect(),
    )
}

fn lookup_config(ctx: &TemplateContext, key: &str) -> Option<TplValue> {
    lookup_json(&ctx.config, key)
        .or_else(|| lookup_json(&ctx.settings, key))
        .map(TplValue::from_json)
}

fn lookup_result(ctx: &TemplateContext, key: &str) -> Option<TplValue> {
    let map: BTreeMap<String, TplValue> = ctx
        .result
        .iter()
        .map(|(key, value)| (key.clone(), TplValue::String(value.clone())))
        .collect();
    lookup_value(&map, key).cloned()
}

fn lookup_download_uri(ctx: &TemplateContext, key: &str) -> Option<TplValue> {
    let map: BTreeMap<String, TplValue> = ctx
        .download_uri
        .iter()
        .map(|(key, value)| (key.clone(), TplValue::String(value.clone())))
        .collect();
    lookup_value(&map, key).cloned()
}

fn context_lookup(ctx: &TemplateContext, key: &str) -> Option<TplValue> {
    match key.to_ascii_lowercase().as_str() {
        "keywords" => Some(TplValue::String(ctx.keywords.clone())),
        "config" => Some(config_map(ctx)),
        "query" => Some(query_map(ctx)),
        "categories" => Some(categories_value(ctx)),
        "result" => Some(result_map(ctx)),
        "downloaduri" => Some(download_uri_map(ctx)),
        "settings" => Some(settings_map(ctx)),
        _ => lookup_json(&ctx.extra, key).map(TplValue::from_json),
    }
}

fn today_value(part: &str) -> TplValue {
    let now = chrono::Utc::now();
    match part.to_ascii_lowercase().as_str() {
        "year" => TplValue::Int(i64::from(now.year())),
        "month" => TplValue::String(format!("{:02}", now.month())),
        "day" => TplValue::String(format!("{:02}", now.day())),
        _ => TplValue::Nil,
    }
}

fn navigate(value: &TplValue, segments: &[String]) -> TplValue {
    let Some((first, rest)) = segments.split_first() else {
        return value.clone();
    };
    let TplValue::Map(map) = value else {
        return TplValue::Nil;
    };
    let Some(next) = lookup_value(map, first) else {
        return TplValue::Nil;
    };
    navigate(next, rest)
}

struct Env<'a> {
    ctx: &'a TemplateContext,
    dot: Option<TplValue>,
    scopes: Vec<BTreeMap<String, TplValue>>,
}

impl<'a> Env<'a> {
    fn new(ctx: &'a TemplateContext) -> Self {
        Self {
            ctx,
            dot: None,
            scopes: vec![BTreeMap::new()],
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    fn lookup_var(&self, name: &str) -> TplValue {
        for scope in self.scopes.iter().rev() {
            if let Some(value) = scope.get(name) {
                return value.clone();
            }
        }
        TplValue::Nil
    }

    fn assign(&mut self, name: &str, value: TplValue, declare: bool) {
        if !declare {
            for scope in self.scopes.iter_mut().rev() {
                if scope.contains_key(name) {
                    scope.insert(name.to_owned(), value);
                    return;
                }
            }
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_owned(), value);
        }
    }
}

fn resolve_field(segments: &[String], env: &Env<'_>, use_dot: bool) -> TplValue {
    let Some((first, rest)) = segments.split_first() else {
        if use_dot && let Some(dot) = &env.dot {
            return dot.clone();
        }
        return TplValue::String(
            env.ctx
                .result
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(" "),
        );
    };
    let lower = first.to_ascii_lowercase();
    match lower.as_str() {
        "keywords" if rest.is_empty() => return TplValue::String(env.ctx.keywords.clone()),
        "categories" if rest.is_empty() => return categories_value(env.ctx),
        "true" if rest.is_empty() => return TplValue::Bool(true),
        "false" if rest.is_empty() => return TplValue::Bool(false),
        "today" => {
            return rest.first().map_or(TplValue::Nil, |part| today_value(part));
        }
        "config" => {
            if rest.is_empty() {
                return config_map(env.ctx);
            }
            return lookup_config(env.ctx, &rest[0])
                .map_or(TplValue::Nil, |value| navigate(&value, &rest[1..]));
        }
        "query" => {
            if rest.is_empty() {
                return query_map(env.ctx);
            }
            return navigate(&query_value(&rest[0], env.ctx), &rest[1..]);
        }
        "result" => {
            if rest.is_empty() {
                return result_map(env.ctx);
            }
            return lookup_result(env.ctx, &rest[0])
                .map_or(TplValue::Nil, |value| navigate(&value, &rest[1..]));
        }
        "downloaduri" => {
            if rest.is_empty() {
                return download_uri_map(env.ctx);
            }
            return lookup_download_uri(env.ctx, &rest[0])
                .map_or(TplValue::Nil, |value| navigate(&value, &rest[1..]));
        }
        "settings" => {
            if rest.is_empty() {
                return settings_map(env.ctx);
            }
            return lookup_json(&env.ctx.settings, &rest[0])
                .map(|value| navigate(&TplValue::from_json(value), &rest[1..]))
                .unwrap_or(TplValue::Nil);
        }
        _ => {}
    }
    if use_dot
        && let Some(TplValue::Map(map)) = &env.dot
        && let Some(value) = lookup_value(map, first)
    {
        return navigate(value, rest);
    }
    context_lookup(env.ctx, first).map_or(TplValue::Nil, |value| navigate(&value, rest))
}

fn parse_path_segments(word: &str) -> Vec<String> {
    let trimmed = word.trim_start_matches('.');
    if trimmed.is_empty() {
        Vec::new()
    } else {
        trimmed
            .split('.')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

// ---- Expression parser ----

#[derive(Debug, Clone)]
enum Tok {
    LParen,
    RParen,
    Pipe,
    Comma,
    Str(String),
    Int(i64),
    Float(f64),
    Var(String),
    Assign(bool),
    Word(String),
}

#[derive(Debug, Clone)]
enum ValueExpr {
    Literal(TplValue),
    Field(Vec<String>),
    RootField(Vec<String>),
    VarPath { name: String, path: Vec<String> },
    Group(Box<Expr>),
}

#[derive(Debug, Clone)]
struct Expr {
    stages: Vec<Stage>,
}

#[derive(Debug, Clone)]
enum Stage {
    Value(ValueExpr),
    Call { name: String, args: Vec<ValueExpr> },
}

#[derive(Debug)]
struct ParseError;

fn is_identifier(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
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
            | "println"
            | "slice"
            | "urlencode"
            | "urldecode"
            | "tolower"
            | "toupper"
            | "trim"
            | "contains"
            | "add"
            | "sub"
            | "mul"
            | "div"
            | "mod"
    )
}

fn tokenize_expr(input: &str) -> Result<Vec<Tok>, ParseError> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '(' => {
                tokens.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                tokens.push(Tok::RParen);
                i += 1;
            }
            '|' => {
                tokens.push(Tok::Pipe);
                i += 1;
            }
            ',' => {
                tokens.push(Tok::Comma);
                i += 1;
            }
            '"' | '\'' => {
                let quote = ch;
                i += 1;
                let mut value = String::new();
                let mut closed = false;
                while i < chars.len() {
                    let current = chars[i];
                    if current == '\\' && i + 1 < chars.len() {
                        let next = chars[i + 1];
                        match next {
                            'n' => value.push('\n'),
                            't' => value.push('\t'),
                            'r' => value.push('\r'),
                            '"' => value.push('"'),
                            '\'' => value.push('\''),
                            '\\' => value.push('\\'),
                            other => {
                                value.push('\\');
                                value.push(other);
                            }
                        }
                        i += 2;
                        continue;
                    }
                    if current == quote {
                        i += 1;
                        closed = true;
                        break;
                    }
                    value.push(current);
                    i += 1;
                }
                if !closed {
                    return Err(ParseError);
                }
                tokens.push(Tok::Str(value));
            }
            ':' if chars.get(i + 1) == Some(&'=') => {
                tokens.push(Tok::Assign(true));
                i += 2;
            }
            '=' => {
                tokens.push(Tok::Assign(false));
                i += 1;
            }
            '$' => {
                let start = i;
                i += 1;
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && !matches!(chars[i], '(' | ')' | '|' | ',' | '"' | '\'')
                {
                    if chars[i] == ':' && chars.get(i + 1) == Some(&'=') {
                        break;
                    }
                    i += 1;
                }
                tokens.push(Tok::Var(chars[start..i].iter().collect()));
            }
            c if c.is_ascii_digit()
                || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) =>
            {
                let start = i;
                if chars[i] == '-' {
                    i += 1;
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let mut is_float = false;
                if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(char::is_ascii_digit)
                {
                    is_float = true;
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw: String = chars[start..i].iter().collect();
                if is_float {
                    tokens.push(Tok::Float(raw.parse().map_err(|_| ParseError)?));
                } else {
                    tokens.push(Tok::Int(raw.parse().map_err(|_| ParseError)?));
                }
            }
            _ => {
                let mut word = String::new();
                while i < chars.len() {
                    let current = chars[i];
                    if current.is_whitespace()
                        || matches!(current, '(' | ')' | '|' | ',' | '"' | '\'' | '=')
                    {
                        break;
                    }
                    if current == ':' && chars.get(i + 1) == Some(&'=') {
                        break;
                    }
                    word.push(current);
                    i += 1;
                }
                if word.is_empty() {
                    return Err(ParseError);
                }
                tokens.push(Tok::Word(word));
            }
        }
    }
    Ok(tokens)
}

fn parse_expr(tokens: &[Tok]) -> Result<Expr, ParseError> {
    if tokens.is_empty() {
        return Err(ParseError);
    }
    let mut stages = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Tok::LParen => depth += 1,
            Tok::RParen => {
                depth -= 1;
                if depth < 0 {
                    return Err(ParseError);
                }
            }
            Tok::Pipe if depth == 0 => {
                stages.push(parse_stage(&tokens[start..index])?);
                start = index + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(ParseError);
    }
    stages.push(parse_stage(&tokens[start..])?);
    Ok(Expr { stages })
}

fn parse_stage(tokens: &[Tok]) -> Result<Stage, ParseError> {
    let Some(first) = tokens.first() else {
        return Err(ParseError);
    };
    if let Tok::Word(word) = first {
        if matches!(word.as_str(), "true" | "false" | "nil" | "null") && tokens.len() == 1 {
            let value = match word.as_str() {
                "true" => TplValue::Bool(true),
                "false" => TplValue::Bool(false),
                _ => TplValue::Nil,
            };
            return Ok(Stage::Value(ValueExpr::Literal(value)));
        }
        if word.starts_with('.') {
            if tokens.len() != 1 {
                return Err(ParseError);
            }
            return Ok(Stage::Value(ValueExpr::Field(parse_path_segments(word))));
        }
        if is_identifier(word) {
            if tokens.len() == 1 && !is_function(word) {
                return Ok(Stage::Value(ValueExpr::Literal(TplValue::String(
                    word.clone(),
                ))));
            }
            let args = parse_args(&tokens[1..])?;
            return Ok(Stage::Call {
                name: word.clone(),
                args,
            });
        }
        if tokens.len() == 1 {
            return Ok(Stage::Value(ValueExpr::Literal(TplValue::String(
                word.clone(),
            ))));
        }
        return Err(ParseError);
    }
    let mut pos = 0;
    let value = parse_value_expr(tokens, &mut pos)?;
    if pos != tokens.len() {
        return Err(ParseError);
    }
    Ok(Stage::Value(value))
}

fn parse_args(tokens: &[Tok]) -> Result<Vec<ValueExpr>, ParseError> {
    let mut args = Vec::new();
    let mut pos = 0;
    while pos < tokens.len() {
        args.push(parse_value_expr(tokens, &mut pos)?);
    }
    Ok(args)
}

fn parse_value_expr(tokens: &[Tok], pos: &mut usize) -> Result<ValueExpr, ParseError> {
    match tokens.get(*pos) {
        Some(Tok::Str(value)) => {
            *pos += 1;
            Ok(ValueExpr::Literal(TplValue::String(value.clone())))
        }
        Some(Tok::Int(value)) => {
            *pos += 1;
            Ok(ValueExpr::Literal(TplValue::Int(*value)))
        }
        Some(Tok::Float(value)) => {
            *pos += 1;
            Ok(ValueExpr::Literal(TplValue::Float(*value)))
        }
        Some(Tok::Var(raw)) => {
            *pos += 1;
            value_expr_from_var(raw)
        }
        Some(Tok::LParen) => parse_group(tokens, pos),
        Some(Tok::Word(word)) => {
            *pos += 1;
            if word.starts_with('.') {
                return Ok(ValueExpr::Field(parse_path_segments(word)));
            }
            Ok(match word.as_str() {
                "true" => ValueExpr::Literal(TplValue::Bool(true)),
                "false" => ValueExpr::Literal(TplValue::Bool(false)),
                "nil" | "null" => ValueExpr::Literal(TplValue::Nil),
                _ => ValueExpr::Literal(TplValue::String(word.clone())),
            })
        }
        _ => Err(ParseError),
    }
}

fn parse_group(tokens: &[Tok], pos: &mut usize) -> Result<ValueExpr, ParseError> {
    let start = *pos;
    let mut depth = 0i32;
    let mut end = None;
    for (index, token) in tokens.iter().enumerate().skip(start) {
        match token {
            Tok::LParen => depth += 1,
            Tok::RParen => {
                depth -= 1;
                if depth == 0 {
                    end = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(end) = end else {
        return Err(ParseError);
    };
    let inner = parse_expr(&tokens[start + 1..end])?;
    *pos = end + 1;
    Ok(ValueExpr::Group(Box::new(inner)))
}

fn value_expr_from_var(raw: &str) -> Result<ValueExpr, ParseError> {
    let rest = raw.strip_prefix('$').unwrap_or(raw);
    if rest.is_empty() {
        return Ok(ValueExpr::RootField(Vec::new()));
    }
    if let Some(path) = rest.strip_prefix('.') {
        return Ok(ValueExpr::RootField(parse_path_segments(&format!(
            ".{path}"
        ))));
    }
    let (name, path) = match rest.split_once('.') {
        Some((name, path)) => (name, parse_path_segments(&format!(".{path}"))),
        None => (rest, Vec::new()),
    };
    if name.is_empty() {
        return Err(ParseError);
    }
    Ok(ValueExpr::VarPath {
        name: name.to_owned(),
        path,
    })
}

fn strip_keyword<'a>(input: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(keyword)?;
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest)
    } else {
        None
    }
}

fn parse_optional_expr(rest: &str) -> Result<Option<Expr>, ParseError> {
    let rest = rest.trim();
    if rest.is_empty() {
        Ok(None)
    } else {
        let tokens = tokenize_expr(rest)?;
        Ok(Some(parse_expr(&tokens)?))
    }
}

#[derive(Debug)]
struct BlockAction {
    names: Vec<String>,
    expr: Option<Expr>,
}

fn strip_dollar(name: &str) -> String {
    name.strip_prefix('$').unwrap_or(name).to_owned()
}

fn parse_block_action(rest: &str) -> Result<BlockAction, ParseError> {
    let tokens = tokenize_expr(rest)?;
    let mut pos = 0;
    let mut names = Vec::new();
    if let Some(Tok::Var(first)) = tokens.first() {
        if matches!(tokens.get(1), Some(Tok::Assign(true))) {
            names.push(strip_dollar(first));
            pos = 2;
        } else if matches!(tokens.get(1), Some(Tok::Comma))
            && let (Some(Tok::Var(second)), Some(Tok::Assign(true))) =
                (tokens.get(2), tokens.get(3))
        {
            names.push(strip_dollar(first));
            names.push(strip_dollar(second));
            pos = 4;
        }
    }
    let expr = if pos >= tokens.len() {
        None
    } else {
        Some(parse_expr(&tokens[pos..])?)
    };
    Ok(BlockAction { names, expr })
}

#[derive(Debug)]
enum ActionKind {
    Expr(Expr),
    Assign {
        name: String,
        declare: bool,
        expr: Expr,
    },
    If(Option<Expr>),
    ElseIf(Option<Expr>),
    Else,
    End,
    Range(BlockAction),
    With(BlockAction),
}

fn parse_action(tag: &str) -> Result<ActionKind, ParseError> {
    let trimmed = tag.trim();
    if let Some(rest) = strip_keyword(trimmed, "else") {
        let rest = rest.trim();
        if rest.is_empty() {
            return Ok(ActionKind::Else);
        }
        if let Some(condition) = strip_keyword(rest, "if") {
            return Ok(ActionKind::ElseIf(parse_optional_expr(condition)?));
        }
        return Err(ParseError);
    }
    if let Some(rest) = strip_keyword(trimmed, "if") {
        return Ok(ActionKind::If(parse_optional_expr(rest)?));
    }
    if let Some(rest) = strip_keyword(trimmed, "end") {
        return if rest.trim().is_empty() {
            Ok(ActionKind::End)
        } else {
            Err(ParseError)
        };
    }
    if let Some(rest) = strip_keyword(trimmed, "range") {
        return Ok(ActionKind::Range(parse_block_action(rest)?));
    }
    if let Some(rest) = strip_keyword(trimmed, "with") {
        return Ok(ActionKind::With(parse_block_action(rest)?));
    }
    let tokens = tokenize_expr(trimmed)?;
    if let Some(Tok::Var(name)) = tokens.first()
        && let Some(Tok::Assign(declare)) = tokens.get(1)
    {
        if tokens.len() <= 2 {
            return Err(ParseError);
        }
        return Ok(ActionKind::Assign {
            name: strip_dollar(name),
            declare: *declare,
            expr: parse_expr(&tokens[2..])?,
        });
    }
    Ok(ActionKind::Expr(parse_expr(&tokens)?))
}

// ---- Template parser ----

#[derive(Debug)]
struct ActionTag {
    content: String,
    trim_left: bool,
    trim_right: bool,
}

#[derive(Debug)]
enum Piece {
    Text(String),
    Action(ActionTag),
}

#[derive(Debug)]
struct Branch {
    condition: Option<Expr>,
    body: Vec<Node>,
}

#[derive(Debug)]
enum Terminator {
    Else,
    ElseIf(Option<Expr>),
    End,
}

#[derive(Debug)]
enum Node {
    Text(String),
    Expr {
        expr: Expr,
        trim_left: bool,
        trim_right: bool,
    },
    Assign {
        name: String,
        declare: bool,
        expr: Expr,
        trim_left: bool,
    },
    If {
        branches: Vec<Branch>,
        else_body: Option<Vec<Node>>,
        trim_left: bool,
        trim_right: bool,
    },
    Range {
        action: BlockAction,
        body: Vec<Node>,
        else_body: Option<Vec<Node>>,
        trim_left: bool,
        trim_right: bool,
    },
    With {
        action: BlockAction,
        body: Vec<Node>,
        else_body: Option<Vec<Node>>,
        trim_left: bool,
        trim_right: bool,
    },
}

fn lex_template(template: &str) -> Result<Vec<Piece>, ParseError> {
    let chars: Vec<char> = template.chars().collect();
    let mut pieces = Vec::new();
    let mut i = 0;
    let mut text_start = 0;
    while i < chars.len() {
        if chars[i] == '{' && chars.get(i + 1) == Some(&'{') {
            if i > text_start {
                pieces.push(Piece::Text(chars[text_start..i].iter().collect()));
            }
            let mut j = i + 2;
            let trim_left = chars.get(j) == Some(&'-');
            if trim_left {
                j += 1;
            }
            let mut k = j;
            while k < chars.len() && chars[k].is_whitespace() {
                k += 1;
            }
            if chars.get(k) == Some(&'/') && chars.get(k + 1) == Some(&'*') {
                let mut m = k + 2;
                let mut closed = false;
                while m + 1 < chars.len() {
                    if chars[m] == '*' && chars[m + 1] == '/' {
                        m += 2;
                        closed = true;
                        break;
                    }
                    m += 1;
                }
                if !closed {
                    return Err(ParseError);
                }
                while m < chars.len() && chars[m].is_whitespace() {
                    m += 1;
                }
                if chars.get(m) == Some(&'-') {
                    m += 1;
                }
                if chars.get(m) == Some(&'}') && chars.get(m + 1) == Some(&'}') {
                    i = m + 2;
                    text_start = i;
                    continue;
                }
                return Err(ParseError);
            }
            let mut quote: Option<char> = None;
            let mut escaped = false;
            let mut m = j;
            let mut close = None;
            while m < chars.len() {
                let current = chars[m];
                if let Some(active) = quote {
                    if escaped {
                        escaped = false;
                    } else if current == '\\' {
                        escaped = true;
                    } else if current == active {
                        quote = None;
                    }
                    m += 1;
                    continue;
                }
                match current {
                    '"' | '\'' => {
                        quote = Some(current);
                        m += 1;
                    }
                    '}' if chars.get(m + 1) == Some(&'}') => {
                        close = Some(m);
                        break;
                    }
                    _ => m += 1,
                }
            }
            let Some(close) = close else {
                return Err(ParseError);
            };
            let raw: String = chars[j..close].iter().collect();
            let raw_trimmed = raw.trim_end();
            let trim_right = raw_trimmed.ends_with('-');
            let content = if trim_right {
                raw_trimmed.strip_suffix('-').unwrap_or(raw_trimmed).trim()
            } else {
                raw_trimmed.trim()
            };
            if content.is_empty() {
                return Err(ParseError);
            }
            pieces.push(Piece::Action(ActionTag {
                content: content.to_owned(),
                trim_left,
                trim_right,
            }));
            i = close + 2;
            text_start = i;
            continue;
        }
        i += 1;
    }
    if text_start < chars.len() {
        pieces.push(Piece::Text(chars[text_start..].iter().collect()));
    }
    Ok(pieces)
}

fn parse_template(template: &str) -> Result<Vec<Node>, ParseError> {
    let pieces = lex_template(template)?;
    let mut pos = 0;
    let (nodes, terminator) = parse_block(&pieces, &mut pos, false, 0)?;
    if terminator.is_some() || pos != pieces.len() {
        return Err(ParseError);
    }
    Ok(nodes)
}

fn parse_block(
    pieces: &[Piece],
    pos: &mut usize,
    allow_terminator: bool,
    depth: usize,
) -> Result<(Vec<Node>, Option<Terminator>), ParseError> {
    if depth > 64 {
        return Err(ParseError);
    }
    let mut nodes = Vec::new();
    while *pos < pieces.len() {
        match &pieces[*pos] {
            Piece::Text(text) => {
                nodes.push(Node::Text(text.clone()));
                *pos += 1;
            }
            Piece::Action(tag) => match parse_action(&tag.content)? {
                ActionKind::Expr(expr) => {
                    let trim_left = tag.trim_left;
                    let trim_right = tag.trim_right;
                    nodes.push(Node::Expr {
                        expr,
                        trim_left,
                        trim_right,
                    });
                    *pos += 1;
                }
                ActionKind::Assign {
                    name,
                    declare,
                    expr,
                } => {
                    let trim_left = tag.trim_left;
                    nodes.push(Node::Assign {
                        name,
                        declare,
                        expr,
                        trim_left,
                    });
                    *pos += 1;
                }
                ActionKind::If(condition) => {
                    let trim_left = tag.trim_left;
                    let trim_right = tag.trim_right;
                    *pos += 1;
                    let (first_body, mut terminator) = parse_block(pieces, pos, true, depth + 1)?;
                    let mut branches = vec![Branch {
                        condition,
                        body: first_body,
                    }];
                    let mut else_body = None;
                    loop {
                        match terminator {
                            Some(Terminator::ElseIf(next_condition)) => {
                                let (body, next) = parse_block(pieces, pos, true, depth + 1)?;
                                branches.push(Branch {
                                    condition: next_condition,
                                    body,
                                });
                                terminator = next;
                            }
                            Some(Terminator::Else) => {
                                let (body, next) = parse_block(pieces, pos, true, depth + 1)?;
                                else_body = Some(body);
                                if !matches!(next, Some(Terminator::End)) {
                                    return Err(ParseError);
                                }
                                break;
                            }
                            Some(Terminator::End) => break,
                            None => return Err(ParseError),
                        }
                    }
                    nodes.push(Node::If {
                        branches,
                        else_body,
                        trim_left,
                        trim_right,
                    });
                }
                ActionKind::Range(action) => {
                    let trim_left = tag.trim_left;
                    let trim_right = tag.trim_right;
                    *pos += 1;
                    let (body, terminator) = parse_block(pieces, pos, true, depth + 1)?;
                    let else_body = match terminator {
                        Some(Terminator::End) => None,
                        Some(Terminator::Else) => {
                            let (else_body, next) = parse_block(pieces, pos, true, depth + 1)?;
                            if !matches!(next, Some(Terminator::End)) {
                                return Err(ParseError);
                            }
                            Some(else_body)
                        }
                        _ => return Err(ParseError),
                    };
                    nodes.push(Node::Range {
                        action,
                        body,
                        else_body,
                        trim_left,
                        trim_right,
                    });
                }
                ActionKind::With(action) => {
                    let trim_left = tag.trim_left;
                    let trim_right = tag.trim_right;
                    *pos += 1;
                    let (body, terminator) = parse_block(pieces, pos, true, depth + 1)?;
                    let else_body = match terminator {
                        Some(Terminator::End) => None,
                        Some(Terminator::Else) => {
                            let (else_body, next) = parse_block(pieces, pos, true, depth + 1)?;
                            if !matches!(next, Some(Terminator::End)) {
                                return Err(ParseError);
                            }
                            Some(else_body)
                        }
                        _ => return Err(ParseError),
                    };
                    nodes.push(Node::With {
                        action,
                        body,
                        else_body,
                        trim_left,
                        trim_right,
                    });
                }
                ActionKind::ElseIf(condition) => {
                    if !allow_terminator {
                        return Err(ParseError);
                    }
                    *pos += 1;
                    return Ok((nodes, Some(Terminator::ElseIf(condition))));
                }
                ActionKind::Else => {
                    if !allow_terminator {
                        return Err(ParseError);
                    }
                    *pos += 1;
                    return Ok((nodes, Some(Terminator::Else)));
                }
                ActionKind::End => {
                    if !allow_terminator {
                        return Err(ParseError);
                    }
                    *pos += 1;
                    return Ok((nodes, Some(Terminator::End)));
                }
            },
        }
    }
    Ok((nodes, None))
}

// ---- Evaluator ----

fn eval_expr(expr: &Expr, env: &Env<'_>) -> TplValue {
    let mut value = None;
    for (index, stage) in expr.stages.iter().enumerate() {
        match stage {
            Stage::Value(expression) => value = Some(eval_value_expr(expression, env)),
            Stage::Call { name, args } => {
                let mut evaluated: Vec<TplValue> =
                    args.iter().map(|arg| eval_value_expr(arg, env)).collect();
                if index > 0
                    && let Some(previous) = value.take()
                {
                    evaluated.insert(0, previous);
                }
                value = Some(call_function(name, &evaluated));
            }
        }
    }
    value.unwrap_or(TplValue::Nil)
}

fn eval_value_expr(expr: &ValueExpr, env: &Env<'_>) -> TplValue {
    match expr {
        ValueExpr::Literal(value) => value.clone(),
        ValueExpr::Field(segments) => resolve_field(segments, env, true),
        ValueExpr::RootField(segments) => resolve_field(segments, env, false),
        ValueExpr::VarPath { name, path } => {
            let value = env.lookup_var(name);
            navigate(&value, path)
        }
        ValueExpr::Group(inner) => eval_expr(inner, env),
    }
}

fn render_with(
    template: &str,
    ctx: &TemplateContext,
    url_encode: bool,
    definition_encoding: Option<&str>,
) -> String {
    let Ok(nodes) = parse_template(template) else {
        return template.to_owned();
    };
    let mut env = Env::new(ctx);
    let mut out = String::new();
    render_nodes(
        &nodes,
        &mut env,
        url_encode,
        definition_encoding,
        &mut out,
        0,
    );
    out
}

fn trim_left(out: &mut String, trim: bool) {
    if trim {
        while out.ends_with(char::is_whitespace) {
            out.pop();
        }
    }
}

fn push_trimmed(out: &mut String, text: &str, trim: bool) {
    if trim {
        out.push_str(text.trim_end());
    } else {
        out.push_str(text);
    }
}

fn render_nodes(
    nodes: &[Node],
    env: &mut Env<'_>,
    url_encode: bool,
    definition_encoding: Option<&str>,
    out: &mut String,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    for node in nodes {
        match node {
            Node::Text(text) => out.push_str(text),
            Node::Expr {
                expr,
                trim_left: trim_l,
                trim_right: trim_r,
            } => {
                trim_left(out, *trim_l);
                let value = eval_expr(expr, env);
                let rendered = format_output(&value, url_encode, definition_encoding);
                push_trimmed(out, &rendered, *trim_r);
            }
            Node::Assign {
                name,
                declare,
                expr,
                trim_left: trim_l,
            } => {
                trim_left(out, *trim_l);
                let value = eval_expr(expr, env);
                env.assign(name, value, *declare);
            }
            Node::If {
                branches,
                else_body,
                trim_left: trim_l,
                trim_right: trim_r,
            } => {
                trim_left(out, *trim_l);
                let mut rendered = String::new();
                let mut matched = None;
                for branch in branches {
                    let condition = branch
                        .condition
                        .as_ref()
                        .is_some_and(|condition| truthy(&eval_expr(condition, env)));
                    if condition {
                        matched = Some(&branch.body);
                        break;
                    }
                }
                if let Some(body) = matched.or(else_body.as_ref()) {
                    env.push_scope();
                    render_nodes(
                        body,
                        env,
                        url_encode,
                        definition_encoding,
                        &mut rendered,
                        depth + 1,
                    );
                    env.pop_scope();
                }
                push_trimmed(out, &rendered, *trim_r);
            }
            Node::Range {
                action,
                body,
                else_body,
                trim_left: trim_l,
                trim_right: trim_r,
            } => {
                trim_left(out, *trim_l);
                let collection = action.expr.as_ref().map_or_else(
                    || env.dot.clone().unwrap_or(TplValue::Nil),
                    |expr| eval_expr(expr, env),
                );
                let mut rendered = String::new();
                match collection {
                    TplValue::List(items) if !items.is_empty() => {
                        for (index, item) in items.into_iter().enumerate() {
                            env.push_scope();
                            bind_range_vars(env, &action.names, index, &item);
                            let previous = env.dot.replace(item);
                            render_nodes(
                                body,
                                env,
                                url_encode,
                                definition_encoding,
                                &mut rendered,
                                depth + 1,
                            );
                            env.dot = previous;
                            env.pop_scope();
                        }
                    }
                    TplValue::Nil | TplValue::List(_) => {
                        if let Some(else_body) = else_body {
                            env.push_scope();
                            render_nodes(
                                else_body,
                                env,
                                url_encode,
                                definition_encoding,
                                &mut rendered,
                                depth + 1,
                            );
                            env.pop_scope();
                        }
                    }
                    _ => {}
                }
                push_trimmed(out, &rendered, *trim_r);
            }
            Node::With {
                action,
                body,
                else_body,
                trim_left: trim_l,
                trim_right: trim_r,
            } => {
                trim_left(out, *trim_l);
                let value = action.expr.as_ref().map_or_else(
                    || env.dot.clone().unwrap_or(TplValue::Nil),
                    |expr| eval_expr(expr, env),
                );
                let mut rendered = String::new();
                if truthy(&value) {
                    env.push_scope();
                    if let Some(name) = action.names.first() {
                        env.assign(name, value.clone(), true);
                    }
                    let previous = env.dot.replace(value);
                    render_nodes(
                        body,
                        env,
                        url_encode,
                        definition_encoding,
                        &mut rendered,
                        depth + 1,
                    );
                    env.dot = previous;
                    env.pop_scope();
                } else if let Some(else_body) = else_body {
                    env.push_scope();
                    render_nodes(
                        else_body,
                        env,
                        url_encode,
                        definition_encoding,
                        &mut rendered,
                        depth + 1,
                    );
                    env.pop_scope();
                }
                push_trimmed(out, &rendered, *trim_r);
            }
        }
    }
}

fn bind_range_vars(env: &mut Env<'_>, names: &[String], index: usize, item: &TplValue) {
    match names {
        [name] => env.assign(name, item.clone(), true),
        [first, second] => {
            let index_value = i64::try_from(index).map_or(i64::MAX, |index| index);
            env.assign(first, TplValue::Int(index_value), true);
            env.assign(second, item.clone(), true);
        }
        _ => {}
    }
}

// ---- Functions ----

fn len_value(value: &TplValue) -> i64 {
    match value {
        TplValue::List(items) => i64::try_from(items.len()).unwrap_or(i64::MAX),
        TplValue::String(text) => i64::try_from(text.chars().count()).unwrap_or(i64::MAX),
        TplValue::Map(map) => i64::try_from(map.len()).unwrap_or(i64::MAX),
        _ => 0,
    }
}

fn index_value(collection: &TplValue, key: &TplValue) -> TplValue {
    match collection {
        TplValue::Map(map) => {
            let key_string = key.plain_string();
            lookup_value(map, &key_string)
                .cloned()
                .unwrap_or(TplValue::Nil)
        }
        TplValue::List(items) => {
            let Some(position) = int_value(key) else {
                return TplValue::Nil;
            };
            let len = i64::try_from(items.len()).unwrap_or(i64::MAX);
            let position = if position < 0 {
                len + position
            } else {
                position
            };
            usize::try_from(position)
                .ok()
                .and_then(|index| items.get(index))
                .cloned()
                .unwrap_or(TplValue::Nil)
        }
        _ => TplValue::Nil,
    }
}

fn int_value(value: &TplValue) -> Option<i64> {
    match value {
        TplValue::Int(value) => Some(*value),
        TplValue::String(text) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn value_eq(left: &TplValue, right: &TplValue) -> bool {
    match (left, right) {
        (TplValue::Nil, TplValue::Nil) => true,
        (TplValue::Bool(a), TplValue::Bool(b)) => a == b,
        (TplValue::Int(a), TplValue::Int(b)) => a == b,
        (TplValue::Float(a), TplValue::Float(b)) => a.to_bits() == b.to_bits(),
        (TplValue::Int(a), TplValue::Float(b)) | (TplValue::Float(b), TplValue::Int(a)) => {
            int_float_eq(*a, *b)
        }
        (TplValue::String(a), TplValue::String(b)) => a == b,
        (TplValue::List(a), TplValue::List(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| value_eq(a, b))
        }
        (TplValue::Map(a), TplValue::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|other| value_eq(value, other)))
        }
        _ => false,
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "template comparison converts an integer to f64"
)]
fn int_float_eq(integer: i64, float: f64) -> bool {
    float.fract() == 0.0 && (integer as f64) == float
}

fn compare_values(name: &str, left: &TplValue, right: &TplValue) -> TplValue {
    let ordering = match (to_number(left), to_number(right)) {
        (Some(left), Some(right)) => left.partial_cmp(right),
        _ => Some(left.plain_string().cmp(&right.plain_string())),
    };
    let result = match (name, ordering) {
        ("lt", Some(ordering)) => ordering.is_lt(),
        ("le", Some(ordering)) => ordering.is_le(),
        ("gt", Some(ordering)) => ordering.is_gt(),
        ("ge", Some(ordering)) => ordering.is_ge(),
        _ => false,
    };
    TplValue::Bool(result)
}

#[derive(Debug, Clone, Copy)]
enum Num {
    Int(i64),
    Float(f64),
}

impl Num {
    fn as_f64(self) -> f64 {
        match self {
            Self::Int(value) => {
                // Avoid an unchecked cast lint by going through the JSON number
                // representation; template numbers are small.
                serde_json::Number::from(value).as_f64().unwrap_or(0.0)
            }
            Self::Float(value) => value,
        }
    }

    fn partial_cmp(self, other: Self) -> Option<std::cmp::Ordering> {
        match (self, other) {
            (Self::Int(left), Self::Int(right)) => Some(left.cmp(&right)),
            _ => self.as_f64().partial_cmp(&other.as_f64()),
        }
    }
}

fn to_number(value: &TplValue) -> Option<Num> {
    match value {
        TplValue::Int(value) => Some(Num::Int(*value)),
        TplValue::Float(value) => Some(Num::Float(*value)),
        TplValue::String(text) => {
            let trimmed = text.trim();
            if let Ok(integer) = trimmed.parse::<i64>() {
                Some(Num::Int(integer))
            } else {
                trimmed.parse::<f64>().ok().map(Num::Float)
            }
        }
        _ => None,
    }
}

fn arithmetic_result(value: f64, ints_only: bool) -> TplValue {
    if ints_only {
        TplValue::Int(value.trunc() as i64)
    } else {
        TplValue::Float(value)
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "template arithmetic works in f64 and keeps integers when all operands are"
)]
fn arithmetic(name: &str, args: &[TplValue]) -> TplValue {
    let numbers: Vec<Num> = args.iter().filter_map(to_number).collect();
    let ints_only = numbers.iter().all(|number| matches!(number, Num::Int(_)));
    let values: Vec<f64> = numbers.iter().map(|number| number.as_f64()).collect();
    match name {
        "add" => {
            let sum = values.iter().sum::<f64>();
            arithmetic_result(sum, ints_only)
        }
        "sub" => {
            let mut iter = values.iter();
            let Some(first) = iter.next() else {
                return TplValue::Int(0);
            };
            let result = iter.fold(*first, |acc, value| acc - value);
            arithmetic_result(result, ints_only)
        }
        "mul" => {
            let product = values.iter().product::<f64>();
            arithmetic_result(product, ints_only)
        }
        "div" => {
            let (Some(first), Some(second)) = (values.first(), values.get(1)) else {
                return TplValue::Int(0);
            };
            if *second == 0.0 {
                return TplValue::Nil;
            }
            let result = first / second;
            if ints_only {
                TplValue::Int((first / second).trunc() as i64)
            } else {
                TplValue::Float(result)
            }
        }
        "mod" => {
            let (Some(first), Some(second)) = (numbers.first(), numbers.get(1)) else {
                return TplValue::Int(0);
            };
            if let (Num::Int(left), Num::Int(right)) = (first, second) {
                if *right == 0 {
                    TplValue::Nil
                } else {
                    TplValue::Int(left % right)
                }
            } else {
                let right = second.as_f64();
                if right == 0.0 {
                    TplValue::Nil
                } else {
                    TplValue::Float(first.as_f64() % right)
                }
            }
        }
        _ => TplValue::Nil,
    }
}

fn printf_value(format: &str, args: &[TplValue]) -> String {
    let chars: Vec<char> = format.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut arg_index = 0;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            out.push('%');
            break;
        }
        if chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        while i < chars.len() && !chars[i].is_ascii_alphabetic() && chars[i] != '%' {
            i += 1;
        }
        if i >= chars.len() {
            out.push('%');
            break;
        }
        let conversion = chars[i];
        i += 1;
        let argument = args.get(arg_index).unwrap_or(&TplValue::Nil);
        arg_index += 1;
        match conversion {
            'd' => {
                if let Some(integer) = int_value(argument) {
                    out.push_str(&integer.to_string());
                } else {
                    out.push_str(&argument.plain_string());
                }
            }
            'f' => {
                if let Some(number) = to_number(argument) {
                    out.push_str(&format!("{:.6}", number.as_f64()));
                } else {
                    out.push_str(&argument.plain_string());
                }
            }
            _ => out.push_str(&argument.plain_string()),
        }
    }
    out
}

fn slice_chars(text: &str, start: &TplValue, stop: Option<&TplValue>) -> String {
    let Some(start) = int_value(start) else {
        return String::new();
    };
    let chars: Vec<char> = text.chars().collect();
    let len = i64::try_from(chars.len()).unwrap_or(i64::MAX);
    let start = if start < 0 { len + start } else { start };
    if start < 0 || start >= len {
        return String::new();
    }
    let stop = match stop {
        Some(value) => {
            let Some(mut stop) = int_value(value) else {
                return String::new();
            };
            if stop < 0 {
                stop += len;
            }
            stop
        }
        None => len,
    };
    let stop = stop.clamp(start, len);
    let (Ok(from), Ok(to)) = (usize::try_from(start), usize::try_from(stop)) else {
        return String::new();
    };
    chars
        .get(from..to)
        .map(|slice| slice.iter().collect())
        .unwrap_or_default()
}

fn call_function(name: &str, args: &[TplValue]) -> TplValue {
    let nil = TplValue::Nil;
    let arg = |index: usize| args.get(index).unwrap_or(&nil);
    match name {
        "or" => args
            .iter()
            .find(|arg| truthy(arg))
            .cloned()
            .unwrap_or_else(|| TplValue::String(String::new())),
        "and" => {
            if args.iter().all(truthy) {
                args.last().cloned().unwrap_or(TplValue::Nil)
            } else {
                TplValue::Bool(false)
            }
        }
        "not" => TplValue::Bool(!truthy(arg(0))),
        "eq" => TplValue::Bool(value_eq(arg(0), arg(1))),
        "ne" => TplValue::Bool(!value_eq(arg(0), arg(1))),
        "lt" | "le" | "gt" | "ge" => compare_values(name, arg(0), arg(1)),
        "len" => TplValue::Int(len_value(arg(0))),
        "index" => index_value(arg(0), arg(1)),
        "print" => TplValue::String(
            args.iter()
                .map(TplValue::plain_string)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        "printf" => TplValue::String(printf_value(&arg(0).plain_string(), &args[1..])),
        "println" => TplValue::String(format!(
            "{}\n",
            args.iter()
                .map(TplValue::plain_string)
                .collect::<Vec<_>>()
                .join(" ")
        )),
        "join" => match arg(0) {
            TplValue::List(items) => TplValue::String(
                items
                    .iter()
                    .map(TplValue::plain_string)
                    .collect::<Vec<_>>()
                    .join(&arg(1).plain_string()),
            ),
            other => TplValue::String(other.plain_string()),
        },
        "slice" => {
            let text = arg(0).plain_string();
            let stop = args.get(2);
            TplValue::String(slice_chars(&text, arg(1), stop))
        }
        "re_replace" => {
            let value = arg(0).plain_string();
            let pattern = arg(1).plain_string();
            let replacement = arg(2).plain_string();
            match regex::Regex::new(&pattern) {
                Ok(regex) => TplValue::String(regex.replace_all(&value, replacement).to_string()),
                Err(_) => TplValue::String(value),
            }
        }
        "replace" => {
            let value = arg(0).plain_string();
            let old = arg(1).plain_string();
            let new = arg(2).plain_string();
            if old.is_empty() {
                TplValue::String(value)
            } else {
                TplValue::String(value.replace(&old, &new))
            }
        }
        "urlencode" => TplValue::String(encode_www_form(&arg(0).plain_string())),
        "urldecode" => TplValue::String(urldecode(&arg(0).plain_string())),
        "tolower" => TplValue::String(arg(0).plain_string().to_lowercase()),
        "toupper" => TplValue::String(arg(0).plain_string().to_uppercase()),
        "trim" => TplValue::String(arg(0).plain_string().trim().to_owned()),
        "contains" => TplValue::Bool(arg(0).plain_string().contains(&arg(1).plain_string())),
        "add" | "sub" | "mul" | "div" | "mod" => arithmetic(name, args),
        _ => TplValue::String(String::new()),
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

/// Render a template string with `ctx` without URL-encoding interpolated
/// values (`CardigannTemplate.render/3` with `url_encode: false`).
pub fn render(template: &str, ctx: &TemplateContext) -> String {
    render_with(template, ctx, false, None)
}

/// Render a template string with `URL-encoded` interpolated values
/// (`CardigannTemplate.render/3`'s default for search path templates).
pub fn render_encoded(template: &str, ctx: &TemplateContext) -> String {
    render_with(template, ctx, true, None)
}

/// Like [`render_encoded`], converting interpolated values to `encoding`
/// before percent-encoding them (`CardigannTemplate.render/3`'s `charset:`).
pub fn render_encoded_with_charset(
    template: &str,
    ctx: &TemplateContext,
    encoding: &str,
) -> String {
    render_with(template, ctx, true, Some(encoding))
}

/// Render `template` exactly as `render/2`, or `None` when the template fails
/// to parse (Elixir's `{:error, ...}` branch).
pub fn try_render(template: &str, ctx: &TemplateContext) -> Option<String> {
    parse_template(template)
        .ok()
        .map(|nodes| render_parsed(&nodes, ctx, false, None))
}

/// Like [`try_render`], with URL-encoded interpolated values.
pub fn try_render_encoded(template: &str, ctx: &TemplateContext) -> Option<String> {
    parse_template(template)
        .ok()
        .map(|nodes| render_parsed(&nodes, ctx, true, None))
}

/// Like [`try_render_encoded`], converting interpolated values to `encoding`
/// before percent-encoding them.
pub fn try_render_encoded_with_charset(
    template: &str,
    ctx: &TemplateContext,
    encoding: &str,
) -> Option<String> {
    parse_template(template)
        .ok()
        .map(|nodes| render_parsed(&nodes, ctx, true, Some(encoding)))
}

fn render_parsed(
    nodes: &[Node],
    ctx: &TemplateContext,
    url_encode: bool,
    definition_encoding: Option<&str>,
) -> String {
    let mut env = Env::new(ctx);
    let mut out = String::new();
    render_nodes(
        nodes,
        &mut env,
        url_encode,
        definition_encoding,
        &mut out,
        0,
    );
    out
}

/// `CardigannTemplate.url_encode/1`: percent-encodes bytes outside the URI
/// unreserved set (`A-Z a-z 0-9 - . _ ~`).
pub fn percent_encode_unreserved(value: &str) -> String {
    percent_encode_bytes(value.as_bytes())
}

fn percent_encode_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if keep {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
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
