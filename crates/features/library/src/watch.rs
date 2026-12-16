//! Watch-state rollups over progress rows: Elixir's `Playback.WatchStatus`
//! (`from_progress/1`, `from_episodes/3`) and `Playback.NextEpisode.determine/3`.
//! The progress rows come from the [`crate::hooks::WatchState`] hook; the
//! episodes and files are this slice's, so the rollups live here and the
//! streaming slice reuses them.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use uuid::Uuid;

use crate::hooks::ProgressData;

/// `NextEpisode`'s `@watched_threshold`.
const WATCHED_THRESHOLD: f64 = 90.0;
/// `NextEpisode`'s `@default_min_position_seconds`.
pub const MIN_POSITION_SECONDS: i32 = 120;
/// `NextEpisode`'s `@min_completion_percentage`.
const MIN_COMPLETION_PERCENTAGE: f64 = 10.0;

/// The rolled-up watch state of a movie, episode, season or show
/// (`WatchStatus`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WatchStatusData {
    pub watched: bool,
    /// The resume point, 0-100; `None` for containers.
    pub percentage: Option<f64>,
    /// Unwatched episodes with a file, season 0 excluded; `None` for leaves.
    pub unwatched_episode_count: Option<i64>,
}

/// `WatchStatus.from_progress/1`: a movie or an episode.
pub fn from_progress(progress: Option<&ProgressData>) -> WatchStatusData {
    WatchStatusData {
        watched: progress.is_some_and(|p| p.watched),
        percentage: progress.and_then(|p| p.completion_percentage),
        unwatched_episode_count: None,
    }
}

/// An episode as the rollups see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EpisodeRef {
    pub id: Uuid,
    pub season_number: i32,
}

/// `WatchStatus.from_episodes/3`: a show or a season. An episode counts
/// when it has a file and is not a special (season 0); it is unwatched
/// without a progress row or with one not marked watched. A show with
/// nothing countable is not watched.
pub fn from_episodes<S: BuildHasher, T: BuildHasher>(
    episodes: &[EpisodeRef],
    with_files: &HashSet<Uuid, S>,
    progress: &HashMap<Uuid, ProgressData, T>,
) -> WatchStatusData {
    let countable: Vec<&EpisodeRef> = episodes
        .iter()
        .filter(|e| e.season_number != 0 && with_files.contains(&e.id))
        .collect();
    let unwatched = countable
        .iter()
        .filter(|e| !progress.get(&e.id).is_some_and(|p| p.watched))
        .count();
    WatchStatusData {
        watched: !countable.is_empty() && unwatched == 0,
        percentage: None,
        unwatched_episode_count: Some(i64::try_from(unwatched).unwrap_or(i64::MAX)),
    }
}

/// Why an episode was chosen as the next one (`ShowNextUp.progressState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextUpState {
    /// Partially watched.
    Continue,
    /// The first unwatched episode, with history present.
    Next,
    /// The first episode, with no history at all.
    Start,
}

impl NextUpState {
    pub fn as_str(self) -> &'static str {
        match self {
            NextUpState::Continue => "continue",
            NextUpState::Next => "next",
            NextUpState::Start => "start",
        }
    }
}

/// `NextEpisode.determine/3` over `episodes` (in season and episode order,
/// already narrowed to those with a version file) and their progress rows.
/// `None` is `:all_watched`.
pub fn determine<S: BuildHasher>(
    episodes: &[Uuid],
    progress: &HashMap<Uuid, ProgressData, S>,
    min_position_seconds: i32,
) -> Option<(NextUpState, Uuid)> {
    let resume_point = |p: &ProgressData| {
        p.position_seconds >= min_position_seconds
            || p.completion_percentage.unwrap_or(0.0) >= MIN_COMPLETION_PERCENTAGE
    };
    let in_progress = episodes.iter().find(|id| {
        progress.get(id).is_some_and(|p| {
            // `%Progress{watched: false, completion_percentage: pct} when
            // pct < 90`: a nil percentage is not below 90 in term order.
            !p.watched
                && p.completion_percentage
                    .is_some_and(|pct| pct < WATCHED_THRESHOLD)
                && resume_point(p)
        })
    });
    if let Some(id) = in_progress {
        return Some((NextUpState::Continue, *id));
    }
    let unwatched = episodes
        .iter()
        .find(|id| progress.get(id).is_none_or(|p| !p.watched))?;
    // The progress map Elixir builds holds only these episodes' rows.
    let history = episodes.iter().any(|id| progress.contains_key(id));
    let state = if history {
        NextUpState::Next
    } else {
        NextUpState::Start
    };
    Some((state, *unwatched))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(position: i32, pct: Option<f64>, watched: bool) -> ProgressData {
        ProgressData {
            position_seconds: position,
            duration_seconds: None,
            completion_percentage: pct,
            watched,
            last_watched_at: None,
        }
    }

    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    #[test]
    fn determine_prefers_resume_point_then_frontier() {
        let eps = [id(1), id(2), id(3)];
        let none = HashMap::new();
        assert_eq!(
            determine(&eps, &none, MIN_POSITION_SECONDS),
            Some((NextUpState::Start, id(1)))
        );
        let mut p = HashMap::new();
        p.insert(id(1), row(3000, Some(100.0), true));
        p.insert(id(3), row(600, Some(40.0), false));
        assert_eq!(
            determine(&eps, &p, MIN_POSITION_SECONDS),
            Some((NextUpState::Continue, id(3)))
        );
        // A couple of seconds is not a resume point.
        p.insert(id(3), row(2, Some(0.5), false));
        assert_eq!(
            determine(&eps, &p, MIN_POSITION_SECONDS),
            Some((NextUpState::Next, id(2)))
        );
        for e in eps {
            p.insert(e, row(0, None, true));
        }
        assert_eq!(determine(&eps, &p, MIN_POSITION_SECONDS), None);
    }

    #[test]
    fn rollups_count_files_and_skip_specials() {
        let eps = [
            EpisodeRef {
                id: id(1),
                season_number: 0,
            },
            EpisodeRef {
                id: id(2),
                season_number: 1,
            },
            EpisodeRef {
                id: id(3),
                season_number: 1,
            },
        ];
        let files: HashSet<Uuid> = [id(1), id(2)].into();
        let mut p = HashMap::new();
        let s = from_episodes(&eps, &files, &p);
        assert_eq!((s.watched, s.unwatched_episode_count), (false, Some(1)));
        p.insert(id(2), row(0, None, true));
        let s = from_episodes(&eps, &files, &p);
        assert_eq!((s.watched, s.unwatched_episode_count), (true, Some(0)));
        let empty = from_episodes(&eps, &HashSet::new(), &p);
        assert!(!empty.watched);
        assert_eq!(
            from_progress(Some(&row(10, Some(12.5), false))),
            WatchStatusData {
                watched: false,
                percentage: Some(12.5),
                unwatched_episode_count: None
            }
        );
    }
}
