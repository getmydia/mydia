//! Cardigann v11 definition parsing and search path selection
//! (`Mydia.Indexers.CardigannParser`, `Cardigann.SearchPaths`,
//! `Cardigann.TemplateContext`).
//!
//! Two engines run definitions: Mydia's own, made of the modules here and
//! `adapters::cardigann`, and Prowlarr's, in [`prowlarr`]. [`engine`] decides
//! which one a search, a health check or a grab goes to.

pub mod charset;
pub mod engine;
pub mod filters;
pub mod flaresolverr;
pub mod login;
pub mod overrides;
pub mod prowlarr;
pub mod result;
pub mod scope;
pub mod selector;
pub mod session;
pub mod support;
pub mod template;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use serde_yaml::Value as Yaml;

use crate::category::{CategoryMappingEntry, map_site_category_to_torznab};
use crate::error::IndexerError;

pub use login::LoginSpec;
pub use template::TemplateContext;

#[derive(Debug, Clone, PartialEq)]
pub struct FilterSpec {
    pub name: String,
    pub args: Vec<Yaml>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchPath {
    pub path: String,
    pub categories: Vec<String>,
    pub method: String,
    pub inputs: BTreeMap<String, Yaml>,
    pub inherit_inputs: bool,
    pub response_type: Option<String>,
    pub follow_redirect: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RowSpec {
    pub selector: String,
    pub attribute: Option<String>,
    pub after: usize,
    pub count: Option<usize>,
    pub count_selector: Option<String>,
    pub andmatch: bool,
    pub missing_attribute_equals_no_results: bool,
    pub filters: Vec<FilterSpec>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FieldSpec {
    pub selector: Option<String>,
    pub attribute: Option<String>,
    pub remove: Vec<String>,
    pub case: Vec<(String, String)>,
    pub filters: Vec<FilterSpec>,
    pub text: Option<String>,
    pub optional: bool,
    pub default: Option<String>,
    /// Why Elixir's `Result.Plan.compile` raises on this field: a `remove`
    /// entry or `case` key/value its `to_string/1` cannot convert (a map, or
    /// a list that is not chardata). The result parser turns it into a
    /// `search_failed` once a non-empty response is parsed, as Elixir's
    /// `CardigannResultParser.compile/3` rescue does.
    pub compile_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Caps {
    pub modes: BTreeMap<String, Vec<String>>,
    pub categories: BTreeMap<String, Value>,
    pub category_mappings: Vec<CategoryMappingEntry>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchConfig {
    pub paths: Vec<SearchPath>,
    pub inputs: BTreeMap<String, Yaml>,
    pub headers: BTreeMap<String, Vec<String>>,
    pub keywords_filters: Vec<FilterSpec>,
    pub allow_empty_inputs: bool,
    pub rows: RowSpec,
    pub fields: BTreeMap<String, FieldSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingSpec {
    pub name: String,
    pub kind: Option<String>,
    pub label: Option<String>,
    pub default: Option<Value>,
    /// A `select`'s options as (value, label), in the definition's order.
    pub options: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DownloadBefore {
    pub path: String,
    pub method: String,
    pub inputs: BTreeMap<String, Yaml>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadInfohash {
    pub use_before_response: bool,
    pub hash: Option<FieldSpec>,
    pub title: Option<FieldSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadSpec {
    pub method: String,
    pub before: Option<DownloadBefore>,
    pub infohash: Option<DownloadInfohash>,
    pub selectors: Vec<FieldSpec>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub language: String,
    pub kind: String,
    pub encoding: String,
    pub links: Vec<String>,
    pub legacylinks: Vec<String>,
    pub caps: Caps,
    pub search: SearchConfig,
    pub download: Option<DownloadSpec>,
    pub login: Option<LoginSpec>,
    pub settings: Vec<SettingSpec>,
    pub request_delay_ms: Option<u64>,
    pub follow_redirect: bool,
    pub replaces: Vec<String>,
}

impl ParsedDefinition {
    /// Ordered, de-duplicated base URL candidates (`Links.candidates/1`).
    pub fn link_candidates(&self) -> Vec<String> {
        let mut out = Vec::new();
        for link in self.links.iter().chain(self.legacylinks.iter()) {
            let normalized = link.trim().trim_end_matches('/').to_owned();
            if !normalized.is_empty() && !out.contains(&normalized) {
                out.push(normalized);
            }
        }
        out
    }

    /// The definition's own links without legacylinks (`Links.current/1`).
    pub fn current_links(&self) -> Vec<String> {
        self.links
            .iter()
            .map(|l| l.trim().trim_end_matches('/').to_owned())
            .filter(|l| !l.is_empty())
            .collect()
    }

    /// Whether the tracker is private, when its type says.
    pub fn private(&self) -> Option<bool> {
        match self.kind.as_str() {
            "private" | "semi-private" => Some(true),
            "public" => Some(false),
            _ => None,
        }
    }

    /// Default settings values (`settings[].default`).
    pub fn default_config(&self) -> BTreeMap<String, Value> {
        let mut map = BTreeMap::new();
        for setting in &self.settings {
            if let Some(default) = &setting.default {
                map.insert(setting.name.clone(), default.clone());
            }
        }
        map
    }
}

/// Convert a YAML scalar to a string the way Elixir's `to_string/1` does.
pub fn value_to_string(value: &Yaml) -> String {
    match value {
        Yaml::Null => String::new(),
        Yaml::Bool(b) => b.to_string(),
        Yaml::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                f.to_string()
            } else {
                n.to_string()
            }
        }
        Yaml::String(s) => s.clone(),
        other => serde_yaml::to_string(other)
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

/// Elixir's `to_string/1` on a decoded YAML value: scalars convert, a list
/// converts as chardata (strings, code points and nested such lists), and a
/// map or any other list raises. `Err` carries the exception's message.
pub(crate) fn elixir_to_string(value: &Yaml) -> Result<String, String> {
    match value {
        Yaml::Mapping(_) => Err(format!(
            "protocol String.Chars not implemented for type Map\n\nGot value:\n\n    {}\n",
            inspect_yaml(value)
        )),
        Yaml::Sequence(_) => {
            let mut out = String::new();
            chardata(value, &mut out).map_err(|error| match error {
                Chardata::InvalidCodePoint(n) => format!("invalid code point {n}"),
                Chardata::NotChardata => format!(
                    "cannot convert the given list to a string.\n\n\
                     To be converted to a string, a list must either be empty or only\n\
                     contain the following elements:\n\n  \
                     * strings\n  \
                     * integers representing Unicode code points\n  \
                     * a list containing one of these three elements\n\n\
                     Please check the given list or call inspect/1 to get the list \
                     representation, got:\n\n{}\n",
                    inspect_yaml(value)
                ),
            })?;
            Ok(out)
        }
        Yaml::Tagged(tagged) => elixir_to_string(&tagged.value),
        other => Ok(value_to_string(other)),
    }
}

enum Chardata {
    InvalidCodePoint(i128),
    NotChardata,
}

fn chardata(value: &Yaml, out: &mut String) -> Result<(), Chardata> {
    match value {
        Yaml::Sequence(items) => items.iter().try_for_each(|item| chardata(item, out)),
        Yaml::String(s) => {
            out.push_str(s);
            Ok(())
        }
        Yaml::Number(n) => {
            let Some(code) = n
                .as_i64()
                .map(i128::from)
                .or_else(|| n.as_u64().map(i128::from))
            else {
                return Err(Chardata::NotChardata);
            };
            let c = u32::try_from(code)
                .ok()
                .and_then(char::from_u32)
                .ok_or(Chardata::InvalidCodePoint(code))?;
            out.push(c);
            Ok(())
        }
        _ => Err(Chardata::NotChardata),
    }
}

// SIMPLIFIED(integration:indexer:cardigann): an approximation of Elixir's
// `inspect/1` for the compile-error message: no line wrapping of long values
// and Rust's float formatting; a full port needs Inspect.Algebra's layout.
fn inspect_yaml(value: &Yaml) -> String {
    match value {
        Yaml::Null => "nil".to_owned(),
        Yaml::Bool(b) => b.to_string(),
        Yaml::Number(_) => value_to_string(value),
        Yaml::String(s) => {
            let mut out = String::from("\"");
            let mut chars = s.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '#' if chars.peek() == Some(&'{') => out.push_str("\\#"),
                    other => out.push(other),
                }
            }
            out.push('"');
            out
        }
        Yaml::Sequence(items) => {
            let items: Vec<String> = items.iter().map(inspect_yaml).collect();
            format!("[{}]", items.join(", "))
        }
        Yaml::Mapping(map) => {
            let mut entries: Vec<(String, String)> = map
                .iter()
                .map(|(k, v)| (inspect_yaml(k), inspect_yaml(v)))
                .collect();
            entries.sort();
            let entries: Vec<String> = entries
                .into_iter()
                .map(|(k, v)| format!("{k} => {v}"))
                .collect();
            format!("%{{{}}}", entries.join(", "))
        }
        Yaml::Tagged(tagged) => inspect_yaml(&tagged.value),
    }
}

pub(crate) fn map_get<'a>(map: &'a serde_yaml::Mapping, key: &str) -> Option<&'a Yaml> {
    map.get(Yaml::String(key.to_owned()))
}

pub(crate) fn yaml_string(value: Option<&Yaml>) -> Option<String> {
    match value? {
        Yaml::Null => None,
        other => Some(value_to_string(other)),
    }
}

pub(crate) fn yaml_bool(value: Option<&Yaml>, default: bool) -> bool {
    match value {
        Some(Yaml::Bool(b)) => *b,
        Some(Yaml::String(s)) => matches!(s.to_ascii_lowercase().as_str(), "true" | "1"),
        _ => default,
    }
}

fn parse_filter(value: &Yaml) -> Option<FilterSpec> {
    let map = value.as_mapping()?;
    let name = yaml_string(map_get(map, "name"))?.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    let args = match map_get(map, "args") {
        Some(Yaml::Sequence(items)) => items.clone(),
        Some(Yaml::Null) | None => Vec::new(),
        Some(other) => vec![other.clone()],
    };
    Some(FilterSpec { name, args })
}

pub(crate) fn parse_filters(value: Option<&Yaml>) -> Vec<FilterSpec> {
    match value {
        Some(Yaml::Sequence(items)) => items.iter().filter_map(parse_filter).collect(),
        Some(item) if item.as_mapping().is_some() => parse_filter(item).into_iter().collect(),
        _ => Vec::new(),
    }
}

fn parse_links(value: Option<&Yaml>) -> Vec<String> {
    match value {
        Some(Yaml::Sequence(items)) => items
            .iter()
            .filter_map(|item| match item {
                Yaml::String(s) => Some(s.clone()),
                Yaml::Mapping(m) => m.values().find_map(|v| v.as_str().map(str::to_owned)),
                _ => None,
            })
            .collect(),
        Some(Yaml::Mapping(map)) => map
            .values()
            .filter_map(|v| match v {
                Yaml::String(s) => Some(s.clone()),
                Yaml::Sequence(items) => items
                    .iter()
                    .find_map(|item| item.as_str().map(str::to_owned)),
                _ => None,
            })
            .collect(),
        Some(Yaml::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

fn parse_category_mappings(caps: &Yaml) -> Vec<CategoryMappingEntry> {
    let Some(map) = caps.as_mapping() else {
        return Vec::new();
    };
    let Some(Yaml::Sequence(entries)) = map_get(map, "categorymappings") else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let m = entry.as_mapping()?;
            Some(CategoryMappingEntry {
                id: yaml_string(map_get(m, "id")),
                cat: yaml_string(map_get(m, "cat")),
                desc: yaml_string(map_get(m, "desc")),
            })
        })
        .collect()
}

fn parse_caps(yaml: &Yaml) -> Result<Caps, String> {
    let map = yaml
        .as_mapping()
        .ok_or_else(|| "caps must be a map".to_owned())?;
    let mut modes = BTreeMap::new();
    if let Some(Yaml::Mapping(modes_map)) = map_get(map, "modes") {
        for (key, value) in modes_map {
            let key = value_to_string(key);
            let params = match value {
                Yaml::Sequence(items) => items.iter().map(value_to_string).collect(),
                Yaml::String(s) => vec![s.clone()],
                _ => Vec::new(),
            };
            modes.insert(key, params);
        }
    }
    let mut categories = BTreeMap::new();
    if let Some(Yaml::Mapping(cat_map)) = map_get(map, "categories") {
        for (key, value) in cat_map {
            let json = serde_json::to_value(value).unwrap_or(Value::Null);
            categories.insert(value_to_string(key), json);
        }
    }
    let category_mappings = parse_category_mappings(yaml);
    Ok(Caps {
        modes,
        categories,
        category_mappings,
    })
}

fn parse_search_paths(search: &serde_yaml::Mapping) -> Result<Vec<SearchPath>, String> {
    let raw_paths = if let Some(path) = map_get(search, "path") {
        vec![path.clone()]
    } else if let Some(Yaml::Sequence(paths)) = map_get(search, "paths") {
        paths.clone()
    } else {
        return Err("missing_search_path".to_owned());
    };
    raw_paths
        .into_iter()
        .map(|entry| match entry {
            Yaml::String(path) => Ok(SearchPath {
                path,
                categories: Vec::new(),
                method: "get".to_owned(),
                inputs: BTreeMap::new(),
                inherit_inputs: true,
                response_type: None,
                follow_redirect: None,
            }),
            Yaml::Mapping(map) => {
                let path = yaml_string(map_get(&map, "path"))
                    .ok_or_else(|| "missing_search_path".to_owned())?;
                let categories = match map_get(&map, "categories") {
                    Some(Yaml::Sequence(items)) => items.iter().map(value_to_string).collect(),
                    Some(cat) => vec![value_to_string(cat)],
                    None => Vec::new(),
                };
                let method = yaml_string(map_get(&map, "method"))
                    .unwrap_or_else(|| "get".to_owned())
                    .to_lowercase();
                let mut inputs = BTreeMap::new();
                if let Some(Yaml::Mapping(input_map)) = map_get(&map, "inputs") {
                    for (k, v) in input_map {
                        inputs.insert(value_to_string(k), v.clone());
                    }
                }
                let inherit_inputs = yaml_bool(map_get(&map, "inheritinputs"), true);
                let response_type = map_get(&map, "response")
                    .and_then(Yaml::as_mapping)
                    .and_then(|m| yaml_string(map_get(m, "type")));
                let follow_redirect =
                    map_get(&map, "followredirect").map(|v| yaml_bool(Some(v), true));
                Ok(SearchPath {
                    path,
                    categories,
                    method,
                    inputs,
                    inherit_inputs,
                    response_type,
                    follow_redirect,
                })
            }
            _ => Err("invalid_paths_format".to_owned()),
        })
        .collect()
}

fn parse_rows(rows: &Yaml) -> Result<RowSpec, String> {
    match rows {
        Yaml::String(selector) => Ok(RowSpec {
            selector: selector.clone(),
            ..RowSpec::default()
        }),
        Yaml::Mapping(map) => {
            let selector = yaml_string(map_get(map, "selector")).unwrap_or_default();
            if selector.is_empty() {
                return Err("missing_rows_selector".to_owned());
            }
            let after = map_get(map, "after")
                .map(value_to_string)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let count = void_count(map_get(map, "count"));
            let count_selector = map_get(map, "count")
                .and_then(Yaml::as_mapping)
                .and_then(|count| yaml_string(map_get(count, "selector")));
            Ok(RowSpec {
                selector,
                attribute: yaml_string(map_get(map, "attribute")),
                after,
                count,
                count_selector,
                andmatch: yaml_bool(map_get(map, "andmatch"), false),
                missing_attribute_equals_no_results: yaml_bool(
                    map_get(map, "missingAttributeEqualsNoResults"),
                    false,
                ),
                filters: parse_filters(map_get(map, "filters")),
            })
        }
        _ => Err("missing_rows_selector".to_owned()),
    }
}

fn void_count(value: Option<&Yaml>) -> Option<usize> {
    match value? {
        Yaml::Number(n) => n.as_u64().and_then(|v| usize::try_from(v).ok()),
        Yaml::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn parse_fields(fields: &Yaml) -> Result<BTreeMap<String, FieldSpec>, String> {
    let map = fields
        .as_mapping()
        .ok_or_else(|| "invalid_fields_format".to_owned())?;
    let mut out = BTreeMap::new();
    for (name, config) in map {
        let name = value_to_string(name);
        let spec = match config {
            Yaml::String(selector) => FieldSpec {
                selector: Some(selector.clone()),
                ..FieldSpec::default()
            },
            Yaml::Mapping(m) => parse_field_map(m),
            _ => return Err(format!("Field {name} config is not a map")),
        };
        out.insert(name, spec);
    }
    Ok(out)
}

/// One `fields`/`selectors` entry given as a map (`CardigannParser`'s
/// `normalize_selector/1` followed by `Result.Plan.compile_field/3`).
fn parse_field_map(m: &serde_yaml::Mapping) -> FieldSpec {
    let mut compile_error = None;
    let mut convert = |value: &Yaml| match elixir_to_string(value) {
        Ok(text) => text,
        Err(message) => {
            compile_error.get_or_insert(message);
            value_to_string(value)
        }
    };
    // `compile_remove/2`: nil stays nil, anything else is `List.wrap`ped.
    let remove = match map_get(m, "remove") {
        Some(Yaml::Sequence(items)) => items.iter().map(&mut convert).collect(),
        Some(Yaml::Null) | None => Vec::new(),
        Some(item) => vec![convert(item)],
    };
    // `compile_case/2` walks the map in Elixir's key order (sorted for the
    // small maps a definition holds), converting each key, then its value.
    let mut case = Vec::new();
    if let Some(Yaml::Mapping(case_map)) = map_get(m, "case") {
        let mut entries: Vec<(&Yaml, &Yaml)> = case_map.iter().collect();
        entries.sort_by_key(|(key, _)| value_to_string(key));
        for (k, v) in entries {
            let key = convert(k);
            let value = convert(v);
            case.push((key, value));
        }
    }
    case.sort_by(|(a, _), (b, _)| (a == "*", a.clone()).cmp(&(b == "*", b.clone())));
    let default = match map_get(m, "default") {
        Some(Yaml::Null) | None => None,
        Some(v) => Some(value_to_string(v)),
    };
    FieldSpec {
        selector: yaml_string(map_get(m, "selector")),
        attribute: yaml_string(map_get(m, "attribute")),
        remove,
        case,
        filters: parse_filters(map_get(m, "filters")),
        text: map_get(m, "text")
            .filter(|v| !v.is_null())
            .map(value_to_string),
        optional: yaml_bool(map_get(m, "optional"), false),
        default,
        compile_error,
    }
}

fn parse_download_selector(value: &Yaml) -> Option<FieldSpec> {
    match value {
        Yaml::Null => None,
        Yaml::String(selector) => Some(FieldSpec {
            selector: Some(selector.clone()),
            ..FieldSpec::default()
        }),
        Yaml::Mapping(m) => Some(parse_field_map(m)),
        _ => None,
    }
}

fn parse_download(map: &serde_yaml::Mapping) -> Option<DownloadSpec> {
    let download = map_get(map, "download")?.as_mapping()?;
    let method = yaml_string(map_get(download, "method")).unwrap_or_else(|| "get".to_owned());
    let before = map_get(download, "before")
        .and_then(Yaml::as_mapping)
        .map(|before| DownloadBefore {
            path: yaml_string(map_get(before, "path")).unwrap_or_default(),
            method: yaml_string(map_get(before, "method")).unwrap_or_else(|| "get".to_owned()),
            inputs: match map_get(before, "inputs") {
                Some(Yaml::Mapping(inputs)) => inputs
                    .iter()
                    .map(|(k, v)| (value_to_string(k), v.clone()))
                    .collect(),
                _ => BTreeMap::new(),
            },
        });
    let infohash = map_get(download, "infohash")
        .and_then(Yaml::as_mapping)
        .map(|infohash| DownloadInfohash {
            use_before_response: yaml_bool(map_get(infohash, "usebeforeresponse"), false),
            hash: map_get(infohash, "hash").and_then(parse_download_selector),
            title: map_get(infohash, "title").and_then(parse_download_selector),
        });
    let selectors = match map_get(download, "selectors") {
        Some(Yaml::Sequence(items)) => items.iter().filter_map(parse_download_selector).collect(),
        Some(other) => parse_download_selector(other).into_iter().collect(),
        None => Vec::new(),
    };
    Some(DownloadSpec {
        method,
        before,
        infohash,
        selectors,
    })
}

fn parse_settings(yaml: &Yaml) -> Vec<SettingSpec> {
    let Some(items) = yaml.as_sequence() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let map = item.as_mapping()?;
            let name = yaml_string(map_get(map, "name"))?;
            let kind = yaml_string(map_get(map, "type"));
            let default = map_get(map, "default").and_then(|v| {
                if v.is_null() {
                    None
                } else {
                    serde_json::to_value(v).ok()
                }
            });
            Some(SettingSpec {
                name,
                kind,
                label: yaml_string(map_get(map, "label")).filter(|l| !l.is_empty()),
                default,
                options: parse_setting_options(map_get(map, "options")),
            })
        })
        .collect()
}

/// A setting's options: a value to label map, or a list of `{name, value}`
/// entries or bare values (`normalize_select_options/1`).
fn parse_setting_options(value: Option<&Yaml>) -> Vec<(String, String)> {
    match value {
        Some(Yaml::Mapping(map)) => map
            .iter()
            .map(|(value, label)| (value_to_string(value), value_to_string(label)))
            .collect(),
        Some(Yaml::Sequence(items)) => items
            .iter()
            .map(|item| {
                let entry = item.as_mapping().and_then(|map| {
                    Some((
                        value_to_string(map_get(map, "value")?),
                        value_to_string(map_get(map, "name")?),
                    ))
                });
                entry.unwrap_or_else(|| (value_to_string(item), value_to_string(item)))
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_replaces(value: Option<&Yaml>) -> Vec<String> {
    match value {
        Some(Yaml::Sequence(items)) => items
            .iter()
            .filter(|item| !item.is_null())
            .map(value_to_string)
            .collect(),
        Some(Yaml::String(s)) => vec![s.clone()],
        _ => Vec::new(),
    }
}

/// Parse a definition's YAML and apply any registered `CardigannOverrides`
/// patch for its `id`, as `CardigannParser.parse_definition/1` does before
/// building the parsed struct.
fn parse_yaml_with_overrides(yaml_text: &str) -> Result<Yaml, IndexerError> {
    let mut value: Yaml = serde_yaml::from_str(yaml_text)
        .map_err(|e| IndexerError::InvalidConfig(format!("Invalid Cardigann definition: {e}")))?;
    if let Some(map) = value.as_mapping_mut() {
        if let Some(indexer_id) = map_get(map, "id").map(value_to_string) {
            overrides::apply_overrides(&indexer_id, map);
        }
    }
    Ok(value)
}

/// Parse a Cardigann v11 YAML definition (`CardigannParser.parse_definition/1`).
pub fn parse_definition(yaml_text: &str) -> Result<ParsedDefinition, IndexerError> {
    let value = parse_yaml_with_overrides(yaml_text)?;
    let map = value
        .as_mapping()
        .ok_or_else(|| IndexerError::InvalidConfig("Invalid Cardigann definition".to_owned()))?;
    let required = |key: &str| {
        yaml_string(map_get(map, key))
            .ok_or_else(|| IndexerError::InvalidConfig(format!("missing_required_field: {key}")))
    };
    let id = required("id")?;
    let name = required("name")?;
    let description = yaml_string(map_get(map, "description")).unwrap_or_default();
    let language = yaml_string(map_get(map, "language")).unwrap_or_default();
    let kind = yaml_string(map_get(map, "type")).unwrap_or_else(|| "public".to_owned());
    let encoding = yaml_string(map_get(map, "encoding")).unwrap_or_else(|| "UTF-8".to_owned());
    let links = parse_links(map_get(map, "links"));
    let legacylinks = parse_links(map_get(map, "legacylinks"));
    let caps_yaml = map_get(map, "caps")
        .ok_or_else(|| IndexerError::InvalidConfig("missing_capabilities".to_owned()))?;
    let caps = parse_caps(caps_yaml).map_err(IndexerError::InvalidConfig)?;
    let search_yaml = map_get(map, "search")
        .and_then(Yaml::as_mapping)
        .ok_or_else(|| IndexerError::InvalidConfig("missing search section".to_owned()))?;
    let paths = parse_search_paths(search_yaml).map_err(IndexerError::InvalidConfig)?;
    let inputs = match map_get(search_yaml, "inputs") {
        Some(Yaml::Mapping(input_map)) => input_map
            .iter()
            .map(|(k, v)| (value_to_string(k), v.clone()))
            .collect(),
        _ => BTreeMap::new(),
    };
    let headers = match map_get(search_yaml, "headers") {
        Some(Yaml::Mapping(header_map)) => header_map
            .iter()
            .map(|(k, v)| {
                let values = match v {
                    Yaml::Sequence(items) => items.iter().map(value_to_string).collect(),
                    other => vec![value_to_string(other)],
                };
                (value_to_string(k), values)
            })
            .collect(),
        _ => BTreeMap::new(),
    };
    let rows_yaml = map_get(search_yaml, "rows")
        .ok_or_else(|| IndexerError::InvalidConfig("missing_rows_selector".to_owned()))?;
    let rows = parse_rows(rows_yaml).map_err(IndexerError::InvalidConfig)?;
    let fields_yaml = map_get(search_yaml, "fields")
        .ok_or_else(|| IndexerError::InvalidConfig("missing_fields".to_owned()))?;
    let fields = parse_fields(fields_yaml).map_err(IndexerError::InvalidConfig)?;
    // RequestDelay is milliseconds, except that values under 10 are seconds
    // (CardigannSearchEngine.apply_rate_limit/2).
    let request_delay_ms = map_get(map, "requestDelay")
        .or_else(|| map_get(map, "requestdelay"))
        .map(value_to_string)
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| *v > 0.0)
        .map(|delay| {
            if delay < 10.0 {
                (delay * 1000.0) as u64
            } else {
                delay as u64
            }
        });
    let follow_redirect = yaml_bool(map_get(map, "followredirect"), true);
    Ok(ParsedDefinition {
        id,
        name,
        description,
        language,
        kind,
        encoding,
        links,
        legacylinks,
        caps,
        search: SearchConfig {
            paths,
            inputs,
            headers,
            keywords_filters: parse_filters(map_get(search_yaml, "keywordsfilters")),
            allow_empty_inputs: yaml_bool(map_get(search_yaml, "allowEmptyInputs"), false),
            rows,
            fields,
        },
        download: parse_download(map),
        login: login::parse_login(map).map_err(IndexerError::InvalidConfig)?,
        settings: parse_settings(map_get(map, "settings").unwrap_or(&Yaml::Null)),
        request_delay_ms,
        follow_redirect,
        replaces: parse_replaces(map_get(map, "replaces")),
    })
}

/// Load a set of definitions as a definitions bundle is loaded: each
/// definition is parsed with its `CardigannOverrides` patch, and a definition
/// whose `id` another loaded definition's `replaces` names is superseded and
/// dropped. `replaces` entries match definition ids verbatim (ids are exact
/// strings, as Elixir keys definitions and their overrides by them), the
/// superseding definition need not come first, and a chain (A replaces B, B
/// replaces C) leaves only A. A definition naming its own id supersedes
/// nothing.
pub fn load_definitions<I, S>(yamls: I) -> Result<Vec<ParsedDefinition>, IndexerError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let parsed = yamls
        .into_iter()
        .map(|yaml| parse_definition(yaml.as_ref()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut superseded: BTreeSet<String> = BTreeSet::new();
    for definition in &parsed {
        for replaced in &definition.replaces {
            if *replaced != definition.id {
                superseded.insert(replaced.clone());
            }
        }
    }
    Ok(parsed
        .into_iter()
        .filter(|definition| !superseded.contains(&definition.id))
        .collect())
}

/// Build the template context (`TemplateContext.build/2`).
#[expect(clippy::too_many_arguments, reason = "matches Elixir's search opts")]
pub fn build_context(
    definition: &ParsedDefinition,
    query: &str,
    config_override: &Value,
    season: Option<i32>,
    episode: Option<i32>,
    imdb_id: Option<&str>,
    tmdb_id: Option<i32>,
    tvdb_id: Option<i32>,
    categories: &[i32],
    base_url: Option<&str>,
) -> TemplateContext {
    let mut config = definition.default_config();
    if let Some(obj) = config_override.as_object() {
        for (k, v) in obj {
            config.insert(k.clone(), v.clone());
        }
    }
    if let Some(base) = base_url.filter(|b| !b.is_empty()) {
        config
            .entry("sitelink".to_owned())
            .or_insert_with(|| Value::String(format!("{}/", base.trim_end_matches('/'))));
    }
    let mut ctx = TemplateContext {
        keywords: query.to_owned(),
        config,
        query: BTreeMap::new(),
        categories: categories.to_vec(),
        result: BTreeMap::new(),
        download_uri: BTreeMap::new(),
        settings: BTreeMap::new(),
        extra: BTreeMap::new(),
    };
    ctx.query.insert("series".to_owned(), query.to_owned());
    ctx.query.insert("keywords".to_owned(), query.to_owned());
    if let Some(v) = season {
        ctx.query.insert("season".to_owned(), v.to_string());
    }
    if let Some(v) = episode {
        ctx.query.insert("ep".to_owned(), v.to_string());
        ctx.query.insert("episode".to_owned(), v.to_string());
    }
    if let Some(v) = imdb_id {
        ctx.query.insert("imdbid".to_owned(), v.to_owned());
        ctx.query.insert("imdb_id".to_owned(), v.to_owned());
    }
    if let Some(v) = tmdb_id {
        ctx.query.insert("tmdbid".to_owned(), v.to_string());
        ctx.query.insert("tmdb_id".to_owned(), v.to_string());
    }
    if let Some(v) = tvdb_id {
        ctx.query.insert("tvdbid".to_owned(), v.to_string());
        ctx.query.insert("tvdb_id".to_owned(), v.to_string());
    }
    let filtered = filters::apply_keywords(&definition.search.keywords_filters, query, &ctx);
    ctx.keywords.clone_from(&filtered);
    ctx.query.insert("series".to_owned(), filtered.clone());
    ctx.query.insert("keywords".to_owned(), filtered);
    ctx
}

/// Which search paths match the query categories (`SearchPaths.matching/3`).
pub fn matching_search_paths(definition: &ParsedDefinition, categories: &[i32]) -> Vec<SearchPath> {
    let paths = &definition.search.paths;
    if paths.is_empty() {
        return Vec::new();
    }
    if categories.is_empty() {
        return paths.clone();
    }
    let mappings = &definition.caps.category_mappings;
    let matched: Vec<SearchPath> = paths
        .iter()
        .filter(|path| path_runs(path, categories, mappings))
        .cloned()
        .collect();
    if matched.is_empty() {
        vec![paths[0].clone()]
    } else {
        matched
    }
}

fn path_runs(
    path: &SearchPath,
    query_categories: &[i32],
    mappings: &[CategoryMappingEntry],
) -> bool {
    if path.categories.is_empty() {
        return true;
    }
    if path.categories.first().map(String::as_str) == Some("!") {
        return !any_match(&path.categories[1..], query_categories, mappings);
    }
    any_match(&path.categories, query_categories, mappings)
}

fn any_match(
    site_ids: &[String],
    query_categories: &[i32],
    mappings: &[CategoryMappingEntry],
) -> bool {
    site_ids.iter().any(|site_id| {
        map_site_category_to_torznab(site_id, mappings).is_some_and(|torznab| {
            query_categories.contains(&torznab)
                || query_categories.contains(&(torznab / 1000 * 1000))
        })
    })
}

/// Whether a definition declares a search mode.
pub fn has_mode(definition: &ParsedDefinition, names: &[&str]) -> bool {
    names.iter().any(|name| {
        definition
            .caps
            .modes
            .keys()
            .any(|k| k.eq_ignore_ascii_case(name))
    })
}
