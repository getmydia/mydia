//! Availability of a movie or show: a port of Elixir's
//! `Mydia.Media.AvailabilityStatus` (`for_movie/4`, `for_series/3`).
//!
//! `state` answers "do we have this?" and `monitored` answers "are we trying
//! to get it?"; they stay separate so an unmonitored item still shows as
//! missing (muted).

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// An availability state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = LibraryStatus)]
pub enum Status {
    Missing,
    Partial,
    Downloaded,
    Downloading,
    Upcoming,
    Tba,
}

impl Status {
    /// Parses the `progress` filter value, as Elixir's `ListingParams` does
    /// (`tba` is not a filter value; anything unrecognised is `None`).
    pub fn parse_filter(s: &str) -> Option<Status> {
        match s {
            "missing" => Some(Status::Missing),
            "partial" => Some(Status::Partial),
            "downloading" => Some(Status::Downloading),
            "downloaded" => Some(Status::Downloaded),
            "upcoming" => Some(Status::Upcoming),
            _ => None,
        }
    }
}

/// A row's availability. `monitored` is whether anything is chasing it,
/// which for a show also needs a monitored episode (see [`for_series`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryAvailability)]
pub struct Availability {
    pub state: Status,
    pub monitored: bool,
}

/// Episode counts over one scope of a show: every episode, or the monitored
/// ones. `expected` counts episodes aired on or before today plus any that
/// already have a version file; `downloaded` those with a version file;
/// `downloading` those with an active download.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct EpisodeCounts {
    pub total: i64,
    pub expected: i64,
    pub downloaded: i64,
    pub downloading: i64,
}

/// Elixir `for_movie/4`: files win, then an active download, then upcoming
/// while the release date is after `today`; a missing release date counts as
/// released.
pub(crate) fn for_movie(
    file_count: i64,
    downloading: bool,
    release_date: Option<NaiveDate>,
    monitored: bool,
    today: NaiveDate,
) -> Availability {
    let state = if file_count > 0 {
        Status::Downloaded
    } else if downloading {
        Status::Downloading
    } else if release_date.is_some_and(|d| d > today) {
        Status::Upcoming
    } else {
        Status::Missing
    };
    Availability { state, monitored }
}

/// Elixir `for_series/3`. Classified over the monitored episodes when there
/// are any, else over all of them. Returns the availability and the scope
/// used (its `downloaded`/`expected` are the row's x/y episode count).
pub(crate) fn for_series(
    all: EpisodeCounts,
    monitored: EpisodeCounts,
    show_monitored: bool,
) -> (Availability, EpisodeCounts) {
    let scope = if monitored.total == 0 { all } else { monitored };
    let state = if scope.expected > 0 && scope.downloaded == scope.expected {
        Status::Downloaded
    } else if scope.downloading > 0 {
        Status::Downloading
    } else if scope.total > 0 && scope.expected == 0 {
        Status::Upcoming
    } else if scope.downloaded > 0 {
        Status::Partial
    } else {
        Status::Missing
    };
    (
        Availability {
            state,
            monitored: show_monitored && (all.total == 0 || monitored.total > 0),
        },
        scope,
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn counts(total: i64, expected: i64, downloaded: i64, downloading: i64) -> EpisodeCounts {
        EpisodeCounts {
            total,
            expected,
            downloaded,
            downloading,
        }
    }

    #[test]
    fn movie_rules() {
        let today = d("2026-06-15");
        let st = |f, dl, rd: Option<&str>| for_movie(f, dl, rd.map(d), true, today).state;
        assert_eq!(st(1, true, Some("2030-01-01")), Status::Downloaded);
        assert_eq!(st(0, true, Some("2030-01-01")), Status::Downloading);
        assert_eq!(st(0, false, Some("2026-06-16")), Status::Upcoming);
        assert_eq!(st(0, false, Some("2026-06-15")), Status::Missing);
        assert_eq!(st(0, false, None), Status::Missing);
        assert!(!for_movie(0, false, None, false, today).monitored);
    }

    #[test]
    fn series_rules() {
        let none = EpisodeCounts::default();
        let st = |all, mon| for_series(all, mon, true).0.state;
        assert_eq!(st(counts(3, 2, 2, 0), none), Status::Downloaded);
        assert_eq!(st(counts(3, 2, 1, 1), none), Status::Downloading);
        assert_eq!(st(counts(3, 0, 0, 0), none), Status::Upcoming);
        assert_eq!(st(counts(3, 2, 1, 0), none), Status::Partial);
        assert_eq!(st(counts(3, 2, 0, 0), none), Status::Missing);
        assert_eq!(st(none, none), Status::Missing);
        // Monitored scope wins when it has episodes.
        assert_eq!(
            st(counts(3, 3, 1, 0), counts(1, 1, 1, 0)),
            Status::Downloaded
        );
        assert!(for_series(none, none, true).0.monitored);
        assert!(!for_series(counts(1, 1, 0, 0), none, true).0.monitored);
        assert!(!for_series(none, none, false).0.monitored);
    }

    #[test]
    fn progress_filter_values() {
        assert_eq!(Status::parse_filter("partial"), Some(Status::Partial));
        assert_eq!(Status::parse_filter("tba"), None);
        assert_eq!(Status::parse_filter("x"), None);
    }
}
