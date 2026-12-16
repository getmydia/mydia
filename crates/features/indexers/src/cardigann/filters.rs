//! Cardigann result and keyword filters (`Mydia.Indexers.CardigannFilters`).
//!
//! SIMPLIFIED(cardigann): the string/encoding/url/regex/json filters match
//! Elixir. `dateparse`/`timeparse` translate common Go and .NET layouts;
//! other layouts pass through unchanged. `timeago`/`fuzzytime` cover the
//! common patterns ("now", "N unit ago", unix timestamps, ISO/RFC dates).

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use unicode_normalization::UnicodeNormalization as _;

/// Apply one filter to a value.
pub fn apply(name: &str, args: &[String], value: &str) -> String {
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
        "dateparse" | "timeparse" => dateparse(value, arg(0)),
        "timeago" | "reltime" => timeago(value),
        "fuzzytime" => fuzzytime(value),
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

fn dateparse(value: &str, layout: &str) -> String {
    let normalized = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Ok(dt) = DateTime::parse_from_rfc3339(&normalized) {
        return dt.with_timezone(&Utc).to_rfc3339();
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(&normalized) {
        return dt.with_timezone(&Utc).to_rfc3339();
    }
    let pattern = translate_layout(layout);
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(&normalized, &pattern) {
        return dt.and_utc().to_rfc3339();
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(&normalized, &pattern)
        && let Some(dt) = date.and_hms_opt(0, 0, 0)
    {
        return dt.and_utc().to_rfc3339();
    }
    value.to_owned()
}

fn translate_layout(layout: &str) -> String {
    let mut out = layout.to_owned();
    let map: &[(&str, &str)] = if layout.contains("yyyy") || layout.contains("yy") {
        &[
            ("yyyy", "%Y"),
            ("yy", "%y"),
            ("MMMM", "%B"),
            ("MMM", "%b"),
            ("MM", "%m"),
            ("dddd", "%A"),
            ("ddd", "%a"),
            ("dd", "%d"),
            ("HH", "%H"),
            ("hh", "%I"),
            ("mm", "%M"),
            ("ss", "%S"),
            ("tt", "%p"),
            ("zzz", "%z"),
        ]
    } else {
        &[
            ("2006", "%Y"),
            ("January", "%B"),
            ("Jan", "%b"),
            ("01", "%m"),
            ("02", "%d"),
            ("15", "%H"),
            ("03", "%I"),
            ("04", "%M"),
            ("05", "%S"),
            ("PM", "%p"),
            ("MST", "%Z"),
            ("-0700", "%z"),
            ("Z07:00", "%:z"),
        ]
    };
    for (from, to) in map {
        out = out.replace(from, to);
    }
    out
}

fn timeago(value: &str) -> String {
    let now = Utc::now();
    let input = value.trim().to_lowercase();
    if input.contains("now") || input.is_empty() {
        return now.to_rfc3339();
    }
    let cleaned = input
        .replace(',', " ")
        .replace("ago", " ")
        .replace("and", " ");
    let re = regex::Regex::new(r"([\d.]+)\s*([a-z]+)").ok();
    let mut seconds = 0.0f64;
    if let Some(re) = re {
        for caps in re.captures_iter(&cleaned) {
            let num = caps
                .get(1)
                .and_then(|m| m.as_str().parse::<f64>().ok())
                .unwrap_or(0.0);
            let unit = caps.get(2).map(|m| m.as_str()).unwrap_or("");
            let multiplier = if unit.starts_with("sec") || unit == "s" {
                1.0
            } else if unit.starts_with("min") || unit == "m" {
                60.0
            } else if unit.starts_with("hour") || unit.starts_with("hr") || unit == "h" {
                3600.0
            } else if unit.starts_with("day") || unit == "d" {
                86_400.0
            } else if unit.starts_with("week") || unit.starts_with("wk") || unit == "w" {
                604_800.0
            } else if unit.starts_with("month") || unit == "mo" {
                2_592_000.0
            } else if unit.starts_with("year") || unit == "y" {
                31_536_000.0
            } else {
                0.0
            };
            seconds += num * multiplier;
        }
    }
    (now - chrono::Duration::seconds(seconds.round() as i64)).to_rfc3339()
}

fn fuzzytime(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_lowercase();
    if lower.contains("now") {
        return Utc::now().to_rfc3339();
    }
    if lower == "today" || lower == "yesterday" {
        let days = i64::from(lower != "today");
        return (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
    }
    if let Ok(seconds) = trimmed.parse::<i64>()
        && let Some(dt) = DateTime::from_timestamp(seconds, 0)
    {
        return dt.to_rfc3339();
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return dt.with_timezone(&Utc).to_rfc3339();
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return dt.with_timezone(&Utc).to_rfc3339();
    }
    if lower.contains("ago") {
        return timeago(trimmed);
    }
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d",
        "%d.%m.%Y %H:%M",
        "%d.%m.%Y",
        "%m/%d/%Y",
    ] {
        if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            return dt.and_utc().to_rfc3339();
        }
        if let Ok(date) = chrono::NaiveDate::parse_from_str(trimmed, fmt)
            && let Some(dt) = date.and_hms_opt(0, 0, 0)
        {
            return dt.and_utc().to_rfc3339();
        }
    }
    value.to_owned()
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
