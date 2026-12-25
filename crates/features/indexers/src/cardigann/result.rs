//! Cardigann result parsing over HTML, JSON and XML
//! (`CardigannResultParser` + `Cardigann.Result.Pipeline`/`Transform`).
//!
//! HTML selectors use [`super::selector::HtmlDocument`] (CSS as in Elixir's
//! `Cardigann.Selector`, including `:contains()` inside `:has()`/`:not()`,
//! nested `:has()` and `:scope`), JSON uses Elixir's `Cardigann.JsonPath`
//! dialect and XML uses the child paths, attribute predicates and
//! namespace-insensitive local names definitions use. Every format honours
//! `case` (CSS selector keys for HTML, equal values for JSON, `:contains()`,
//! value equality and element presence for XML), `optional`/`default`, `text:`
//! fields and `.Result` field ordering, filters and row slicing the same way
//! Elixir's `Cardigann.Result.Plan`/`Fields` do.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use scraper::ElementRef;
use serde_json::Value;

use crate::adapters::prowlarr::build_magnet;
use crate::category::{map_site_category_desc_to_torznab, map_site_category_to_torznab};
use crate::error::IndexerError;
use crate::model::{SearchResult, SearchResultMetadata, TrackerTerms};

use super::selector::HtmlDocument;
use super::template::{TemplateContext, render, try_render};
use super::{FieldSpec, FilterSpec, ParsedDefinition, SearchPath, filters, value_to_string};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Html,
    Json,
    Xml,
}

/// Parse a search response body into normalized results.
pub fn parse_results(
    definition: &ParsedDefinition,
    body: &str,
    indexer_name: &str,
    base_url: &str,
    search_path: &SearchPath,
    ctx: &TemplateContext,
) -> Result<Vec<SearchResult>, IndexerError> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let format = match search_path
        .response_type
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        Some(t) => match t.to_ascii_lowercase().as_str() {
            "json" => Format::Json,
            "xml" => Format::Xml,
            "html" => Format::Html,
            _ => detect_format(trimmed),
        },
        None => detect_format(trimmed),
    };
    let plan = CompiledPlan::compile(definition, ctx).map_err(|message| {
        // Elixir's `CardigannResultParser.compile/3` rescue: a definition
        // whose plan cannot be compiled is a search failure, not a crash.
        let message = format!("Failed to compile the {indexer_name} definition: {message}");
        tracing::error!("{message}");
        IndexerError::search_failed(message)
    })?;
    let rows = match format {
        Format::Html => extract_html_rows(&plan, body, ctx, indexer_name)?,
        Format::Json => extract_json_rows(&plan, body, ctx)?,
        Format::Xml => extract_xml_rows(&plan, body, ctx)?,
    };
    let rows = apply_andmatch(rows, &plan, ctx);
    Ok(rows
        .into_iter()
        .filter_map(|row| transform_row(row, definition, indexer_name, base_url))
        .collect())
}

fn detect_format(body: &str) -> Format {
    if body.starts_with('{') || body.starts_with('[') {
        if serde_json::from_str::<Value>(body).is_ok() {
            return Format::Json;
        }
    }
    let lower = body.trim_start().to_ascii_lowercase();
    if lower.starts_with("<?xml") || lower.starts_with("<rss") || lower.starts_with("<torrents") {
        return Format::Xml;
    }
    Format::Html
}

fn apply_andmatch(
    rows: Vec<BTreeMap<String, String>>,
    plan: &CompiledPlan,
    ctx: &TemplateContext,
) -> Vec<BTreeMap<String, String>> {
    if !plan.andmatch {
        return rows;
    }
    let words: Vec<String> = ctx
        .keywords
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if words.is_empty() {
        return rows;
    }
    rows.into_iter()
        .filter(|row| {
            let title = row.get("title").map_or("", String::as_str).to_lowercase();
            words.iter().all(|word| title.contains(word))
        })
        .collect()
}

pub(crate) fn apply_filters(
    mut value: String,
    filter_list: &[FilterSpec],
    ctx: &TemplateContext,
) -> String {
    for filter in filter_list {
        let args: Vec<String> = filter
            .args
            .iter()
            .map(|arg| render(&value_to_string(arg), ctx))
            .collect();
        value = filters::apply(&filter.name, &args, &value);
    }
    value
}

/// What extracting one standalone selector (a Cardigann `download:` block
/// field) from a response body produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StandaloneValue {
    Found(String),
    NotFound(String),
    InvalidSelector(String),
}

/// Extract one standalone selector field with the compiled selector and
/// JSONPath layer search results use (`CardigannDownload.match_selector/5`).
/// An absent, empty or `:root` selector reads the whole body. Only the
/// selector and `attribute` apply, as in Elixir's download resolver.
pub(crate) fn extract_standalone_selector(
    field: &FieldSpec,
    body: &str,
    ctx: &TemplateContext,
) -> StandaloneValue {
    let selector = field
        .selector
        .as_deref()
        .map(|selector| render(selector, ctx))
        .unwrap_or_default();
    if selector.is_empty() || selector == ":root" {
        return StandaloneValue::Found(body.to_owned());
    }
    let trimmed_body = body.trim();
    let is_json = (trimmed_body.starts_with('{') || trimmed_body.starts_with('['))
        && serde_json::from_str::<Value>(trimmed_body).is_ok();
    if is_json {
        let Ok(document) = serde_json::from_str::<Value>(body) else {
            return StandaloneValue::NotFound(selector);
        };
        let path = selector.strip_prefix("..").unwrap_or(&selector);
        return match json_navigate(&document, path)
            .ok()
            .and_then(|value| json_value_string(&value))
        {
            Some(value) => StandaloneValue::Found(value),
            None => StandaloneValue::NotFound(selector),
        };
    }
    let document = HtmlDocument::parse(body, std::slice::from_ref(&selector));
    let elements = match document.find(None, &selector) {
        Ok(elements) => elements,
        Err(error) => return StandaloneValue::InvalidSelector(error),
    };
    if elements.is_empty() {
        return StandaloneValue::NotFound(selector);
    }
    if let Some(attribute) = field.attribute.as_deref() {
        return StandaloneValue::Found(
            elements[0]
                .value()
                .attr(attribute)
                .map(str::to_owned)
                .unwrap_or_default(),
        );
    }
    let mut text = String::new();
    for element in elements {
        match document.text_without(element, &[]) {
            Ok(part) => text.push_str(&part),
            Err(error) => return StandaloneValue::InvalidSelector(error),
        }
    }
    StandaloneValue::Found(text)
}

// ---- Plan / Fields --------------------------------------------------------

#[derive(Debug, Clone)]
enum CompiledArg {
    Text(String),
    Row(String),
}

#[derive(Debug, Clone)]
struct CompiledFilter {
    name: String,
    args: Vec<CompiledArg>,
}

#[derive(Debug, Clone)]
struct CompiledField {
    name: String,
    selector: Option<String>,
    attribute: Option<String>,
    filters: Vec<CompiledFilter>,
    remove: Vec<String>,
    case: Option<Vec<(String, String)>>,
    optional: bool,
    default: Option<String>,
    text: Option<String>,
}

#[derive(Debug, Clone)]
struct CompiledRows {
    selector: String,
    attribute: Option<String>,
    after: usize,
    count: Option<usize>,
    count_selector: Option<String>,
    missing_attribute_equals_no_results: bool,
}

#[derive(Debug, Clone)]
struct CompiledPlan {
    rows: CompiledRows,
    selector_fields: Vec<CompiledField>,
    text_fields: Vec<CompiledField>,
    andmatch: bool,
}

impl CompiledPlan {
    /// `Result.Plan.compile/3`. `Err` is the message of the exception
    /// Elixir's plan raises on a field it cannot render to strings
    /// (`FieldSpec::compile_error`), for the first such field by name.
    fn compile(definition: &ParsedDefinition, ctx: &TemplateContext) -> Result<Self, String> {
        if let Some(message) = definition
            .search
            .fields
            .values()
            .find_map(|field| field.compile_error.clone())
        {
            return Err(message);
        }
        let rows = &definition.search.rows;
        let compiled_rows = CompiledRows {
            selector: render_static(&rows.selector, ctx),
            attribute: rows.attribute.clone(),
            after: rows.after,
            count: rows.count,
            count_selector: rows.count_selector.clone(),
            missing_attribute_equals_no_results: rows.missing_attribute_equals_no_results,
        };
        let andmatch = rows.andmatch
            || rows.filters.iter().any(|filter| filter.name == "andmatch")
            || definition
                .search
                .fields
                .values()
                .any(|field| field.filters.iter().any(|filter| filter.name == "andmatch"));

        let mut selector_fields = Vec::new();
        let mut text_fields = Vec::new();
        for (name, field) in &definition.search.fields {
            let field = compile_field(name, field, ctx);
            if field.text.is_some() {
                text_fields.push(field);
            } else {
                selector_fields.push(field);
            }
        }
        selector_fields.sort_by(|left, right| left.name.cmp(&right.name));
        text_fields.sort_by(|left, right| left.name.cmp(&right.name));
        let selector_fields = order_fields(selector_fields, selector_templates);
        let text_fields = order_fields(text_fields, |field| field.text.clone().unwrap_or_default());
        Ok(Self {
            rows: compiled_rows,
            selector_fields,
            text_fields,
            andmatch,
        })
    }

    fn declared_selectors(&self) -> Vec<String> {
        let mut selectors = vec![self.rows.selector.clone()];
        for field in self.selector_fields.iter().chain(&self.text_fields) {
            if let Some(selector) = &field.selector {
                selectors.push(selector.clone());
            }
            if let Some(case) = &field.case {
                selectors.extend(case.iter().map(|(key, _)| key.clone()));
            }
            selectors.extend(field.remove.iter().cloned());
        }
        selectors
    }
}

fn compile_field(name: &str, field: &FieldSpec, ctx: &TemplateContext) -> CompiledField {
    let case = if field.case.is_empty() {
        None
    } else {
        let mut pairs: Vec<(String, String)> = field
            .case
            .iter()
            .map(|(key, value)| (render_static(key, ctx), value.clone()))
            .collect();
        pairs.sort_by(|left, right| {
            (left.0 == "*", left.0.clone()).cmp(&(right.0 == "*", right.0.clone()))
        });
        Some(pairs)
    };
    CompiledField {
        name: name.to_owned(),
        selector: field.selector.as_deref().map(|s| render_static(s, ctx)),
        attribute: field.attribute.clone(),
        filters: field
            .filters
            .iter()
            .map(|filter| CompiledFilter {
                name: filter.name.clone(),
                args: filter
                    .args
                    .iter()
                    .map(|arg| {
                        let arg = value_to_string(arg);
                        if arg.contains("{{") && arg.contains(".Result") {
                            CompiledArg::Row(arg)
                        } else {
                            CompiledArg::Text(render_static(&arg, ctx))
                        }
                    })
                    .collect(),
            })
            .collect(),
        remove: field
            .remove
            .iter()
            .map(|selector| render_static(selector, ctx))
            .collect(),
        case,
        optional: field.optional,
        default: field.default.clone(),
        text: field.text.clone(),
    }
}

fn selector_templates(field: &CompiledField) -> String {
    let mut parts = String::new();
    let mut push = |part: &str| {
        if !part.is_empty() {
            if !parts.is_empty() {
                parts.push(' ');
            }
            parts.push_str(part);
        }
    };
    if let Some(selector) = &field.selector {
        push(selector);
    }
    if let Some(case) = &field.case {
        for (key, _) in case {
            push(key);
        }
    }
    for remove in &field.remove {
        push(remove);
    }
    for filter in &field.filters {
        for arg in &filter.args {
            match arg {
                CompiledArg::Text(text) => push(text),
                CompiledArg::Row(template) => push(template),
            }
        }
    }
    parts
}

fn result_dependencies(template: &str, names: &HashSet<String>, own: &str) -> Vec<String> {
    static RE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\.Result\.([A-Za-z0-9_]+)").ok());
    let Some(re) = RE.as_ref() else {
        return Vec::new();
    };
    let mut deps = Vec::new();
    for captures in re.captures_iter(template) {
        if let Some(name) = captures.get(1).map(|m| m.as_str()) {
            if name != own && names.contains(name) && !deps.iter().any(|dep| dep == name) {
                deps.push(name.to_owned());
            }
        }
    }
    deps
}

fn order_fields(
    fields: Vec<CompiledField>,
    templates: impl Fn(&CompiledField) -> String,
) -> Vec<CompiledField> {
    let names: HashSet<String> = fields.iter().map(|field| field.name.clone()).collect();
    let mut pending: Vec<(String, Vec<String>, CompiledField)> = fields
        .into_iter()
        .map(|field| {
            let name = field.name.clone();
            let deps = result_dependencies(&templates(&field), &names, &name);
            (name, deps, field)
        })
        .collect();
    pending.sort_by(|left, right| left.0.cmp(&right.0));

    let mut done = HashSet::new();
    let mut ordered = Vec::new();
    while !pending.is_empty() {
        let (ready, blocked): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .partition(|(_, deps, _)| deps.iter().all(|dep| done.contains(dep)));
        if ready.is_empty() {
            ordered.extend(blocked.into_iter().map(|(_, _, field)| field));
            break;
        }
        for (name, _, _) in &ready {
            done.insert(name.clone());
        }
        ordered.extend(ready.into_iter().map(|(_, _, field)| field));
        pending = blocked;
    }
    ordered
}

fn render_static(value: &str, ctx: &TemplateContext) -> String {
    if value.contains("{{") && !value.contains(".Result") {
        render(value, ctx)
    } else {
        value.to_owned()
    }
}

fn render_row_template(value: &str, ctx: &TemplateContext) -> String {
    if value.contains("{{") && value.contains(".Result") {
        render(value, ctx)
    } else {
        value.to_owned()
    }
}

fn with_result(ctx: &TemplateContext, values: &BTreeMap<String, String>) -> TemplateContext {
    let mut out = ctx.clone();
    out.result = values.clone();
    out
}

fn apply_compiled_filters(
    mut value: String,
    field: &CompiledField,
    ctx: &TemplateContext,
) -> String {
    for filter in &field.filters {
        let args: Vec<String> = filter
            .args
            .iter()
            .map(|arg| match arg {
                CompiledArg::Text(text) => text.clone(),
                CompiledArg::Row(template) => render_row_template(template, ctx),
            })
            .collect();
        value = filters::apply(&filter.name, &args, &value);
    }
    value
}

fn default_value(field: &CompiledField, ctx: &TemplateContext) -> Option<String> {
    if field.optional {
        field
            .default
            .as_ref()
            .map(|default| apply_compiled_filters(default.clone(), field, ctx))
    } else {
        None
    }
}

fn extract_row<Row>(
    row: &Row,
    plan: &CompiledPlan,
    ctx: &TemplateContext,
    mut lookup: impl FnMut(
        &Row,
        &CompiledField,
        &TemplateContext,
    ) -> Result<Option<String>, IndexerError>,
) -> Result<BTreeMap<String, String>, IndexerError> {
    let mut values = BTreeMap::new();
    for field in &plan.selector_fields {
        let row_ctx = with_result(ctx, &values);
        let value = match lookup(row, field, &row_ctx)? {
            Some(raw) => Some(apply_compiled_filters(raw, field, &row_ctx)),
            None => default_value(field, &row_ctx),
        };
        if let Some(value) = value {
            values.insert(field.name.clone(), value);
        }
    }
    for field in &plan.text_fields {
        let row_ctx = with_result(ctx, &values);
        if let Some(text) = field.text.as_deref() {
            if let Some(rendered) = try_render(text, &row_ctx) {
                let value = apply_compiled_filters(rendered.trim().to_owned(), field, &row_ctx);
                values.insert(field.name.clone(), value);
            }
        }
    }
    combine_compound_fields(&mut values);
    Ok(values)
}

fn combine_compound_fields(values: &mut BTreeMap<String, String>) {
    if !present(values, "title").is_some() {
        let title = match (
            present(values, "title_default").cloned(),
            present(values, "title_optional").cloned(),
        ) {
            (Some(default), Some(optional)) => {
                if default.contains("...") {
                    Some(optional)
                } else {
                    Some(default)
                }
            }
            (Some(default), None) => Some(default),
            (None, Some(optional)) => Some(optional),
            (None, None) => None,
        };
        if let Some(title) = title {
            values.insert("title".to_owned(), title);
            values.remove("title_default");
            values.remove("title_optional");
        }
    }
    if present(values, "download").is_none() {
        for fallback in ["download2", "magnet"] {
            if let Some(value) = present(values, fallback).cloned() {
                values.insert("download".to_owned(), value);
                values.remove(fallback);
                break;
            }
        }
    }
}

fn present<'a>(values: &'a BTreeMap<String, String>, key: &str) -> Option<&'a String> {
    values.get(key).filter(|value| !value.is_empty())
}

// ---- HTML -----------------------------------------------------------------

fn html_selector_error(message: impl Into<String>, indexer_name: &str) -> IndexerError {
    IndexerError::search_failed(format!(
        "Invalid selector in the {indexer_name} definition: {}",
        message.into()
    ))
}

fn extract_html_rows(
    plan: &CompiledPlan,
    body: &str,
    ctx: &TemplateContext,
    indexer_name: &str,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let selectors = plan.declared_selectors();
    let document = HtmlDocument::parse(body, &selectors);
    let found = document
        .find(None, &plan.rows.selector)
        .map_err(|error| html_selector_error(error, indexer_name))?;
    let rows: Vec<ElementRef<'_>> = found
        .into_iter()
        .filter(|row| {
            if plan.rows.missing_attribute_equals_no_results {
                plan.rows
                    .attribute
                    .as_deref()
                    .is_some_and(|attr| row.value().attr(attr).is_some())
            } else {
                true
            }
        })
        .skip(plan.rows.after)
        .take(plan.rows.count.unwrap_or(usize::MAX))
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let values = extract_row(&row, plan, ctx, |row, field, row_ctx| {
            html_lookup(&document, *row, field, row_ctx, indexer_name)
        })?;
        out.push(values);
    }
    Ok(out)
}

fn rendered_remove(field: &CompiledField, ctx: &TemplateContext) -> Vec<String> {
    field
        .remove
        .iter()
        .map(|selector| render_row_template(selector, ctx))
        .collect()
}

fn html_lookup(
    document: &HtmlDocument,
    row: ElementRef<'_>,
    field: &CompiledField,
    ctx: &TemplateContext,
    indexer_name: &str,
) -> Result<Option<String>, IndexerError> {
    if field.case.is_some() {
        html_case_value(document, row, field, ctx, indexer_name)
    } else {
        html_raw_value(document, row, field, ctx, indexer_name)
    }
}

fn html_raw_value(
    document: &HtmlDocument,
    row: ElementRef<'_>,
    field: &CompiledField,
    ctx: &TemplateContext,
    indexer_name: &str,
) -> Result<Option<String>, IndexerError> {
    let remove = rendered_remove(field, ctx);
    let selector = field.selector.as_deref().unwrap_or("");
    let selector = render_row_template(selector, ctx);
    let selector = selector.trim();
    let element = if selector.is_empty() || selector == "." {
        Some(row)
    } else {
        document
            .find_with_remove(row, selector, &remove)
            .map_err(|error| html_selector_error(error, indexer_name))?
            .into_iter()
            .next()
    };
    let Some(element) = element else {
        return Ok(None);
    };
    if let Some(attribute) = field.attribute.as_deref() {
        return Ok(element
            .value()
            .attr(attribute)
            .map(|value| value.trim().to_owned()));
    }
    let text = document
        .text_without(element, &remove)
        .map_err(|error| html_selector_error(error, indexer_name))?;
    Ok(Some(text.trim().to_owned()))
}

fn html_case_value(
    document: &HtmlDocument,
    row: ElementRef<'_>,
    field: &CompiledField,
    ctx: &TemplateContext,
    indexer_name: &str,
) -> Result<Option<String>, IndexerError> {
    let remove = rendered_remove(field, ctx);
    let selector = field.selector.as_deref().unwrap_or("");
    let selector = render_row_template(selector, ctx);
    let selector = selector.trim();
    let scope = if selector.is_empty() {
        vec![row]
    } else {
        document
            .find_with_remove(row, selector, &remove)
            .map_err(|error| html_selector_error(error, indexer_name))?
    };
    if scope.is_empty() {
        return Ok(None);
    }
    let Some(cases) = field.case.as_ref() else {
        return Ok(None);
    };
    for (key, mapped) in cases {
        let key = render_row_template(key, ctx);
        if key == "*" {
            return Ok(Some(mapped.clone()));
        }
        for scope_element in &scope {
            let matches = document
                .find_with_remove(*scope_element, &key, &remove)
                .map_err(|error| html_selector_error(error, indexer_name))?;
            if !matches.is_empty() {
                return Ok(Some(mapped.clone()));
            }
        }
    }
    Ok(None)
}

// ---- JSON -----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonPathError {
    PathNotFound,
    InvalidPath,
}

fn navigate_ref<'a>(json: &'a Value, selector: &str) -> Result<&'a Value, JsonPathError> {
    if selector == "$" || selector == "$." {
        return Ok(json);
    }
    let path = selector.strip_prefix("$.").unwrap_or(selector);
    let parts: Vec<&str> = path.split('.').collect();
    navigate_parts(json, &parts)
}

fn navigate_parts<'a>(value: &'a Value, parts: &[&str]) -> Result<&'a Value, JsonPathError> {
    let Some((key, rest)) = parts.split_first() else {
        return Ok(value);
    };
    match value {
        Value::Object(map) => match parse_bracket_access(key) {
            BracketAccess::Index { base, index } => {
                let Some(Value::Array(items)) = map.get(&base).filter(|v| !v.is_null()) else {
                    return Err(JsonPathError::PathNotFound);
                };
                let item = item_at(items, index).ok_or(JsonPathError::PathNotFound)?;
                if item.is_null() {
                    return Err(JsonPathError::PathNotFound);
                }
                navigate_parts(item, rest)
            }
            BracketAccess::Quoted(quoted) => {
                let Some(value) = map.get(&quoted).filter(|v| !v.is_null()) else {
                    return Err(JsonPathError::PathNotFound);
                };
                navigate_parts(value, rest)
            }
            BracketAccess::Plain => {
                let Some(value) = map.get(*key).filter(|v| !v.is_null()) else {
                    return Err(JsonPathError::PathNotFound);
                };
                navigate_parts(value, rest)
            }
        },
        Value::Array(items) => {
            let Ok(index) = key.parse::<i64>() else {
                return Err(JsonPathError::InvalidPath);
            };
            let item = item_at(items, index).ok_or(JsonPathError::PathNotFound)?;
            if item.is_null() {
                return Err(JsonPathError::PathNotFound);
            }
            navigate_parts(item, rest)
        }
        _ => Err(JsonPathError::InvalidPath),
    }
}

fn item_at(items: &[Value], index: i64) -> Option<&Value> {
    let index = if index < 0 {
        i64::try_from(items.len()).ok()? + index
    } else {
        index
    };
    usize::try_from(index).ok().and_then(|i| items.get(i))
}

enum BracketAccess {
    Index { base: String, index: i64 },
    Quoted(String),
    Plain,
}

fn parse_bracket_access(key: &str) -> BracketAccess {
    if let Some(stripped) = key.strip_suffix(']') {
        if let Some(open) = stripped.rfind('[') {
            let base = &stripped[..open];
            let inner = &stripped[open + 1..];
            if !base.is_empty() && !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(index) = inner.parse::<i64>() {
                    return BracketAccess::Index {
                        base: base.to_owned(),
                        index,
                    };
                }
            }
            if base.is_empty() {
                let bytes = inner.as_bytes();
                if bytes.len() >= 2 {
                    let quote = bytes[0];
                    if (quote == b'"' || quote == b'\'') && bytes[bytes.len() - 1] == quote {
                        let quoted = &inner[1..inner.len() - 1];
                        if !quoted.is_empty() {
                            return BracketAccess::Quoted(quoted.to_owned());
                        }
                    }
                }
            }
        }
    }
    BracketAccess::Plain
}

pub(crate) fn json_navigate(value: &Value, selector: &str) -> Result<Value, String> {
    navigate_ref(value, selector)
        .cloned()
        .map_err(|error| match error {
            JsonPathError::PathNotFound => format!("path_not_found: {selector}"),
            JsonPathError::InvalidPath => format!("invalid_path: {selector}"),
        })
}

pub(crate) fn json_value_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn extract_json_rows(
    plan: &CompiledPlan,
    body: &str,
    ctx: &TemplateContext,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let document: Value = serde_json::from_str(body)
        .map_err(|error| IndexerError::search_failed(format!("Invalid JSON: {error}")))?;
    if let Some(count_selector) = &plan.rows.count_selector {
        if json_reports_no_results(&document, count_selector) {
            return Ok(Vec::new());
        }
    }
    let rows_value = match navigate_ref(&document, &plan.rows.selector) {
        Ok(value) => value,
        Err(JsonPathError::PathNotFound) => return Ok(Vec::new()),
        Err(JsonPathError::InvalidPath) => {
            return Err(IndexerError::search_failed(format!(
                "JSON row selector {:?} does not apply to the response: invalid_path",
                plan.rows.selector
            )));
        }
    };
    let attribute = plan
        .rows
        .attribute
        .as_deref()
        .filter(|attr| !attr.is_empty());
    let mut rows: Vec<Value> = match rows_value {
        Value::Array(items) => match attribute {
            Some(attribute) => expand_json_attribute(items, attribute),
            None => items
                .iter()
                .filter(|item| item.is_object())
                .cloned()
                .collect(),
        },
        Value::Object(_) => vec![rows_value.clone()],
        _ => Vec::new(),
    };
    rows = rows
        .into_iter()
        .skip(plan.rows.after)
        .take(plan.rows.count.unwrap_or(usize::MAX))
        .collect();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let values = extract_row(&row, plan, ctx, |row, field, row_ctx| {
            let lookup = if field.case.is_some() {
                json_case_value(row, field, row_ctx)
            } else {
                json_raw_value(row, field, row_ctx)
            };
            Ok(lookup)
        })?;
        out.push(values);
    }
    Ok(out)
}

fn expand_json_attribute(items: &[Value], attribute: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for item in items {
        let Some(parent) = item.as_object() else {
            continue;
        };
        match parent.get(attribute) {
            Some(Value::Array(sub_items)) => {
                for sub in sub_items {
                    if let Some(map) = sub.as_object() {
                        let mut cloned = map.clone();
                        cloned.insert("__parent".to_owned(), Value::Object(parent.clone()));
                        out.push(Value::Object(cloned));
                    }
                }
            }
            Some(Value::Object(sub_item)) => {
                let mut cloned = sub_item.clone();
                cloned.insert("__parent".to_owned(), Value::Object(parent.clone()));
                out.push(Value::Object(cloned));
            }
            _ => out.push(Value::Object(parent.clone())),
        }
    }
    out
}

fn json_raw_value(row: &Value, field: &CompiledField, ctx: &TemplateContext) -> Option<String> {
    let selector = field.selector.as_deref()?;
    let selector = render_row_template(selector, ctx);
    if let Some(parent_selector) = selector.strip_prefix("..") {
        let parent = row.get("__parent")?;
        return parent.get(parent_selector).and_then(json_value_string);
    }
    if let Some(value) = row.get(&selector) {
        return json_value_string(value);
    }
    if selector.contains('.') {
        if let Ok(value) = navigate_ref(row, &selector) {
            return json_value_string(value);
        }
    }
    None
}

fn json_case_value(row: &Value, field: &CompiledField, ctx: &TemplateContext) -> Option<String> {
    let value = json_raw_value(row, field, ctx);
    let cases = field.case.as_ref()?;
    for (key, mapped) in cases {
        let key = render_row_template(key, ctx);
        if key == "*" || value.as_deref() == Some(key.as_str()) {
            return Some(mapped.clone());
        }
    }
    None
}

fn json_reports_no_results(document: &Value, selector: &str) -> bool {
    let path = json_count_path(selector);
    let Ok(value) = navigate_ref(document, &path) else {
        return false;
    };
    match value {
        Value::Number(number) => number.as_i64().is_some_and(|number| number < 1),
        Value::String(text) => text.trim().parse::<i64>().is_ok_and(|number| number < 1),
        _ => false,
    }
}

fn json_count_path(selector: &str) -> String {
    if let Some(rest) = selector.strip_prefix("$[") {
        if let Some(close) = rest.find(']') {
            let digits = &rest[..close];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return format!("$.{digits}{}", &rest[close + 1..]);
            }
        }
    }
    selector.to_owned()
}

// ---- XML ------------------------------------------------------------------

#[derive(Debug, Clone)]
struct XmlStep {
    name: String,
    attr_match: Option<(String, String)>,
}

fn parse_xml_step(raw: &str) -> XmlStep {
    let raw = raw.trim();
    if let (Some(open), Some(close)) = (raw.find('['), raw.rfind(']')) {
        let name = raw[..open].trim().to_owned();
        let predicate = raw[open + 1..close].trim();
        XmlStep {
            name: if name.is_empty() {
                "*".to_owned()
            } else {
                name
            },
            attr_match: parse_xml_predicate(predicate),
        }
    } else {
        XmlStep {
            name: raw.to_owned(),
            attr_match: None,
        }
    }
}

fn parse_xml_predicate(predicate: &str) -> Option<(String, String)> {
    let predicate = predicate.trim_start_matches('@');
    let (name, value) = predicate.split_once('=')?;
    let value = value.trim().trim_matches(['"', '\'']).to_owned();
    Some((name.trim().to_owned(), value))
}

fn xml_attr(node: roxmltree::Node<'_, '_>, name: &str) -> Option<String> {
    node.attributes()
        .find(|attr| attr.name() == name || attr.name().rsplit(':').next() == Some(name))
        .map(|attr| attr.value().to_owned())
}

fn xml_step_matches(node: roxmltree::Node<'_, '_>, step: &XmlStep) -> bool {
    let local = step.name.rsplit(':').next().unwrap_or(&step.name);
    let name_matches = step.name == "*" || node.tag_name().name() == local;
    if !name_matches {
        return false;
    }
    match &step.attr_match {
        Some((attr, value)) => xml_attr(node, attr).is_some_and(|found| found == *value),
        None => true,
    }
}

fn xml_steps(selector: &str) -> Vec<XmlStep> {
    selector
        .split('/')
        .filter(|part| !part.trim().is_empty())
        .map(parse_xml_step)
        .collect()
}

fn xml_field_nodes<'a, 'input>(
    row: roxmltree::Node<'a, 'input>,
    selector: &str,
) -> Vec<roxmltree::Node<'a, 'input>> {
    let selector = selector.trim();
    if selector == "." {
        return vec![row];
    }
    let fixed = if selector.starts_with('[') {
        format!("*{selector}")
    } else {
        selector.to_owned()
    };
    let steps = xml_steps(&fixed);
    if steps.is_empty() {
        return vec![row];
    }
    let mut current = vec![row];
    for step in &steps {
        let mut next = Vec::new();
        for node in current {
            next.extend(
                node.children()
                    .filter(|child| child.is_element() && xml_step_matches(*child, step)),
            );
        }
        current = next;
    }
    if current.is_empty() && steps.len() == 1 {
        let name = steps[0].name.as_str();
        if steps[0].attr_match.is_none() && is_xml_name(name) {
            current.extend(
                row.children()
                    .filter(|child| child.is_element() && child.tag_name().name() == name),
            );
        }
    }
    current
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'))
}

fn xml_node_text(node: roxmltree::Node<'_, '_>) -> String {
    let direct: String = node
        .children()
        .filter(|child| child.is_text())
        .filter_map(|child| child.text())
        .collect();
    direct.trim().to_owned()
}

fn xml_raw_value(
    row: roxmltree::Node<'_, '_>,
    field: &CompiledField,
    ctx: &TemplateContext,
) -> Option<String> {
    let selector = field.selector.as_deref()?;
    let selector = render_row_template(selector, ctx);
    let nodes = xml_field_nodes(row, &selector);
    if field
        .attribute
        .as_deref()
        .is_some_and(|attribute| !attribute.is_empty())
    {
        let attribute = field.attribute.as_deref().unwrap_or("");
        let value = nodes
            .iter()
            .find_map(|node| xml_attr(*node, attribute))
            .filter(|value| !value.is_empty())
            .map(|value| value.trim().to_owned());
        if value.is_some() {
            return value;
        }
        if is_xml_name(selector.trim()) {
            let name = selector.trim();
            return row
                .children()
                .find(|child| child.is_element() && child.tag_name().name() == name)
                .and_then(|node| xml_attr(node, attribute))
                .filter(|value| !value.is_empty())
                .map(|value| value.trim().to_owned());
        }
        return None;
    }
    let text = nodes
        .first()
        .map(|node| xml_node_text(*node))
        .filter(|text| !text.is_empty());
    if text.is_some() {
        return text;
    }
    if is_xml_name(selector.trim()) {
        let name = selector.trim();
        return row
            .children()
            .find(|child| child.is_element() && child.tag_name().name() == name)
            .map(xml_node_text)
            .filter(|text| !text.is_empty());
    }
    None
}

fn xml_step_present(row: roxmltree::Node<'_, '_>, selector: &str, key: &str) -> bool {
    let selector = selector.trim();
    let key = key.trim();
    if key.is_empty() {
        return false;
    }
    let key_steps = if key.starts_with('[') {
        xml_steps(&format!("*{key}"))
    } else {
        xml_steps(key)
    };
    let Some((first_step, rest_steps)) = key_steps.split_first() else {
        return false;
    };
    let scopes: Vec<_> = if selector.is_empty() {
        vec![row]
    } else {
        xml_field_nodes(row, selector)
    };
    for scope in scopes {
        let mut current: Vec<_> = if selector.is_empty() {
            scope
                .descendants()
                .filter(|node| {
                    node.is_element()
                        && node.id() != scope.id()
                        && xml_step_matches(*node, first_step)
                })
                .collect()
        } else {
            scope
                .children()
                .filter(|node| node.is_element() && xml_step_matches(*node, first_step))
                .collect()
        };
        for step in rest_steps {
            let mut next = Vec::new();
            for node in current {
                next.extend(
                    node.children()
                        .filter(|child| child.is_element() && xml_step_matches(*child, step)),
                );
            }
            current = next;
        }
        if !current.is_empty() {
            return true;
        }
    }
    false
}

fn xml_case_value(
    row: roxmltree::Node<'_, '_>,
    field: &CompiledField,
    ctx: &TemplateContext,
) -> Option<String> {
    let selector = field.selector.as_deref().unwrap_or("");
    let selector = render_row_template(selector, ctx);
    let cases = field.case.as_ref()?;
    for (key, mapped) in cases {
        let key = render_row_template(key, ctx);
        if key == "*" {
            return Some(mapped.clone());
        }
        if let Some(needle) = xml_contains_needle(&key) {
            if let Some(raw) = xml_raw_value(row, field, ctx) {
                if raw.to_lowercase().contains(&needle.to_lowercase()) {
                    return Some(mapped.clone());
                }
            }
            continue;
        }
        if let Some(raw) = xml_raw_value(row, field, ctx) {
            if raw == key {
                return Some(mapped.clone());
            }
        }
        if xml_step_present(row, &selector, &key) {
            return Some(mapped.clone());
        }
    }
    None
}

fn xml_contains_needle(key: &str) -> Option<String> {
    static RE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"^:contains\(\s*['"]([^'"]*)['"]\s*\)$"#).ok());
    let re = RE.as_ref()?;
    re.captures(key)
        .and_then(|captures| captures.get(1))
        .map(|m| m.as_str().to_owned())
}

fn extract_xml_rows(
    plan: &CompiledPlan,
    body: &str,
    ctx: &TemplateContext,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let document = roxmltree::Document::parse(body)
        .map_err(|error| IndexerError::search_failed(format!("XML parse error: {error}")))?;
    let root = document.root();
    let rows = xml_rows(root, &plan.rows.selector);
    let rows = rows
        .into_iter()
        .skip(plan.rows.after)
        .take(plan.rows.count.unwrap_or(usize::MAX))
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let values = extract_row(&row, plan, ctx, |row, field, row_ctx| {
            let lookup = if field.case.is_some() {
                xml_case_value(*row, field, row_ctx)
            } else {
                xml_raw_value(*row, field, row_ctx)
            };
            Ok(lookup)
        })?;
        out.push(values);
    }
    Ok(out)
}

fn xml_rows<'a, 'input>(
    root: roxmltree::Node<'a, 'input>,
    selector: &str,
) -> Vec<roxmltree::Node<'a, 'input>> {
    let selector = selector.trim();
    let selector = selector.replace(" > ", "/");
    let selector = selector.replace(' ', "");
    let selector = xml_css_attrs_to_steps(&selector);
    if selector.is_empty() {
        return vec![root];
    }
    let steps = xml_steps(&selector);
    if steps.is_empty() {
        return vec![root];
    }
    let mut current: Vec<_> = root
        .descendants()
        .filter(|node| node.is_element() && xml_step_matches(*node, &steps[0]))
        .collect();
    for step in steps.iter().skip(1) {
        let mut next = Vec::new();
        for node in current {
            next.extend(
                node.children()
                    .filter(|child| child.is_element() && xml_step_matches(*child, step)),
            );
        }
        current = next;
    }
    current
}

fn xml_css_attrs_to_steps(selector: &str) -> String {
    static LEADING_BRACKET: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(^|/)\[").ok());
    static PRESENCE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"\[([A-Za-z_][\w:.-]*)\]").ok());
    static EQUALITY: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#"\[([A-Za-z_][\w:.-]*)=(?:"([^"]*)"|'([^']*)'|([^\]"']*))\]"#).ok()
    });
    let mut out = selector.to_owned();
    if let Some(re) = LEADING_BRACKET.as_ref() {
        out = re.replace_all(&out, "${1}*[").into_owned();
    }
    if let Some(re) = EQUALITY.as_ref() {
        out = re
            .replace_all(&out, |captures: &regex::Captures<'_>| {
                let name = captures.get(1).map(|m| m.as_str()).unwrap_or("");
                let value = captures
                    .get(2)
                    .or_else(|| captures.get(3))
                    .or_else(|| captures.get(4))
                    .map(|m| m.as_str())
                    .unwrap_or("");
                format!("[@{name}='{value}']")
            })
            .into_owned();
    }
    if let Some(re) = PRESENCE.as_ref() {
        out = re.replace_all(&out, "[@$1]").into_owned();
    }
    out
}

// ---- Transform ----

/// Compound fields (`Cardigann.Result.Fields`), for rows built without the
/// plan (defensive: extraction already folds them).
fn fold_compound_fields(row: &mut BTreeMap<String, String>) {
    if !row.get("title").is_some_and(|t| !t.is_empty()) {
        let default = row.get("title_default").cloned().filter(|v| !v.is_empty());
        let optional = row.get("title_optional").cloned().filter(|v| !v.is_empty());
        let title = match (default, optional) {
            (Some(def), Some(opt)) => {
                if def.contains("...") {
                    Some(opt)
                } else {
                    Some(def)
                }
            }
            (Some(def), None) => Some(def),
            (None, Some(opt)) => Some(opt),
            (None, None) => None,
        };
        if let Some(title) = title {
            row.insert("title".to_owned(), title);
        }
        row.remove("title_default");
        row.remove("title_optional");
    }
    if !row.get("download").is_some_and(|v| !v.is_empty()) {
        for fallback in ["download2", "magnet"] {
            if let Some(value) = row.get(fallback).cloned().filter(|v| !v.is_empty()) {
                row.insert("download".to_owned(), value);
                row.remove(fallback);
                break;
            }
        }
    }
}

fn transform_row(
    mut row: BTreeMap<String, String>,
    definition: &ParsedDefinition,
    indexer_name: &str,
    base_url: &str,
) -> Option<SearchResult> {
    fold_compound_fields(&mut row);

    let title = row.get("title").cloned().filter(|v| !v.is_empty())?;
    let raw_size = row.get("size").cloned().unwrap_or_else(|| "0".to_owned());
    let size = parse_size_with_title_fallback(&raw_size, &title);
    let seeders = row
        .get("seeders")
        .map_or(0, |v| parse_integer(v).unwrap_or(0));
    let leechers = row
        .get("leechers")
        .map_or(0, |v| parse_integer(v).unwrap_or(0));

    let download_field = row
        .get("download")
        .cloned()
        .filter(|v| !v.is_empty())
        .map(|v| resolve_url(base_url, &v));
    let infohash = row.get("infohash").cloned().filter(|h| h.len() >= 32);
    let (download_url, source_download_url) = match (&infohash, &download_field) {
        (Some(hash), Some(source)) => match build_magnet(Some(hash), Some(&title)) {
            Some(magnet) => (
                magnet.clone(),
                if source.as_str() == magnet.as_str() {
                    None
                } else {
                    Some(source.clone())
                },
            ),
            None => (source.clone(), None),
        },
        (Some(hash), None) => (build_magnet(Some(hash), Some(&title))?, None),
        (None, Some(source)) => (source.clone(), None),
        (None, None) => return None,
    };
    let info_url = row
        .get("details")
        .filter(|v| !v.is_empty())
        .map(|v| resolve_url(base_url, v));
    let category = map_category(&row, definition);
    let published_at = row.get("date").and_then(|v| parse_date(v));
    let tmdb_id = row
        .get("tmdbid")
        .and_then(|v| parse_integer(v))
        .filter(|v| *v != 0)
        .and_then(|v| i32::try_from(v).ok());
    let imdb_id = row.get("imdbid").cloned().filter(|v| !v.is_empty());
    let protocol = detect_download_protocol(&download_url);
    let guid = download_field.unwrap_or_else(|| download_url.clone());
    let terms = filters::row_terms(&row);
    let terms = match (terms, definition.private()) {
        (Some(mut terms), Some(private)) => {
            terms.private = Some(private);
            Some(terms)
        }
        (None, Some(private)) => Some(TrackerTerms {
            private: Some(private),
            ..TrackerTerms::default()
        }),
        (terms, None) => terms,
    };

    let mut result = SearchResult::new(
        title.clone(),
        size,
        Some(seeders),
        Some(leechers),
        download_url,
        indexer_name,
    );
    result.info_url = info_url;
    result.category = category;
    result.published_at = published_at;
    result.quality = Some(mydia_quality::parse_release_quality(&title));
    result.tmdb_id = tmdb_id;
    result.imdb_id = imdb_id;
    result.download_protocol = Some(protocol.to_owned());
    result.guid = Some(guid);
    result.metadata = source_download_url.map(|url| SearchResultMetadata {
        source_download_url: Some(url),
        ..SearchResultMetadata::default()
    });
    result.terms = terms;
    Some(result)
}

fn map_category(row: &BTreeMap<String, String>, definition: &ParsedDefinition) -> Option<i32> {
    let mappings = &definition.caps.category_mappings;
    let raw = row.get("category").map(String::as_str).unwrap_or("").trim();
    let mapped = if raw.is_empty() {
        None
    } else if !mappings.is_empty() {
        // Prowlarr splits the value and keeps every category; a result here
        // holds one, so the first mapped one it is.
        raw.split(',')
            .find_map(|site| map_site_category_to_torznab(site.trim(), mappings))
            .or_else(|| Some(i32::try_from(parse_integer(raw).unwrap_or(0)).unwrap_or(0)))
    } else {
        Some(i32::try_from(parse_integer(raw).unwrap_or(0)).unwrap_or(0))
    };
    match mapped {
        Some(category) if category > 0 => Some(category),
        unmapped => {
            map_site_category_desc_to_torznab(row.get("categorydesc").map(String::as_str), mappings)
                .or(unmapped)
        }
    }
}

fn resolve_url(base_url: &str, value: &str) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    if let Ok(base) = url::Url::parse(base_url)
        && let Ok(joined) = base.join(value)
    {
        return joined.to_string();
    }
    if value.starts_with("http://") || value.starts_with("https://") || value.starts_with("magnet:")
    {
        value.to_owned()
    } else {
        format!(
            "{}/{}",
            base_url.trim_end_matches('/'),
            value.trim_start_matches('/')
        )
    }
}

fn detect_download_protocol(url: &str) -> &'static str {
    if url.starts_with("magnet:") || url.contains(".torrent") {
        "torrent"
    } else if url.contains("nzb") {
        "nzb"
    } else {
        "torrent"
    }
}

fn parse_integer(value: &str) -> Option<i64> {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        Some(0)
    } else {
        digits.parse().ok()
    }
}

fn parse_size_with_title_fallback(raw_size: &str, title: &str) -> i64 {
    let parsed = parse_size(raw_size);
    if parsed == 0 {
        parse_size_from_title(title).unwrap_or(0)
    } else {
        parsed
    }
}

fn parse_size_from_title(title: &str) -> Option<i64> {
    static RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r"(?i)([\d,]+(?:\.\d+)?)\s*(tib|tb|gib|gb|mib|mb|kib|kb)").ok()
    });
    let re = RE.as_ref()?;
    let caps = re.captures(title)?;
    Some(parse_size(caps.get(0)?.as_str()))
}

fn parse_size(raw: &str) -> i64 {
    let number: String = raw
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    let normalized = if number.is_empty() {
        "0".to_owned()
    } else {
        let replaced = number.replace(',', ".");
        let parts: Vec<&str> = replaced.split('.').collect();
        if parts.len() <= 2 {
            replaced
        } else {
            let suffix = parts.last().copied().unwrap_or("");
            let prefix = parts[..parts.len() - 1].concat();
            format!("{prefix}.{suffix}")
        }
    };
    let value: f64 = normalized.parse().unwrap_or(0.0);
    let unit: String = raw
        .chars()
        .filter(|c| c.is_alphabetic())
        .collect::<String>()
        .replace('i', "")
        .to_lowercase();
    let steps = if unit.contains("kb") {
        1
    } else if unit.contains("mb") {
        2
    } else if unit.contains("gb") {
        3
    } else if unit.contains("tb") {
        4
    } else {
        0
    };
    let mut scaled = value;
    for _ in 0..steps {
        scaled *= 1024.0;
    }
    scaled as i64
}

fn parse_date(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        let seconds: i64 = trimmed.parse().ok()?;
        return DateTime::from_timestamp(seconds, 0);
    }
    if trimmed.to_lowercase().contains("now") {
        return Some(Utc::now());
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%d.%m.%Y %H:%M",
        "%d.%m.%Y",
        "%Y-%m-%d",
        "%b %d, %Y",
        "%d %b %Y",
    ] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Some(dt.and_utc());
        }
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, fmt) {
            return date.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc());
        }
    }
    None
}
