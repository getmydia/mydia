//! Cardigann result parsing over HTML, JSON and XML
//! (`CardigannResultParser` + `Cardigann.Result.Pipeline`/`Transform`).
//!
//! SIMPLIFIED(cardigann): HTML selectors use the `scraper` CSS engine with
//! `:contains(...)` pre-filtering; `:has(...)` and some selector extensions
//! depend on what `scraper` supports. JSON supports simple dotted paths,
//! `[*]`/wildcards, array indices and `..parent`; full JSONPath expressions
//! and `case` element-presence checks are approximated. XML supports the
//! child/descendant paths, namespace-insensitive local names and attribute
//! predicates definitions use. `.Result` templates are evaluated against
//! fields extracted so far.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::Value;

use crate::adapters::prowlarr::build_magnet;
use crate::category::{map_site_category_desc_to_torznab, map_site_category_to_torznab};
use crate::error::IndexerError;
use crate::model::{SearchResult, SearchResultMetadata, TrackerTerms};

use super::template::{TemplateContext, render};
use super::{FieldSpec, FilterSpec, ParsedDefinition, SearchPath, filters, value_to_string};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Html,
    Json,
    Xml,
}

/// Parse a search response body into normalized results.
#[allow(clippy::too_many_arguments, reason = "mirrors Elixir's parse context")]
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
    let rows = match format {
        Format::Html => extract_html_rows(definition, body, ctx)?,
        Format::Json => extract_json_rows(definition, body, ctx)?,
        Format::Xml => extract_xml_rows(definition, body, ctx)?,
    };
    let rows = apply_andmatch(rows, definition, ctx);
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
    if lower.starts_with("<?xml")
        || lower.starts_with("<rss")
        || lower.starts_with("<torrents")
        || lower.starts_with("<feed")
    {
        return Format::Xml;
    }
    Format::Html
}

fn apply_andmatch(
    rows: Vec<BTreeMap<String, String>>,
    definition: &ParsedDefinition,
    ctx: &TemplateContext,
) -> Vec<BTreeMap<String, String>> {
    let declares = definition.search.rows.andmatch
        || definition
            .search
            .rows
            .filters
            .iter()
            .any(|f| f.name == "andmatch")
        || definition
            .search
            .fields
            .values()
            .any(|f| f.filters.iter().any(|filter| filter.name == "andmatch"));
    if !declares {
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

fn field_order(fields: &BTreeMap<String, FieldSpec>) -> (Vec<String>, Vec<String>) {
    let mut selector_fields = Vec::new();
    let mut text_fields = Vec::new();
    for (name, field) in fields {
        if field.text.is_some() {
            text_fields.push(name.clone());
        } else {
            selector_fields.push(name.clone());
        }
    }
    (selector_fields, text_fields)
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

fn default_value(field: &FieldSpec, ctx: &TemplateContext) -> Option<String> {
    if field.optional {
        field.default.as_ref().map(|d| render(d, ctx))
    } else {
        None
    }
}

pub(crate) fn html_selector(selector: &str) -> Result<(Selector, Vec<String>), String> {
    static CONTAINS_RE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#":contains\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)"#).ok());
    let mut needles = Vec::new();
    let cleaned = if let Some(re) = CONTAINS_RE.as_ref() {
        re.replace_all(selector, |caps: &regex::Captures<'_>| {
            let needle = caps
                .get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .map(|m| m.as_str().trim().to_owned())
                .unwrap_or_default();
            needles.push(needle);
            String::new()
        })
        .into_owned()
    } else {
        selector.to_owned()
    };
    let mut cleaned = cleaned.trim().to_owned();
    if cleaned.starts_with('>') {
        cleaned = format!(":scope {cleaned}");
    }
    if cleaned.is_empty() {
        "*".clone_into(&mut cleaned);
    }
    let parsed =
        Selector::parse(&cleaned).map_err(|e| format!("Invalid selector `{selector}`: {e}"))?;
    Ok((parsed, needles))
}

pub(crate) fn html_matches_needles(element: &ElementRef<'_>, needles: &[String]) -> bool {
    if needles.is_empty() {
        return true;
    }
    let text = element.text().collect::<String>().to_lowercase();
    needles
        .iter()
        .all(|needle| text.contains(&needle.to_lowercase()))
}

fn extract_html_rows(
    definition: &ParsedDefinition,
    body: &str,
    ctx: &TemplateContext,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let document = Html::parse_document(body);
    let rendered_selector = render(&definition.search.rows.selector, ctx);
    let (row_selector, row_needles) =
        html_selector(&rendered_selector).map_err(IndexerError::ParseError)?;
    let rows: Vec<ElementRef<'_>> = document
        .select(&row_selector)
        .filter(|element| html_matches_needles(element, &row_needles))
        .collect();
    let rows = rows
        .into_iter()
        .skip(definition.search.rows.after)
        .take(definition.search.rows.count.unwrap_or(usize::MAX))
        .collect::<Vec<_>>();
    let (selector_fields, text_fields) = field_order(&definition.search.fields);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = BTreeMap::new();
        let passes = definition.search.fields.len().max(1);
        for _ in 0..passes {
            let before = values.clone();
            for name in &selector_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(value) = extract_html_field(row, field, &row_ctx) {
                    values.insert(name.clone(), value);
                }
            }
            for name in &text_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(text) = &field.text {
                    let rendered = render(text, &row_ctx);
                    let trimmed = rendered.trim().to_owned();
                    let value = apply_filters(trimmed, &field.filters, &row_ctx);
                    values.insert(name.clone(), value);
                }
            }
            if values == before {
                break;
            }
        }
        out.push(values);
    }
    Ok(out)
}

fn extract_html_field(
    row: ElementRef<'_>,
    field: &FieldSpec,
    ctx: &TemplateContext,
) -> Option<String> {
    let selector = render(field.selector.as_deref().unwrap_or("."), ctx);
    let element = if selector.trim() == "." || selector.trim().is_empty() {
        Some(row)
    } else {
        let (parsed, needles) = html_selector(&selector).ok()?;
        row.select(&parsed)
            .find(|element| html_matches_needles(element, &needles))
    };
    let mut raw = match element {
        Some(element) => {
            if let Some(attr) = field.attribute.as_deref() {
                element.value().attr(attr).map(str::to_owned)
            } else {
                let mut text = element.text().collect::<String>();
                for remove in &field.remove {
                    if let Ok((sel, _)) = html_selector(remove)
                        && let Some(removed) = element.select(&sel).next()
                    {
                        let removed_text = removed.text().collect::<String>();
                        if !removed_text.is_empty() {
                            text = text.replace(&removed_text, "");
                        }
                    }
                }
                Some(text)
            }
        }
        None => None,
    };
    if let Some(value) = raw.as_mut() {
        *value = value.trim().to_owned();
    }
    let mut value = match raw {
        Some(raw_value) if !field.case.is_empty() => {
            let mut selected = None;
            for (key, mapped) in &field.case {
                let key = render(key, ctx);
                if key == "*" {
                    selected = selected.or(Some(mapped.clone()));
                    continue;
                }
                if let Some(needle) = key
                    .strip_prefix(":contains(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let needle = needle.trim().trim_matches(['"', '\'']).to_lowercase();
                    if raw_value.to_lowercase().contains(&needle) {
                        selected = Some(mapped.clone());
                        break;
                    }
                } else if raw_value == key {
                    selected = Some(mapped.clone());
                    break;
                }
            }
            selected
        }
        Some(raw_value) => Some(raw_value),
        None if !field.case.is_empty() => field
            .case
            .iter()
            .find(|(key, _)| render(key, ctx) == "*")
            .map(|(_, mapped)| mapped.clone()),
        None => None,
    };
    if value.is_none() {
        value = default_value(field, ctx);
    }
    value.map(|v| apply_filters(v, &field.filters, ctx))
}

fn with_result(ctx: &TemplateContext, values: &BTreeMap<String, String>) -> TemplateContext {
    let mut out = ctx.clone();
    out.result = values.clone();
    out
}

// ---- JSON ----

fn json_tokens(selector: &str) -> Vec<String> {
    let selector = selector.trim();
    let selector = selector.strip_prefix('$').unwrap_or(selector);
    let selector = selector.trim_start_matches('.');
    selector
        .split('.')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn json_navigate(value: &Value, selector: &str) -> Result<Value, String> {
    let tokens = json_tokens(selector);
    let mut collections: Vec<&Value> = vec![value];
    for token in tokens {
        let mut next: Vec<&Value> = Vec::new();
        let is_wildcard = token == "*" || token == "[*]" || token == "[]";
        let token_clean = token
            .strip_suffix("[*]")
            .or_else(|| token.strip_suffix("[]"))
            .unwrap_or(&token);
        for current in collections {
            if is_wildcard {
                match current {
                    Value::Array(items) => next.extend(items.iter()),
                    Value::Object(map) => next.extend(map.values()),
                    _ => {}
                }
                continue;
            }
            if let Some(index) = token_clean
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .and_then(|s| s.parse::<usize>().ok())
            {
                if let Value::Array(items) = current {
                    if let Some(item) = items.get(index) {
                        next.push(item);
                    }
                }
                continue;
            }
            if let Some((key, rest)) = token_clean.split_once('[') {
                let rest = rest.trim_end_matches(']');
                if let Ok(index) = rest.parse::<usize>() {
                    if let Some(Value::Array(items)) = current.get(key)
                        && let Some(item) = items.get(index)
                    {
                        next.push(item);
                    }
                    continue;
                }
            }
            match current {
                Value::Object(map) => {
                    if let Some(found) = map.get(token_clean) {
                        next.push(found);
                    }
                }
                Value::Array(items) => {
                    for item in items {
                        if let Some(found) = item.get(token_clean) {
                            next.push(found);
                        }
                    }
                }
                _ => {}
            }
        }
        if next.is_empty() {
            return Err(format!("path_not_found: {selector}"));
        }
        collections = next;
    }
    if collections.len() == 1 {
        Ok(collections[0].clone())
    } else {
        Ok(Value::Array(collections.into_iter().cloned().collect()))
    }
}

fn extract_json_rows(
    definition: &ParsedDefinition,
    body: &str,
    ctx: &TemplateContext,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let document: Value = serde_json::from_str(body)
        .map_err(|e| IndexerError::ParseError(format!("Invalid JSON: {e}")))?;
    let selector = render(&definition.search.rows.selector, ctx);
    let rows_value = match json_navigate(&document, &selector) {
        Ok(value) => value,
        Err(err) if err.starts_with("path_not_found") => Value::Array(Vec::new()),
        Err(err) => {
            return Err(IndexerError::search_failed(format!(
                "JSON row selector {selector:?} does not apply to the response: {err}"
            )));
        }
    };
    let mut rows: Vec<Value> = match rows_value {
        Value::Array(items) => items.into_iter().filter(Value::is_object).collect(),
        Value::Object(_) => vec![rows_value],
        _ => Vec::new(),
    };
    if let Some(attribute) = definition
        .search
        .rows
        .attribute
        .as_deref()
        .filter(|a| !a.is_empty())
    {
        rows = expand_json_attribute(&rows, attribute);
    }
    if definition.search.rows.missing_attribute_equals_no_results && rows.is_empty() {
        return Ok(Vec::new());
    }
    let rows = rows
        .into_iter()
        .skip(definition.search.rows.after)
        .take(definition.search.rows.count.unwrap_or(usize::MAX))
        .collect::<Vec<_>>();
    let (selector_fields, text_fields) = field_order(&definition.search.fields);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = BTreeMap::new();
        let passes = definition.search.fields.len().max(1);
        for _ in 0..passes {
            let before = values.clone();
            for name in &selector_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(value) = extract_json_field(&row, field, &row_ctx) {
                    values.insert(name.clone(), value);
                }
            }
            for name in &text_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(text) = &field.text {
                    let rendered = render(text, &row_ctx);
                    let value = apply_filters(rendered.trim().to_owned(), &field.filters, &row_ctx);
                    values.insert(name.clone(), value);
                }
            }
            if values == before {
                break;
            }
        }
        out.push(values);
    }
    Ok(out)
}

fn expand_json_attribute(rows: &[Value], attribute: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for row in rows {
        match row.get(attribute) {
            Some(Value::Array(items)) => {
                for item in items {
                    if let Some(map) = item.as_object() {
                        let mut cloned = map.clone();
                        cloned.insert("__parent".to_owned(), row.clone());
                        out.push(Value::Object(cloned));
                    }
                }
            }
            Some(Value::Object(_)) => {
                if let Some(map) = row.get(attribute).and_then(Value::as_object) {
                    let mut cloned = map.clone();
                    cloned.insert("__parent".to_owned(), row.clone());
                    out.push(Value::Object(cloned));
                }
            }
            _ => out.push(row.clone()),
        }
    }
    out
}

pub(crate) fn json_value_string(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_json_field(row: &Value, field: &FieldSpec, ctx: &TemplateContext) -> Option<String> {
    let selector = render(field.selector.as_deref()?, ctx);
    let mut raw = if let Some(parent_selector) = selector.strip_prefix("..") {
        row.get("__parent")
            .and_then(|parent| parent.get(parent_selector))
            .and_then(json_value_string)
    } else if let Some(value) = row.get(&selector) {
        json_value_string(value)
    } else if selector.contains('.') {
        json_navigate(row, &selector)
            .ok()
            .as_ref()
            .and_then(json_value_string)
    } else {
        None
    };
    if let Some(value) = raw.as_mut() {
        *value = value.trim().to_owned();
    }
    let mut value = match raw {
        Some(raw_value) if !field.case.is_empty() => {
            let mut selected = None;
            for (key, mapped) in &field.case {
                let key = render(key, ctx);
                if key == "*" || raw_value == key {
                    selected = Some(mapped.clone());
                    break;
                }
            }
            selected
        }
        Some(raw_value) => Some(raw_value),
        None => None,
    };
    if value.is_none() {
        value = default_value(field, ctx);
    }
    value.map(|v| apply_filters(v, &field.filters, ctx))
}

// ---- XML ----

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
        let attr_match = parse_xml_predicate(predicate);
        XmlStep {
            name: if name.is_empty() {
                "*".to_owned()
            } else {
                name
            },
            attr_match,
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
        Some((attr, value)) => xml_attr(node, attr).is_some_and(|v| v == *value),
        None => true,
    }
}

fn xml_select<'a>(root: roxmltree::Node<'a, 'a>, selector: &str) -> Vec<roxmltree::Node<'a, 'a>> {
    let trimmed = selector.trim();
    let descendant_first = trimmed.starts_with("//")
        || !trimmed.starts_with('/') && !trimmed.contains('/') && trimmed != ".";
    let normalized = trimmed.replace(" > ", "/");
    let normalized = normalized.trim_start_matches("//").trim_start_matches('/');
    let normalized = if normalized.is_empty() || normalized == "." {
        return vec![root];
    } else {
        normalized
    };
    let steps: Vec<XmlStep> = normalized
        .split('/')
        .filter(|s| !s.is_empty())
        .map(parse_xml_step)
        .collect();
    if steps.is_empty() {
        return vec![root];
    }
    let mut current: Vec<roxmltree::Node<'a, 'a>> = if descendant_first {
        root.descendants()
            .filter(|node| node.is_element() && xml_step_matches(*node, &steps[0]))
            .collect()
    } else {
        root.children()
            .filter(|node| node.is_element() && xml_step_matches(*node, &steps[0]))
            .collect()
    };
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

fn xml_node_text(node: roxmltree::Node<'_, '_>) -> String {
    let direct: String = node
        .children()
        .filter(|c| c.is_text())
        .filter_map(|c| c.text())
        .collect();
    if !direct.trim().is_empty() {
        return direct.trim().to_owned();
    }
    node.text().unwrap_or("").trim().to_owned()
}

fn extract_xml_rows(
    definition: &ParsedDefinition,
    body: &str,
    ctx: &TemplateContext,
) -> Result<Vec<BTreeMap<String, String>>, IndexerError> {
    let document = roxmltree::Document::parse(body)
        .map_err(|e| IndexerError::ParseError(format!("Failed to parse XML response: {e}")))?;
    let root = document.root_element();
    let selector = render(&definition.search.rows.selector, ctx);
    let rows = xml_select(root, &selector);
    let rows = rows
        .into_iter()
        .skip(definition.search.rows.after)
        .take(definition.search.rows.count.unwrap_or(usize::MAX))
        .collect::<Vec<_>>();
    let (selector_fields, text_fields) = field_order(&definition.search.fields);
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let mut values = BTreeMap::new();
        let passes = definition.search.fields.len().max(1);
        for _ in 0..passes {
            let before = values.clone();
            for name in &selector_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(value) = extract_xml_field(row, field, &row_ctx) {
                    values.insert(name.clone(), value);
                }
            }
            for name in &text_fields {
                let field = &definition.search.fields[name];
                let row_ctx = with_result(ctx, &values);
                if let Some(text) = &field.text {
                    let rendered = render(text, &row_ctx);
                    let value = apply_filters(rendered.trim().to_owned(), &field.filters, &row_ctx);
                    values.insert(name.clone(), value);
                }
            }
            if values == before {
                break;
            }
        }
        out.push(values);
    }
    Ok(out)
}

fn extract_xml_field(
    row: roxmltree::Node<'_, '_>,
    field: &FieldSpec,
    ctx: &TemplateContext,
) -> Option<String> {
    let selector = render(field.selector.as_deref().unwrap_or("."), ctx);
    let selector = selector.trim();
    let mut nodes = if selector == "." {
        vec![row]
    } else {
        let selector_fixed = if selector.starts_with('[') {
            format!("*{selector}")
        } else {
            selector.to_owned()
        };
        xml_select(row, &selector_fixed)
    };
    let mut raw = nodes
        .pop()
        .and_then(|node| match field.attribute.as_deref() {
            Some(attr) => xml_attr(node, attr).map(|v| v.trim().to_owned()),
            None => Some(xml_node_text(node)),
        })
        .filter(|v| !v.is_empty());
    let mut value = match raw.take() {
        Some(raw_value) if !field.case.is_empty() => {
            let mut selected = None;
            for (key, mapped) in &field.case {
                let key = render(key, ctx);
                if key == "*" {
                    selected = selected.or(Some(mapped.clone()));
                    continue;
                }
                if let Some(needle) = key
                    .strip_prefix(":contains(")
                    .and_then(|s| s.strip_suffix(')'))
                {
                    let needle = needle.trim().trim_matches(['"', '\'']).to_lowercase();
                    if raw_value.to_lowercase().contains(&needle) {
                        selected = Some(mapped.clone());
                        break;
                    }
                } else if raw_value == key {
                    selected = Some(mapped.clone());
                    break;
                }
            }
            selected
        }
        Some(raw_value) => Some(raw_value),
        None if !field.case.is_empty() => field
            .case
            .iter()
            .find(|(key, _)| render(key, ctx) == "*")
            .map(|(_, mapped)| mapped.clone()),
        None => None,
    };
    if value.is_none() {
        value = default_value(field, ctx);
    }
    value.map(|v| apply_filters(v, &field.filters, ctx))
}

// ---- Transform ----

fn transform_row(
    mut row: BTreeMap<String, String>,
    definition: &ParsedDefinition,
    indexer_name: &str,
    base_url: &str,
) -> Option<SearchResult> {
    // Compound fields (`Cardigann.Result.Fields`).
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
    let privacy = match definition.kind.as_str() {
        "private" | "semi-private" => Some(true),
        "public" => Some(false),
        _ => None,
    };
    let terms = match (terms, privacy) {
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
        map_site_category_to_torznab(raw, mappings)
            .or_else(|| raw.parse::<i32>().ok().filter(|n| *n > 0))
    } else {
        raw.parse::<i32>().ok()
    };
    mapped.or_else(|| {
        map_site_category_desc_to_torznab(row.get("categorydesc").map(String::as_str), mappings)
    })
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
