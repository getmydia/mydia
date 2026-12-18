//! Automatic grab delay (`Mydia.Indexers.GrabDelay`).
//!
//! Decides whether an automatic search grabs its best release now or waits for
//! better ones, per the quality profile's `grab_delay_hours`. The clock starts
//! at the oldest `published_at` in the ranked list; a missing date counts as
//! old, and a date in the future cannot stretch the wait past the delay.

use chrono::{DateTime, Duration, Utc};

use crate::profile_limits;
use crate::ranking::{RankedResult, RankingOptions, score_quality};

/// `GrabDelay.select/4`'s decision.
#[derive(Debug, Clone, PartialEq)]
pub enum GrabDecision {
    /// No ranked releases to consider.
    None,
    /// Grab the best ranked result now.
    Grab(RankedResult),
    /// Hold the best ranked result until `until`.
    Wait {
        until: DateTime<Utc>,
        best: RankedResult,
    },
}

/// `GrabDelay.select/4`.
pub fn select(
    ranked: Vec<RankedResult>,
    opts: &RankingOptions,
    now: DateTime<Utc>,
    bypass: bool,
) -> GrabDecision {
    let mut ranked = ranked;
    if ranked.is_empty() {
        return GrabDecision::None;
    }
    let best = ranked.remove(0);
    let profile = opts.quality_profile.as_ref();
    let hours = profile
        .map(|profile| profile.grab_delay_hours)
        .filter(|hours| *hours > 0)
        .unwrap_or(0);

    if bypass || hours == 0 || meets_cutoff(&best, opts) {
        return GrabDecision::Grab(best);
    }
    by_age(&ranked, best, hours, now)
}

fn meets_cutoff(best: &RankedResult, opts: &RankingOptions) -> bool {
    let Some(profile) = opts.quality_profile.as_ref() else {
        return false;
    };
    let Some(cutoff) = profile.upgrade_until_score else {
        return false;
    };
    let sized = profile_limits::per_episode_sized(&best.result, opts.episode_count);
    let (score, _violations) = score_quality(&sized, profile, opts.media_type);
    score >= f64::from(cutoff)
}

fn by_age(
    rest: &[RankedResult],
    best: RankedResult,
    hours: i32,
    now: DateTime<Utc>,
) -> GrabDecision {
    let mut dates: Vec<Option<DateTime<Utc>>> = vec![best.result.published_at];
    dates.extend(rest.iter().map(|entry| entry.result.published_at));
    if dates.iter().any(Option::is_none) {
        return GrabDecision::Grab(best);
    }
    let oldest = dates.into_iter().flatten().min().unwrap_or(now);
    let delay = Duration::hours(i64::from(hours));
    let oldest_until = oldest + delay;
    let cap_until = now + delay;
    let until = oldest_until.min(cap_until);
    if now < until {
        GrabDecision::Wait { until, best }
    } else {
        GrabDecision::Grab(best)
    }
}
