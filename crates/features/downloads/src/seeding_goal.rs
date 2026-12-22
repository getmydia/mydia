//! Seeding-goal checks (`Mydia.Downloads.SeedingGoal`).
//!
//! A download is held to the tracker terms frozen on it at grab
//! (`download.metadata["tracker_terms"]`) and, when it belongs to the
//! built-in client, also to the operator's seeding target. Both must be met:
//! neither can lower the other, and a target never releases a private
//! torrent whose rules are unknown.

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::built_in::config::SeedingTarget;
use crate::model::DownloadView;
use crate::settings::BUILT_IN_NAME;

/// Progress toward a download's seeding goal, for display
/// (`SeedingGoal.for_download/2`). `required_*` are the tracker's minimums
/// and `target_*` the operator's target; they are never merged. Times are in
/// seconds.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SeedingGoalView {
    pub tracker: Option<String>,
    pub private: Option<bool>,
    pub required_ratio: Option<f64>,
    pub required_seed_time: Option<i64>,
    pub target_ratio: Option<f64>,
    pub target_seed_time: Option<i64>,
    /// `None` when the client does not hold the torrent now.
    pub ratio: Option<f64>,
    /// May be a wall-clock estimate, which the tracker terms accept.
    pub seeding_time: Option<i64>,
    /// Seed time the client reported or Mydia observed, which the operator's
    /// target is judged on.
    pub target_seeding_time: Option<i64>,
    /// The operator's target alone, true when there is none.
    pub target_met: bool,
    pub met: bool,
}

/// The operator's target when it applies to a download of `client`: only the
/// built-in client's downloads are held to it.
#[must_use]
pub(crate) fn target_for(
    client: Option<&str>,
    target: Option<SeedingTarget>,
) -> Option<SeedingTarget> {
    target.filter(|_| client == Some(BUILT_IN_NAME))
}

/// Whether the operator's target is reached, by its ratio or its seed time.
/// `counted` is seed time the client reported or Mydia observed, never a
/// wall-clock estimate, so a torrent that finished long ago does not meet a
/// new target at once.
#[must_use]
pub(crate) fn target_met(
    target: Option<&SeedingTarget>,
    ratio: Option<f64>,
    counted: Option<i64>,
) -> bool {
    target.is_none_or(|target| {
        reached(ratio, target.ratio)
            || reached(
                counted.map(|v| v as f64),
                target.seed_time.map(|v| v as f64),
            )
    })
}

/// True when a polled row shows its torrent seeding right now, not in a
/// stale snapshot.
#[must_use]
pub(crate) fn currently_seeding(row: &DownloadView) -> bool {
    row.status == "seeding" && row.status_as_of.is_none()
}

/// `SeedingGoal.for_download/2`: `None` when no goal applies. `target` is
/// the operator's target of the built-in client, if any.
#[must_use]
pub(crate) fn for_view(
    row: &DownloadView,
    target: Option<SeedingTarget>,
    now: DateTime<Utc>,
) -> Option<SeedingGoalView> {
    let target = target_for(row.download_client.as_deref(), target);
    let terms = row.metadata.get("tracker_terms");
    if !terms_apply(terms) && target.is_none() {
        return None;
    }
    let counted = row
        .seeding_time
        .or_else(|| crate::observed_seed_time::seconds(&row.metadata));
    let seeding_time = seeding_time(
        counted,
        currently_seeding(row),
        row.client_completed_at,
        row.db_completed_at,
        now,
    );
    // Without the torrent in the client the row's 0.0 is a placeholder.
    let ratio = (row.in_client == Some(true)).then_some(row.ratio);
    let target_met = target_met(target.as_ref(), ratio, counted);
    let number = |key: &str| {
        terms
            .and_then(|terms| terms.get(key))
            .and_then(Value::as_f64)
    };
    Some(SeedingGoalView {
        tracker: row.indexer.clone(),
        private: terms
            .and_then(|terms| terms.get("private"))
            .and_then(Value::as_bool),
        required_ratio: number("minimum_ratio"),
        required_seed_time: number("minimum_seed_time").map(|seconds| seconds as i64),
        target_ratio: target.and_then(|target| target.ratio),
        target_seed_time: target.and_then(|target| target.seed_time),
        ratio,
        seeding_time,
        target_seeding_time: counted,
        target_met,
        met: met(terms, ratio, seeding_time) && target_met,
    })
}

/// `SeedingGoal.applies?/1`: whether the frozen tracker terms ask the download
/// to keep seeding (`private`, `minimum_ratio` or `minimum_seed_time`).
#[must_use]
pub(crate) fn terms_apply(terms: Option<&Value>) -> bool {
    let Some(terms) = terms else {
        return false;
    };
    terms.get("private").and_then(Value::as_bool) == Some(true)
        || terms.get("minimum_ratio").and_then(Value::as_f64).is_some()
        || terms
            .get("minimum_seed_time")
            .and_then(Value::as_f64)
            .is_some()
}

/// `SeedingGoal.goal_applies?/1` for a metadata map.
#[must_use]
pub(crate) fn goal_applies(metadata: &Value) -> bool {
    terms_apply(metadata.get("tracker_terms"))
}

fn reached(value: Option<f64>, required: Option<f64>) -> bool {
    matches!((value, required), (Some(v), Some(r)) if v >= r)
}

/// `SeedingGoal.met?/3`: whether `ratio` and `seeding_time` (seconds) meet the
/// terms. Unknown progress never meets a requirement.
#[must_use]
pub(crate) fn met(terms: Option<&Value>, ratio: Option<f64>, seeding_time: Option<i64>) -> bool {
    if !terms_apply(terms) {
        return true;
    }
    let Some(terms) = terms else {
        return false;
    };
    let minimum_ratio = terms.get("minimum_ratio").and_then(Value::as_f64);
    let minimum_seed_time = terms.get("minimum_seed_time").and_then(Value::as_f64);
    reached(ratio, minimum_ratio) || reached(seeding_time.map(|v| v as f64), minimum_seed_time)
}

/// `SeedingGoal.seeding_time/5`: seconds a torrent has seeded, from what the
/// client reported, otherwise, while the client says it is seeding, the time
/// since the client's completion or else the download's `completed_at`.
#[must_use]
pub(crate) fn seeding_time(
    reported: Option<i64>,
    seeding: bool,
    client_completed_at: Option<DateTime<Utc>>,
    download_completed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<i64> {
    if let Some(reported) = reported
        && reported >= 0
    {
        return Some(reported);
    }
    if !seeding {
        return None;
    }
    let completed_at = client_completed_at.or(download_completed_at)?;
    Some((now - completed_at).num_seconds().max(0))
}
