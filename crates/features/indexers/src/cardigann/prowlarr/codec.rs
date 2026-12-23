//! Mydia's settings, queries, sessions and releases in the engine's terms, and
//! back (`Mydia.Indexers.Cardigann.Wasm.Codec`).
//!
//! The guest's error texts quote tracker pages and URLs that carry passkeys, so
//! none of them is passed on: every message here is fixed.

use std::collections::BTreeMap;

use chrono::DateTime;
use mydia_cardigann_engine::{
    CallError, EngineError, Header, Query, QueryKind, Release, Session, Setting,
};
use serde_json::Value;

use super::host::HostReport;
use crate::adapters::SearchOptions;
use crate::cardigann::ParsedDefinition;
use crate::error::IndexerError;
use crate::model::{SearchResult, TrackerTerms};

/// Prowlarr's own setting for the site to use. Not a definition's.
const BASE_URL: &str = "baseUrl";

/// The definition's stored settings as the guest takes them, by name.
///
/// `base_url` picks the mirror. It gets the trailing slash a definition's own
/// links have: without it, resolving a path drops the last segment of a link
/// like `https://host/sub`.
#[must_use]
pub fn guest_settings(
    config: &Value,
    parsed: &ParsedDefinition,
    base_url: Option<&str>,
) -> Vec<Setting> {
    let mut settings: BTreeMap<&str, String> = config
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, value)| !blank(value))
        .map(|(name, value)| (name.as_str(), setting_text(value)))
        .collect();

    // The built-in engine takes cookies from `cookies`, Prowlarr from `cookie`,
    // and only a definition that declares one has a use for it.
    let declares = |name: &str| parsed.settings.iter().any(|setting| setting.name == name);
    if !declares("cookies")
        && let Some(cookies) = settings.remove("cookies")
        && declares("cookie")
    {
        settings.entry("cookie").or_insert(cookies);
    }

    if let Some(base) = base_url {
        settings.insert(BASE_URL, format!("{}/", base.trim_end_matches('/')));
    }
    settings
        .into_iter()
        .map(|(name, value)| Setting {
            name: name.to_owned(),
            value,
        })
        .collect()
}

fn blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

fn setting_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(setting_text).collect();
            items.join("; ")
        }
        other => other.to_string(),
    }
}

pub(super) fn query(term: &str, opts: &SearchOptions) -> Query {
    let kind = if opts.season.is_some() || opts.episode.is_some() {
        QueryKind::Tv
    } else if opts.imdb_id.is_some() || opts.tmdb_id.is_some() {
        QueryKind::Movie
    } else {
        QueryKind::Search
    };
    Query {
        kind,
        term: term.to_owned(),
        categories: opts.categories.clone(),
        imdb_id: opts.imdb_id.clone(),
        tmdb_id: opts.tmdb_id,
        tvdb_id: opts.tvdb_id,
        season: opts.season,
        episode: opts.episode.map(|episode| episode.to_string()),
        // `SearchOptions::limit` counts releases left after the filters.
        limit: None,
        offset: None,
    }
}

/// Cookies by name.
pub(super) type Cookies = BTreeMap<String, String>;

/// Stored `name=value` strings. Attributes such as `; Path=/` are not part of
/// what a client sends back.
pub(super) fn stored_cookies(stored: &[String]) -> Cookies {
    stored
        .iter()
        .filter_map(|cookie| cookie.split(';').next()?.split_once('='))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .filter(|(name, _)| !name.is_empty())
        .collect()
}

pub(super) fn session(cookies: &Cookies) -> Session {
    Session {
        cookies: cookies
            .iter()
            .map(|(name, value)| Header {
                name: name.clone(),
                value: value.clone(),
            })
            .collect(),
        // Mydia keeps a session until the tracker stops accepting it.
        expires_unix: None,
    }
}

pub(super) fn session_cookies(session: Session) -> Cookies {
    let cookies = session.cookies.into_iter();
    cookies.map(|cookie| (cookie.name, cookie.value)).collect()
}

pub(super) fn cookie_strings(cookies: &Cookies) -> Vec<String> {
    cookies
        .iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}

/// `None` for a release there is no way to download.
pub(super) fn search_result(
    release: Release,
    parsed: &ParsedDefinition,
    indexer: &str,
) -> Option<SearchResult> {
    let given = |url: Option<String>| url.filter(|url| !url.is_empty());
    let download_url = given(release.download_url).or_else(|| given(release.magnet_url))?;
    // Prowlarr's peers include the seeders.
    let leechers = release
        .seeders
        .zip(release.peers)
        .map(|(seeders, peers)| i64::from(peers.saturating_sub(seeders).max(0)));
    let factor = |value: Option<f64>| value.filter(|value| *value >= 0.0);
    let terms = TrackerTerms {
        private: parsed.private(),
        minimum_ratio: factor(release.minimum_ratio),
        minimum_seed_time: release.minimum_seed_time.filter(|seconds| *seconds >= 0),
        download_volume_factor: factor(release.download_volume_factor),
        upload_volume_factor: factor(release.upload_volume_factor),
    };
    Some(SearchResult {
        guid: Some(release.guid)
            .filter(|guid| !guid.is_empty())
            .or_else(|| Some(download_url.clone())),
        info_url: given(release.info_url),
        category: release.categories.first().copied(),
        published_at: release
            .publish_unix
            .and_then(|seconds| DateTime::from_timestamp(seconds, 0)),
        tmdb_id: release.tmdb_id,
        tvdb_id: release.tvdb_id,
        imdb_id: release.imdb_id,
        download_protocol: Some("torrent".to_owned()),
        terms: terms.nil_if_empty(),
        ..SearchResult::new(
            release.title.clone(),
            release.size.unwrap_or(0),
            release.seeders.map(i64::from),
            leechers,
            download_url,
            indexer,
        )
        .with_quality(&release.title)
    })
}

pub(super) fn timed_out() -> IndexerError {
    IndexerError::Timeout("Timed out".to_owned())
}

/// What stopped a tracker's answer: the proxy, else a form or a login the host
/// kept back, else `status`, else nothing answered.
///
/// A 401, 403 or 404 beside a refused form comes of not being logged in, or of
/// a file that form had to unlock. An outage or a rate limit does not.
pub(super) fn tracker_failure(status: Option<u16>, report: &HostReport) -> IndexerError {
    if let Some(refused) = withheld(report)
        && report.proxy_error.is_none()
        && status.is_none_or(|status| status < 500 && status != 429)
    {
        return refused;
    }
    match (&report.proxy_error, status) {
        (Some(proxy), Some(status)) => IndexerError::search_failed_status(proxy, status),
        (Some(proxy), None) => IndexerError::ConnectionFailed(proxy.clone()),
        // As the built-in engine reports it, which is what pauses the indexer.
        (None, Some(429)) => rate_limited(report),
        (None, Some(status)) if status >= 500 => {
            IndexerError::search_failed_status(format!("Server error: HTTP {status}"), status)
        }
        (None, Some(status)) => {
            IndexerError::search_failed_status(format!("HTTP {status}"), status)
        }
        (None, None) => no_answer(report),
    }
}

fn no_answer(report: &HostReport) -> IndexerError {
    if report.refused_address {
        return refused_address();
    }
    IndexerError::ConnectionFailed(match &report.unresolved_host {
        // Nobody was asked, so nobody failed to answer.
        Some(host) => format!("Could not look up the name {host}"),
        None => "No answer from the tracker".to_owned(),
    })
}

fn refused_address() -> IndexerError {
    IndexerError::ConnectionFailed("The Prowlarr engine may not connect to this address".to_owned())
}

/// The form or login the host did not send.
fn withheld(report: &HostReport) -> Option<IndexerError> {
    let refused = report.refused_site.as_deref().map(refused_form);
    refused.or_else(|| report.insecure_site.as_deref().map(refused_cleartext))
}

/// The built-in engine refuses these too, with a text of its own that quotes
/// the whole address.
fn refused_cleartext(site: &str) -> IndexerError {
    IndexerError::ConnectionFailed(format!(
        "Refused to send a login or form to {site}, which is not reached over https"
    ))
}

/// Like the built-in login's text for a redirect to another host.
fn refused_form(site: &str) -> IndexerError {
    IndexerError::ConnectionFailed(format!(
        "Refused to send a form to {site}, which is not one of this indexer's hosts"
    ))
}

fn rate_limited(report: &HostReport) -> IndexerError {
    let retry_after = report.retry_after_ms.and_then(|ms| u64::try_from(ms).ok());
    IndexerError::rate_limited("Rate limit exceeded", retry_after, None, None)
}

pub(super) fn call_failure(error: &CallError, report: &HostReport) -> IndexerError {
    let error = match error {
        CallError::Deadline => return timed_out(),
        CallError::Guest(error) => error,
        CallError::Instantiate(_) | CallError::Trap(_) | CallError::MemoryLimit => {
            return IndexerError::search_failed("The Prowlarr engine failed");
        }
    };
    match error {
        // It had nothing to log in with.
        EngineError::LoginFailed(_) | EngineError::CaptchaRequired(_)
            if report.insecure_site.is_some() =>
        {
            tracker_failure(report.last_status, report)
        }
        EngineError::LoginFailed(_) => {
            IndexerError::AuthenticationFailed("The tracker refused the login".to_owned())
        }
        EngineError::CaptchaRequired(_) => {
            IndexerError::LoginRequired("The tracker's login needs a person".to_owned())
        }
        EngineError::RequestLimit(_) => rate_limited(report),
        EngineError::Cloudflare(_) => {
            IndexerError::search_failed("The tracker is behind a Cloudflare challenge")
        }
        // A `download:` block that got no page to look in ends here too.
        EngineError::ParseFailed(_) => failed_request(report).unwrap_or_else(|| {
            IndexerError::ParseError("The tracker's answer could not be read".to_owned())
        }),
        EngineError::Http(text) => http_failure(text, report),
        EngineError::Internal(_) => IndexerError::search_failed("The Prowlarr engine failed"),
    }
}

/// `text` starts with the host's own error case when a request got no answer.
/// Only the start is read: the rest can quote the tracker.
fn http_failure(text: &str, report: &HostReport) -> IndexerError {
    if report.proxy_error.is_some() {
        return tracker_failure(None, report);
    }
    if text.starts_with("timeout: ") {
        return timed_out();
    }
    if text.starts_with("connect: ") {
        return no_answer(report);
    }
    if text.starts_with("blocked: ") {
        return withheld(report).unwrap_or_else(refused_address);
    }
    if text.starts_with("other: ") {
        return IndexerError::search_failed("The request to the tracker failed");
    }
    failed_request(report)
        .unwrap_or_else(|| IndexerError::search_failed("The tracker did not answer with a torrent"))
}

/// Why the call's last request failed, if it did, or a form or login before it.
fn failed_request(report: &HostReport) -> Option<IndexerError> {
    let failed = match report.last_status {
        Some(status) => status >= 400,
        None => {
            report.requests > 0
                || report.proxy_error.is_some()
                || report.unresolved_host.is_some()
                || report.refused_address
        }
    };
    (failed || withheld(report).is_some()).then(|| tracker_failure(report.last_status, report))
}
