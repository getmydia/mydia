//! Cardigann result and keyword filters (`Mydia.Indexers.CardigannFilters`).
//!
//! The date filters (`dateparse`/`timeparse`, `timeago`/`reltime`,
//! `fuzzytime`) live in [`date`], which ports the Timex parsing Elixir uses.

mod date;

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use unicode_normalization::UnicodeNormalization as _;

/// Apply one filter to a value, reading the current time for the relative
/// date filters.
pub fn apply(name: &str, args: &[String], value: &str) -> String {
    apply_at(name, args, value, Utc::now())
}

/// Apply one filter to a value with `now` as the current time (`timeago`,
/// `fuzzytime`, two-digit years and `%r`'s date read it).
pub fn apply_at(name: &str, args: &[String], value: &str, now: DateTime<Utc>) -> String {
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match name {
        "replace" => {
            let pattern = arg(0);
            if pattern.is_empty() {
                value.to_owned()
            } else {
                value.replace(pattern, arg(1))
            }
        }
        "re_replace" => {
            let pattern = arg(0);
            let replacement = arg(1);
            match regex::Regex::new(pattern) {
                Ok(re) => re.replace_all(value, replacement).to_string(),
                Err(_) => value.to_owned(),
            }
        }
        "regexp" => {
            let pattern = arg(0);
            match regex::Regex::new(pattern) {
                Ok(re) => re
                    .captures(value)
                    .and_then(|caps| caps.get(1).or_else(|| caps.get(0)))
                    .map_or_else(String::new, |m| m.as_str().to_owned()),
                Err(_) => value.to_owned(),
            }
        }
        "append" => format!("{value}{}", arg(0)),
        "prepend" => format!("{}{value}", arg(0)),
        "trim" => value.trim().to_owned(),
        "split" => {
            let delimiter = arg(0);
            let index: i64 = arg(1).parse().unwrap_or(0);
            let parts: Vec<&str> = value.split(delimiter).collect();
            let len = i64::try_from(parts.len()).unwrap_or(0);
            let idx = if index < 0 { len + index } else { index };
            if idx < 0 {
                String::new()
            } else {
                usize::try_from(idx)
                    .ok()
                    .and_then(|i| parts.get(i))
                    .copied()
                    .unwrap_or("")
                    .to_owned()
            }
        }
        "tolower" => value.to_lowercase(),
        "toupper" => value.to_uppercase(),
        "urlencode" => crate::cardigann::template::encode_www_form(value),
        "urldecode" => crate::cardigann::template::urldecode(value),
        "htmldecode" => htmldecode(value),
        "validfilename" => {
            let cleaned: String = value
                .chars()
                .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
                .filter(|c| !c.is_control())
                .collect();
            cleaned.trim().to_owned()
        }
        "diacritics" => value
            .nfd()
            .filter(|c| !is_combining_mark(*c))
            .collect::<String>(),
        "querystring" => querystring(value, arg(0)),
        "jsonjoinarray" => jsonjoinarray(value, arg(0), arg(1)),
        // Elixir's clause takes exactly one layout; any other arity is an
        // unknown filter and leaves the value alone.
        "dateparse" | "timeparse" if args.len() == 1 => date::dateparse(value, arg(0), now),
        "timeago" | "reltime" => date::timeago(value, now),
        "fuzzytime" => date::fuzzytime(value, now),
        "strdump" | "hexdump" | "andmatch" => value.to_owned(),
        // Unknown filters pass through (Elixir logs a warning).
        _ => value.to_owned(),
    }
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
    )
}

fn htmldecode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';').filter(|end| *end <= 12) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn querystring(value: &str, param: &str) -> String {
    let query = value
        .split_once('?')
        .map_or(value, |(_, q)| q)
        .split('#')
        .next()
        .unwrap_or("");
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(k, _)| *k == param)
        .map(|(_, v)| crate::cardigann::template::urldecode(v))
        .unwrap_or_default()
}

fn jsonjoinarray(value: &str, path: &str, separator: &str) -> String {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(value) else {
        return value.to_owned();
    };
    let path = path.trim();
    let path = path.strip_prefix('$').unwrap_or(path);
    let path = path.strip_prefix('.').unwrap_or(path);
    let mut current = &json;
    for segment in path.split('.').filter(|s| !s.is_empty()) {
        let key = segment
            .strip_suffix("[*]")
            .or_else(|| segment.strip_suffix("[]"))
            .unwrap_or(segment);
        match current.get(key) {
            Some(v) => current = v,
            None => return value.to_owned(),
        }
    }
    match current {
        serde_json::Value::Array(items) => items
            .iter()
            .map(crate::cardigann::template::json_to_string)
            .collect::<Vec<_>>()
            .join(if separator.is_empty() {
                ", "
            } else {
                separator
            }),
        other => crate::cardigann::template::json_to_string(other),
    }
}

/// Apply `keywordsfilters` to a query string.
pub fn apply_keywords(
    filters: &[crate::cardigann::FilterSpec],
    value: &str,
    ctx: &crate::cardigann::template::TemplateContext,
) -> String {
    let mut out = value.to_owned();
    for filter in filters {
        let args: Vec<String> = filter
            .args
            .iter()
            .map(|arg| {
                crate::cardigann::template::render(&crate::cardigann::value_to_string(arg), ctx)
            })
            .collect();
        out = apply(&filter.name, &args, &out);
    }
    out
}

/// Convert a row's `term` fields into tracker terms.
pub fn row_terms(row: &BTreeMap<String, String>) -> Option<crate::model::TrackerTerms> {
    let mut attrs = std::collections::HashMap::new();
    for key in [
        "downloadvolumefactor",
        "uploadvolumefactor",
        "minimumratio",
        "minimumseedtime",
    ] {
        if let Some(value) = row.get(key) {
            attrs.insert(key.to_owned(), value.clone());
        }
    }
    crate::model::TrackerTerms::from_torznab(&attrs)
}
