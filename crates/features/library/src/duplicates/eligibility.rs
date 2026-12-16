//! Elixir `Mydia.Library.Prune.Eligibility`: whether a group of files is
//! provably the same content. A group passes only if every check passes;
//! checks run in this order and the first failure is the reported reason,
//! chosen so the reason is the most actionable one:
//!
//! 1. `duplicate_registration`: two rows share library path and relative path
//! 2. `unanalyzed`: a file has no usable duration
//! 3. `duration_mismatch`: durations spread wider than 2%
//! 4. `name_mismatch`: a filename does not bind to the item
//! 5. `episode_mismatch`: the name's season/episode disagrees with the row
//! 6. `nothing_to_prune`: fewer than two files

use super::misfile::{self, MisfileReason};
use super::names::{self, Target};
use super::{Group, GroupFile, SubjectType};

/// 1% admits 164 of 228 production candidates, 2% admits 177, 5% admits
/// 199; the step to 5% admits extended cuts, so 2% is the last
/// conservative step.
pub const DURATION_TOLERANCE: f64 = 0.02;

/// The refusal reasons, in check order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusalReason {
    DuplicateRegistration,
    Unanalyzed,
    DurationMismatch,
    NameMismatch,
    EpisodeMismatch,
    NothingToPrune,
}

impl RefusalReason {
    pub fn as_str(self) -> &'static str {
        match self {
            RefusalReason::DuplicateRegistration => "duplicate_registration",
            RefusalReason::Unanalyzed => "unanalyzed",
            RefusalReason::DurationMismatch => "duration_mismatch",
            RefusalReason::NameMismatch => "name_mismatch",
            RefusalReason::EpisodeMismatch => "episode_mismatch",
            RefusalReason::NothingToPrune => "nothing_to_prune",
        }
    }
}

/// Why a group was refused, with the detail the page explains it with.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// The shared relative path (`None` for two rows with neither a library
    /// path nor a relative path).
    DuplicateRegistration {
        path: Option<String>,
    },
    Unanalyzed {
        unanalyzed_count: usize,
        paths: Vec<Option<String>>,
    },
    DurationMismatch {
        spread: f64,
        tolerance: f64,
        longest: f64,
        shortest: f64,
    },
    NameMismatch {
        paths: Vec<Option<String>>,
    },
    EpisodeMismatch {
        expected: (i32, i32),
        paths: Vec<Option<String>>,
    },
    NothingToPrune {
        count: usize,
    },
}

impl Refusal {
    pub fn reason(&self) -> RefusalReason {
        match self {
            Refusal::DuplicateRegistration { .. } => RefusalReason::DuplicateRegistration,
            Refusal::Unanalyzed { .. } => RefusalReason::Unanalyzed,
            Refusal::DurationMismatch { .. } => RefusalReason::DurationMismatch,
            Refusal::NameMismatch { .. } => RefusalReason::NameMismatch,
            Refusal::EpisodeMismatch { .. } => RefusalReason::EpisodeMismatch,
            Refusal::NothingToPrune { .. } => RefusalReason::NothingToPrune,
        }
    }
}

fn paths(files: &[&GroupFile]) -> Vec<Option<String>> {
    files
        .iter()
        .map(|f| f.model.relative_path.clone())
        .collect()
}

/// `Eligibility.check/1`: `Ok` when the group is provably the same content.
pub fn check(group: &Group) -> Result<(), Refusal> {
    check_duplicate_registration(group)?;
    check_analyzed(group)?;
    check_duration_agreement(group)?;
    check_names(group)?;
    check_episode_numbers(group)?;
    check_enough_files(group)
}

/// `keys -- Enum.uniq(keys)`: the first key that occurs a second time.
fn check_duplicate_registration(group: &Group) -> Result<(), Refusal> {
    let mut seen = Vec::new();
    for f in &group.files {
        let key = (f.model.library_path_id, f.model.relative_path.clone());
        if seen.contains(&key) {
            return Err(Refusal::DuplicateRegistration { path: key.1 });
        }
        seen.push(key);
    }
    Ok(())
}

fn check_analyzed(group: &Group) -> Result<(), Refusal> {
    let unanalyzed: Vec<&GroupFile> = group
        .files
        .iter()
        .filter(|f| f.duration().is_none())
        .collect();
    if unanalyzed.is_empty() {
        Ok(())
    } else {
        Err(Refusal::Unanalyzed {
            unanalyzed_count: unanalyzed.len(),
            paths: paths(&unanalyzed),
        })
    }
}

/// An empty group defers to `nothing_to_prune`.
fn check_duration_agreement(group: &Group) -> Result<(), Refusal> {
    let durations: Vec<f64> = group.files.iter().filter_map(GroupFile::duration).collect();
    if durations.is_empty() {
        return Ok(());
    }
    let longest = durations.iter().copied().fold(f64::MIN, f64::max);
    let shortest = durations.iter().copied().fold(f64::MAX, f64::min);
    let spread = (longest - shortest) / longest;
    if spread <= DURATION_TOLERANCE {
        Ok(())
    } else {
        Err(Refusal::DurationMismatch {
            spread,
            tolerance: DURATION_TOLERANCE,
            longest,
            shortest,
        })
    }
}

/// Every filename binds to the item (`Misfile.unbound?/2`).
fn check_names(group: &Group) -> Result<(), Refusal> {
    let target = Target::from_item(&group.media_item);
    let unbound: Vec<&GroupFile> = group
        .files
        .iter()
        .filter(|f| names::unbound(f.relative_path().unwrap_or(""), &target))
        .collect();
    if unbound.is_empty() {
        Ok(())
    } else {
        Err(Refusal::NameMismatch {
            paths: paths(&unbound),
        })
    }
}

/// Episodes only: the names' season and episode agree with the row.
fn check_episode_numbers(group: &Group) -> Result<(), Refusal> {
    let (SubjectType::Episode, Some(ep)) = (group.subject_type, &group.episode) else {
        return Ok(());
    };
    let mismatched: Vec<&GroupFile> = group
        .files
        .iter()
        .filter(|f| {
            names::wrong_episode(
                f.relative_path().unwrap_or(""),
                ep.season_number,
                ep.episode_number,
            )
        })
        .collect();
    if mismatched.is_empty() {
        Ok(())
    } else {
        Err(Refusal::EpisodeMismatch {
            expected: (ep.season_number, ep.episode_number),
            paths: paths(&mismatched),
        })
    }
}

fn check_enough_files(group: &Group) -> Result<(), Refusal> {
    if group.files.len() >= 2 {
        Ok(())
    } else {
        Err(Refusal::NothingToPrune {
            count: group.files.len(),
        })
    }
}

/// `Eligibility.suspect_files/1`: the files `Misfile.classify/3` names as
/// suspects. A display and default-selection signal, never a gate.
pub fn suspect_files(group: &Group) -> Vec<&GroupFile> {
    let target = Target::from_item(&group.media_item);
    let episode = group
        .episode
        .as_ref()
        .map(|e| (e.season_number, e.episode_number));
    misfile::classify(&group.files, &target, |_| episode, false)
        .suspects
        .into_iter()
        .map(|(f, _): (&GroupFile, MisfileReason)| f)
        .collect()
}
