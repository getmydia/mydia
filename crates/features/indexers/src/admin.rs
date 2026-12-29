//! State the admin Indexers page shows beside the connection list:
//! the FlareSolverr summary (`Mydia.Indexers.FlareSolverr.status/0`) and the
//! Cardigann engine picker's status (`EngineSwitcher.status/0`).

use std::time::Duration;

use chrono::NaiveDate;
use mydia_config::{Config, Source};
use mydia_net::Client;
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::cardigann::engine::Transition;
use crate::cardigann::prowlarr::EngineKind;
use crate::settings::{FLARESOLVERR_ENABLED, FLARESOLVERR_URL};

/// The saved FlareSolverr config: `enabled`, the `url`, whether one is set and
/// whether the environment supplies any of the settings (read-only rows).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FlareSolverrSummary {
    pub enabled: bool,
    pub url: Option<String>,
    pub configured: bool,
    /// An environment variable supplies `enabled` or `url`.
    pub env: bool,
    /// `healthy`, `unhealthy` or `disabled` (`FlareSolverr.status/0`).
    pub status: String,
    /// The reported version when healthy.
    pub version: Option<String>,
    /// Why the probe failed when unhealthy.
    pub error: Option<String>,
}

/// `FlareSolverr.config/0` plus the summary the Indexers row needs, without a
/// probe: `status` is `disabled` unless FlareSolverr is enabled with a URL.
#[must_use]
pub fn flaresolverr_summary(config: &Config) -> FlareSolverrSummary {
    let enabled_setting = config.resolve_def(&FLARESOLVERR_ENABLED);
    let url_setting = config.resolve_def(&FLARESOLVERR_URL);
    let enabled = config
        .typed(&FLARESOLVERR_ENABLED)
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let url = config
        .typed(&FLARESOLVERR_URL)
        .and_then(|v| v.as_str().map(str::to_owned))
        .filter(|u| !u.is_empty());
    FlareSolverrSummary {
        enabled,
        configured: url.is_some(),
        url,
        env: enabled_setting.source == Source::Env || url_setting.source == Source::Env,
        status: "disabled".to_owned(),
        version: None,
        error: None,
    }
}

/// `FlareSolverr.health_check/1`: a `sessions.list` against `{base}/v1`.
/// Returns the reported version, or the error text the badge tooltip shows.
pub async fn flaresolverr_probe(net: &Client, base_url: &str) -> Result<Option<String>, String> {
    let endpoint =
        flaresolverr_endpoint(base_url).ok_or_else(|| "Not a valid http(s) URL".to_owned())?;
    match net
        .post_json(
            &endpoint,
            &json!({"cmd": "sessions.list"}),
            Duration::from_secs(10),
        )
        .await
    {
        Ok(reply) if reply.status == 200 && reply.body.is_object() => Ok(reply
            .body
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_owned)),
        Ok(reply) => Err(format!("HTTP error: {}", reply.status)),
        Err(error) => Err(format!("Connection error: {error}")),
    }
}

/// The URL the modal's Test button probes.
#[derive(Debug, Clone, serde::Deserialize, ToSchema)]
pub struct FlareSolverrTestRequest {
    pub url: String,
}

/// A probe outcome: `healthy` with the reported version, or `unhealthy` with
/// the error text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FlareSolverrTestResult {
    pub status: String,
    pub version: Option<String>,
    pub error: Option<String>,
}

/// `FlareSolverr.endpoint/1`: `/v1` joined onto the base URL's own path; a
/// query or fragment is dropped. `None` unless an absolute http(s) URL.
pub(crate) fn flaresolverr_endpoint(base: &str) -> Option<String> {
    let mut url = url::Url::parse(base).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return None;
    }
    let path = format!("{}/v1", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(url.to_string())
}

/// The Cardigann engine picker (`EngineSwitcher.Status`): which engine is
/// chosen, which one serves, and how far getting Prowlarr's ready is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CardigannEngineStatus {
    /// Cardigann indexers are switched on (`ENABLE_CARDIGANN`).
    pub enabled: bool,
    /// `CARDIGANN_ENGINE` pins the engine.
    pub locked: bool,
    pub desired: EngineKind,
    pub active: EngineKind,
    /// Disk space the downloaded engine takes, `null` when there is none.
    pub cache_bytes: Option<u64>,
    /// Set until the chosen engine is active. `null` while Cardigann indexers
    /// are switched off: the choice is kept for when they are on.
    pub transition: Option<Transition>,
    /// The day the engines were compared with Prowlarr, which is what
    /// `verified_engines` of a definition rests on.
    pub verified_on: Option<NaiveDate>,
}

/// `CardigannSummary`: the engine serving searches, the library trackers and
/// the health of the enabled ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CardigannHealth {
    pub engine: EngineKind,
    pub enabled: u64,
    pub installed: u64,
    /// `healthy`, `unhealthy` or `unknown`, one per enabled tracker.
    pub trackers: Vec<String>,
}

/// `CardigannSummary.rollup_status/1`: a degraded tracker answered, only
/// slowly; one that needs a fresh login cannot search.
pub(crate) fn tracker_rollup(health: Option<&str>) -> &'static str {
    match health {
        Some("healthy" | "degraded") => "healthy",
        Some("unhealthy" | "needs_login") => "unhealthy",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::flaresolverr_endpoint;

    #[test]
    fn endpoint_keeps_the_path_and_drops_query_and_fragment() {
        assert_eq!(
            flaresolverr_endpoint("http://fs:8191/").as_deref(),
            Some("http://fs:8191/v1")
        );
        assert_eq!(
            flaresolverr_endpoint("https://host/proxy/fs/?x=1#y").as_deref(),
            Some("https://host/proxy/fs/v1")
        );
        assert_eq!(flaresolverr_endpoint("flaresolverr:8191"), None);
        assert_eq!(flaresolverr_endpoint("ftp://host"), None);
    }
}
