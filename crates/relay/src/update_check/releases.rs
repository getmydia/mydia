//! `MetadataRelay.UpdateCheck.Releases`: the newest Mydia server release,
//! read from GitHub every hour and held in memory, so an update check never
//! waits on GitHub.

use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use axum::http::HeaderMap;
use serde_json::Value;

use super::version::Version;
use crate::proxy::tmdb::decoded_body;
use crate::upstream::Upstream;

/// `update_check.releases_refresh_ms` in `config.exs`.
pub const REFRESH_INTERVAL: Duration = Duration::from_hours(1);

/// A release: the tag without its `v` and GitHub's `html_url` (whatever
/// JSON it was).
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub url: Value,
}

/// The two answers kept: `stable` for an install on a stable version, `any`
/// for one already on a pre-release.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Latest {
    pub stable: Option<Release>,
    pub any: Option<Release>,
}

/// Why a refresh kept the old answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    /// `{:error, {:http, status}}`.
    #[error("HTTP {0}")]
    Http(u16),
    /// `{:error, reason}`: `inspect/1` of Req's error.
    #[error("{0}")]
    Request(String),
    /// What `refresh/0` raises in Elixir (an undecodable body, a tag that is
    /// not a string).
    #[error("{0}")]
    Raised(String),
}

/// `Releases`' `:persistent_term`.
#[derive(Debug, Default)]
pub struct Releases {
    latest: RwLock<Latest>,
}

impl Releases {
    pub fn new() -> Releases {
        Releases::default()
    }

    /// `Releases.put/1`.
    pub fn put(&self, latest: Latest) {
        *self.latest.write().unwrap_or_else(PoisonError::into_inner) = latest;
    }

    /// The held answers.
    pub fn snapshot(&self) -> Latest {
        self.latest
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The newest release of any kind.
    pub fn latest(&self) -> Option<Release> {
        self.snapshot().any
    }

    /// `Releases.latest_for/1`: the newest of any kind for a pre-release
    /// client, otherwise the newest stable one.
    pub fn latest_for(&self, client_version: Option<&str>) -> Option<Release> {
        let latest = self.snapshot();
        let prerelease = client_version
            .and_then(Version::parse)
            .is_some_and(|v| v.is_prerelease());
        if prerelease {
            latest.any
        } else {
            latest.stable
        }
    }

    /// `Releases.refresh/0`: fetches the list once and stores the answer; the
    /// old one stays on failure.
    pub async fn refresh(&self, github: &Upstream) -> Result<(), RefreshError> {
        let query = [("per_page".to_owned(), "50".to_owned())];
        let reply = github
            .get("", &query, HeaderMap::new())
            .await
            .map_err(|e| RefreshError::Request(crate::proxy::tmdb::transport_reason(&e)))?;
        if reply.status != 200 {
            return Err(RefreshError::Http(reply.status));
        }
        let body = decoded_body(&reply).map_err(RefreshError::Raised)?;
        let Value::Array(releases) = body else {
            return Err(RefreshError::Http(200));
        };
        self.put(parse(&releases)?);
        Ok(())
    }
}

/// `Releases.parse/1`: the newest stable and the newest overall server
/// release of a GitHub release list. Only non-draft releases with a `v` and
/// a semantic version are considered; `Err` is the raise of a tag that is
/// not a string.
pub fn parse(releases: &[Value]) -> Result<Latest, RefreshError> {
    let mut candidates: Vec<(Version, Release)> = Vec::new();
    for release in releases {
        let Some(map) = release.as_object() else {
            continue;
        };
        let (Some(tag), Some(Value::Bool(false))) = (map.get("tag_name"), map.get("draft")) else {
            continue;
        };
        let Some(tag) = tag.as_str() else {
            return Err(RefreshError::Raised(
                "no function clause matching in Regex.run/3".to_owned(),
            ));
        };
        let Some(version) = tag_version(tag) else {
            continue;
        };
        let Some(parsed) = Version::parse(version) else {
            continue;
        };
        candidates.push((
            parsed,
            Release {
                version: version.to_owned(),
                url: map.get("html_url").cloned().unwrap_or(Value::Null),
            },
        ));
    }
    let newest = |stable_only: bool| {
        let mut best: Option<&(Version, Release)> = None;
        for candidate in &candidates {
            if stable_only && candidate.0.is_prerelease() {
                continue;
            }
            // `Enum.max_by`: the first of equal versions stays.
            if best.is_none_or(|b| candidate.0 > b.0) {
                best = Some(candidate);
            }
        }
        best.map(|(_, release)| release.clone())
    };
    Ok(Latest {
        stable: newest(true),
        any: newest(false),
    })
}

/// `~r/\Av(\d+\.\d+\.\d+(?:-[0-9A-Za-z.\-]+)?)\z/`: the part after the `v`.
fn tag_version(tag: &str) -> Option<&str> {
    let version = tag.strip_prefix('v')?;
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let mut parts = core.split('.');
    let numbers = [parts.next()?, parts.next()?, parts.next()?];
    if parts.next().is_some()
        || !numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if let Some(pre) = pre
        && (pre.is_empty()
            || !pre
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    {
        return None;
    }
    Some(version)
}
