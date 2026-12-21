//! Seeding-goal checks (`Mydia.Downloads.SeedingGoal`).
//!
//! The built-in client's operator seeding target is not ported yet (NEXT-11),
//! so only the tracker terms frozen in `download.metadata["tracker_terms"]`
//! are checked.

use chrono::{DateTime, Utc};
use serde_json::Value;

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
