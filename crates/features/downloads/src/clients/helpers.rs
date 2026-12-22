//! Shared parsing, priority and failure helpers for download client adapters.

use chrono::{DateTime, Utc};
use serde_json::Value;

use crate::model::AddOptions;

pub const BYTES_PER_MIB: i64 = 1_048_576;

pub fn parse_size_mb_to_bytes(value: Option<&Value>) -> i64 {
    let Some(value) = value else { return 0 };
    let mb = match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    (mb * BYTES_PER_MIB as f64).round() as i64
}

pub fn parse_size_bytes(value: Option<&Value>) -> i64 {
    let Some(value) = value else { return 0 };
    match value {
        Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|f| f.round() as i64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse::<f64>().map_or(0, |f| f.round() as i64),
        _ => 0,
    }
}

pub fn parse_timestamp_unix(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let seconds = match value? {
        Value::Number(n) => n.as_i64()?,
        Value::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    if seconds <= 0 {
        return None;
    }
    DateTime::from_timestamp(seconds, 0)
}

pub fn parse_non_negative_i64(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64().filter(|v| *v >= 0),
        Value::String(s) => s.trim().parse::<i64>().ok().filter(|v| *v >= 0),
        _ => None,
    }
}

pub fn value_str<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

pub fn value_i64(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

pub fn value_f64(value: &Value, key: &str) -> f64 {
    value
        .get(key)
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0.0)
}

/// `Priority.resolve/3`: a `priority_profile` override, else `default`.
pub fn resolve_priority(
    atom: Option<&str>,
    profile: &Value,
    default: Option<Value>,
) -> Option<Value> {
    let atom = atom?;
    if !matches!(atom, "verylow" | "low" | "normal" | "high" | "veryhigh") {
        return default;
    }
    profile.get(atom).cloned().or(default)
}

pub fn priority_atom_from_opts(opts: &AddOptions) -> Option<&str> {
    opts.priority.as_deref()
}

/// `FailureCategory.slug/1`.
pub fn failure_category_slug(category: Option<&str>) -> &'static str {
    match category {
        Some("no_peers") => "no_peers",
        Some("missing_files") => "missing_files",
        Some("rejected_content") => "rejected_content",
        Some("provider_error") => "provider_error",
        _ => "client_reported_failure",
    }
}

pub fn failure_category_label(category: &str) -> &'static str {
    match category {
        "no_peers" => "no peers",
        "missing_files" => "missing files",
        "rejected_content" => "rejected content",
        "provider_error" => "provider error",
        "client_reported_failure" => "client reported failure",
        _ => "client reported failure",
    }
}

/// `FailureCategory.message/3`.
pub fn failure_message(
    client: Option<&str>,
    category: Option<&str>,
    detail: Option<&str>,
) -> String {
    let subject = client
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("Download client");
    let detail = detail.filter(|v| !v.trim().is_empty());
    match (category, detail) {
        (None, None) => "Download failed in client".to_owned(),
        (None, Some(detail)) => format!("{subject} reported: {detail}"),
        (Some(category), None) => {
            format!("{subject} reported {}", failure_category_label(category))
        }
        (Some(category), Some(detail)) => format!(
            "{subject} reported {}: {detail}",
            failure_category_label(category)
        ),
    }
}

/// Redacts credential-bearing query parameters, URL userinfo and key-like path
/// parts (UNIT3D's `/torrent/download/<id>.<rsskey>`) for logging, blacklist
/// storage and the admin page (display only).
pub fn redact_url(url: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(url) else {
        return url.to_owned();
    };
    let mut changed = false;
    if parsed.has_host() {
        let redacted = redact_path(parsed.path());
        if redacted != parsed.path() {
            parsed.set_path(&redacted);
            changed = true;
        }
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        changed = true;
    }
    if parsed.query().is_some() {
        let sensitive_key = |key: &str| {
            let lower = key.to_ascii_lowercase();
            ["key", "pass", "secret", "auth", "token"]
                .iter()
                .any(|needle| lower.contains(needle))
        };
        let pairs: Vec<(String, String)> = parsed
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        // A URL carrying no credentials comes back byte for byte, as in Elixir.
        if pairs.iter().any(|(k, _)| sensitive_key(k)) {
            let mut serializer = parsed.query_pairs_mut();
            serializer.clear();
            for (k, v) in pairs {
                let v = if sensitive_key(&k) { "[REDACTED]" } else { &v };
                serializer.append_pair(&k, v);
            }
            changed = true;
        }
    }
    if changed {
        parsed.to_string()
    } else {
        url.to_owned()
    }
}

const REDACTED_PATH_PART: &str = "%5BREDACTED%5D";

/// Redacts the segments of `path` (or the dot-separated parts of one, split on
/// literal and encoded dots) that look like a key, as Elixir's `redact_path/1`.
fn redact_path(path: &str) -> String {
    path.split('/')
        .map(|segment| {
            let mut out = String::new();
            let mut part = String::new();
            let mut rest = segment;
            while let Some(ch) = rest.chars().next() {
                let separator = if ch == '.' {
                    Some(1)
                } else if rest.len() >= 3
                    && rest.is_char_boundary(3)
                    && rest[..3].eq_ignore_ascii_case("%2e")
                {
                    Some(3)
                } else {
                    None
                };
                if let Some(width) = separator {
                    out.push_str(&redact_path_part(&std::mem::take(&mut part)));
                    out.push_str(&rest[..width]);
                    rest = &rest[width..];
                } else {
                    part.push(ch);
                    rest = &rest[ch.len_utf8()..];
                }
            }
            out.push_str(&redact_path_part(&part));
            out
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn redact_path_part(part: &str) -> String {
    if secret_like(&percent_decode(part)) {
        REDACTED_PATH_PART.to_owned()
    } else {
        part.to_owned()
    }
}

pub(crate) fn percent_decode(part: &str) -> String {
    let bytes = part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2)))
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| part.to_owned())
}

/// Elixir's `secret_like?/1`: at least 24 characters of `[A-Za-z0-9_-]`, with
/// a letter, a digit and a 16-character alphanumeric run.
fn secret_like(part: &str) -> bool {
    part.chars().count() >= 24
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && part.chars().any(|c| c.is_ascii_alphabetic())
        && part.chars().any(|c| c.is_ascii_digit())
        && part.split(['_', '-']).any(|run| run.len() >= 16)
}

pub fn sanitize_failure_detail(detail: Option<&str>) -> Option<String> {
    let detail = detail?.trim();
    if detail.is_empty() {
        return None;
    }
    let redacted = redact_url(detail);
    Some(redacted.chars().take(200).collect())
}

/// Filter a parsed status list by the adapter's `:filter` option.
pub fn filter_statuses(
    statuses: Vec<crate::model::DownloadStatus>,
    filter: Option<&str>,
) -> Vec<crate::model::DownloadStatus> {
    let Some(filter) = filter else {
        return statuses;
    };
    if filter == "all" {
        return statuses;
    }
    statuses
        .into_iter()
        .filter(|status| match filter {
            "downloading" => status.state == crate::model::DownloadState::Downloading,
            "seeding" => status.state == crate::model::DownloadState::Seeding,
            "paused" => status.state == crate::model::DownloadState::Paused,
            "completed" => {
                status.progress >= 100.0 || status.state == crate::model::DownloadState::Completed
            }
            "active" => status.download_speed > 0 || status.upload_speed > 0,
            "inactive" => status.download_speed == 0 && status.upload_speed == 0,
            _ => true,
        })
        .collect()
}

pub fn parse_eta(value: Option<&Value>, min: i64) -> Option<i64> {
    match value? {
        Value::Number(n) => n.as_i64().filter(|v| *v >= min),
        Value::String(s) => s.trim().parse::<i64>().ok().filter(|v| *v >= min),
        _ => None,
    }
}

#[cfg(test)]
mod redact_tests {
    use super::redact_url;

    #[test]
    fn key_like_path_parts_are_redacted() {
        assert_eq!(
            redact_url("https://indexer.example/details/a1b2c3a1b2c3a1b2c3a1b2c3a1b2c3a1b2c3"),
            "https://indexer.example/details/%5BREDACTED%5D"
        );
        assert_eq!(
            redact_url("https://t.example/torrent/download/42.a1b2c3a1b2c3a1b2c3a1b2c3a1b2"),
            "https://t.example/torrent/download/42.%5BREDACTED%5D"
        );
    }

    #[test]
    fn ordinary_urls_are_untouched() {
        for url in [
            "https://indexer.example/details/some-release-name",
            "https://indexer.example/details/1234567890",
            "magnet:?xt=urn:btih:abc",
            "not a url",
        ] {
            assert_eq!(redact_url(url), url);
        }
    }
}
