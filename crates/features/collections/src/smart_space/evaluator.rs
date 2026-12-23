//! Decides which watched TV seasons or episodes Smart Space may trash
//! (Elixir's `Mydia.SmartSpace.Evaluator`).
//!
//! Pure: no database, no config reads, no clock. The caller passes `now`
//! (for the grace clock) and `today` (for "has it aired"). Every rule errs
//! on the side of keeping media: anything unknown, missing or malformed
//! makes the affected unit ineligible.
//!
//! - A show's effective rule is its `"custom"` override, nothing when the
//!   override is `"off"`, and otherwise the global rule when it is enabled.
//! - Required users: `all_started` is every user with any watch record on
//!   the show (none means nothing in the show is eligible); `selected` is
//!   every selected user, started or not; `any` needs a single watcher.
//! - An episode is done when every required user has a watched record with
//!   a `last_watched_at`; `done_at` is the latest of those (under `any`, the
//!   earliest watched record).
//! - An episode has aired when it has an `air_date` on or before `today`.
//! - Season unit: every episode in the season must have aired; those with
//!   files must be done; `done_at` is the latest of theirs. A monitored
//!   episode without files holds the season; only file-less episodes that
//!   are already unmonitored are skipped.
//! - Episode unit: an aired, done episode with files.
//! - `eligible_at = done_at + grace_days`, returned when `eligible_at <= now`.
//! - A multi-episode file is trashed only when every episode it covers is in
//!   some cleanup of the same evaluation; otherwise it is held back and the
//!   episodes it covers leave their cleanups. Each file lands in exactly one
//!   cleanup, the earliest eligible, which also lists every episode the file
//!   covers, and a cleanup left without files is dropped.
//! - Never: season 0, anything under a keep at its level or above (an
//!   episode keep holds its whole season under the season unit), a unit
//!   without live files, a unit containing an in-flight episode, or any unit
//!   of an in-flight show.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use uuid::Uuid;

use super::inputs::{
    Cleanup, Episode, FileRef, Global, Inputs, KeepLevel, KeepRef, OverrideRule, SelectedUsers,
    Show, Unit, Watch,
};

const POLICIES: [&str; 3] = ["all_started", "any", "selected"];
const SECONDS_PER_DAY: i64 = 86_400;

/// The rule that applies to a show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub unit: Unit,
    pub grace_days: i64,
}

/// Every unit eligible for trashing at `now`, sorted by `eligible_at`
/// ascending. `today` decides which episodes have aired.
pub fn eligible(inputs: &Inputs, now: DateTime<Utc>, today: NaiveDate) -> Vec<Cleanup> {
    if inputs.selected_user_ids == SelectedUsers::Misconfigured
        || !POLICIES.contains(&inputs.global.watched_by.as_str())
    {
        return Vec::new();
    }

    let mut cleanups: Vec<Cleanup> = inputs
        .shows
        .iter()
        .flat_map(|show| show_cleanups(inputs, show, now, today))
        .collect();
    cleanups.sort_by(|a, b| {
        (a.media_item_id, a.season_number, &a.episode_ids).cmp(&(
            b.media_item_id,
            b.season_number,
            &b.episode_ids,
        ))
    });
    cleanups.sort_by_key(|c| c.eligible_at);
    let mut settled = settle_files(cleanups);
    settled.sort_by_key(|c| c.eligible_at);
    settled
}

/// The rule that applies to `show`: its custom override, or the global rule
/// when it inherits and the global rule is enabled. `None` means skip the
/// show. A custom override without a valid unit and grace is skipped too.
pub fn effective_rule(inputs: &Inputs, show: &Show) -> Option<Rule> {
    match &show.override_rule {
        Some(OverrideRule {
            mode,
            unit,
            grace_days,
        }) => match mode.as_str() {
            "custom" => valid_rule(unit.as_deref(), *grace_days),
            "inherit" => global_rule(&inputs.global),
            _ => None,
        },
        None => global_rule(&inputs.global),
    }
}

fn global_rule(global: &Global) -> Option<Rule> {
    if global.enabled {
        valid_rule(Some(&global.unit), Some(global.grace_days))
    } else {
        None
    }
}

fn valid_rule(unit: Option<&str>, grace_days: Option<i64>) -> Option<Rule> {
    let unit = match unit? {
        "season" => Unit::Season,
        "episode" => Unit::Episode,
        _ => return None,
    };
    let grace_days = grace_days.filter(|g| *g >= 0)?;
    Some(Rule { unit, grace_days })
}

// -- per show ----------------------------------------------------------------

struct Ctx<'a> {
    show: &'a Show,
    rule: Rule,
    done: HashMap<Uuid, DateTime<Utc>>,
    now: DateTime<Utc>,
    today: NaiveDate,
}

fn show_cleanups(
    inputs: &Inputs,
    show: &Show,
    now: DateTime<Utc>,
    today: NaiveDate,
) -> Vec<Cleanup> {
    if show.in_flight_show {
        return Vec::new();
    }
    let Some(rule) = effective_rule(inputs, show) else {
        return Vec::new();
    };
    if show.keeps.iter().any(|k| keep_scope(k) == KeepScope::Show) {
        return Vec::new();
    }
    let Some(required) = required_users(inputs, show) else {
        return Vec::new();
    };
    let ctx = Ctx {
        show,
        rule,
        done: done_index(&required, &show.watches),
        now,
        today,
    };
    let episodes: Vec<&Episode> = show
        .episodes
        .iter()
        .filter(|e| e.season_number != 0)
        .collect();
    match rule.unit {
        Unit::Episode => episode_candidates(&episodes, &ctx),
        Unit::Season => season_candidates(&episodes, &ctx),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeepScope {
    Show,
    Season(i32),
    Episode(Uuid),
}

/// The scope a keep covers. Anything that is not exactly a season keep (a
/// season number, no episode) or an episode keep (an episode id, no season)
/// is a show keep, so a malformed keep holds the whole show.
fn keep_scope(keep: &KeepRef) -> KeepScope {
    match (keep.level, keep.season_number, keep.episode_id) {
        (KeepLevel::Season, Some(s), None) => KeepScope::Season(s),
        (KeepLevel::Episode, None, Some(id)) => KeepScope::Episode(id),
        _ => KeepScope::Show,
    }
}

enum Required {
    Any,
    Users(Vec<Uuid>),
}

/// The users who must have watched, or `None` when nobody can satisfy the
/// policy.
fn required_users(inputs: &Inputs, show: &Show) -> Option<Required> {
    let users = match inputs.global.watched_by.as_str() {
        "any" => return Some(Required::Any),
        "all_started" => uniq(show.watches.iter().map(|w| w.user_id)),
        "selected" => match &inputs.selected_user_ids {
            SelectedUsers::Ids(ids) => uniq(ids.iter().copied()),
            SelectedUsers::Misconfigured => return None,
        },
        _ => return None,
    };
    if users.is_empty() {
        None
    } else {
        Some(Required::Users(users))
    }
}

fn uniq<T: Copy + Eq + std::hash::Hash>(items: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(*item)).collect()
}

// -- done --------------------------------------------------------------------

fn group_by<'a, K: Eq + std::hash::Hash>(
    watches: impl Iterator<Item = &'a Watch>,
    key: impl Fn(&Watch) -> K,
) -> HashMap<K, Vec<&'a Watch>> {
    let mut groups: HashMap<K, Vec<&Watch>> = HashMap::new();
    for watch in watches {
        groups.entry(key(watch)).or_default().push(watch);
    }
    groups
}

/// Every done episode's `done_at`.
fn done_index(required: &Required, watches: &[Watch]) -> HashMap<Uuid, DateTime<Utc>> {
    match required {
        Required::Any => group_by(watches.iter().filter(|w| w.watched), |w| w.episode_id)
            .into_iter()
            .filter_map(|(episode_id, records)| {
                timestamps(&records)
                    .and_then(|times| times.into_iter().min())
                    .map(|at| (episode_id, at))
            })
            .collect(),
        Required::Users(users) => group_by(watches.iter(), |w| w.episode_id)
            .into_iter()
            .filter_map(|(episode_id, records)| {
                episode_done_at(users, &records).map(|at| (episode_id, at))
            })
            .collect(),
    }
}

/// Every required user must be done; `done_at` is the latest user `done_at`.
fn episode_done_at(required: &[Uuid], records: &[&Watch]) -> Option<DateTime<Utc>> {
    let by_user = group_by(records.iter().copied(), |w| w.user_id);
    let mut latest = None;
    for user in required {
        let at = user_done_at(by_user.get(user).map_or(&[][..], Vec::as_slice))?;
        latest = Some(later(latest, at));
    }
    latest
}

/// A user is done when they have a watched record and every watched record
/// of theirs carries a timestamp. Their `done_at` is the latest timestamp on
/// any of their records, so an in-progress rewatch extends the grace.
fn user_done_at(records: &[&Watch]) -> Option<DateTime<Utc>> {
    let watched: Vec<&Watch> = records.iter().copied().filter(|w| w.watched).collect();
    timestamps(&watched)?;
    records.iter().filter_map(|w| w.last_watched_at).max()
}

/// Every record's timestamp, or `None` when there are no records or one
/// lacks a timestamp.
fn timestamps(records: &[&Watch]) -> Option<Vec<DateTime<Utc>>> {
    if records.is_empty() {
        return None;
    }
    records.iter().map(|w| w.last_watched_at).collect()
}

fn later(latest: Option<DateTime<Utc>>, at: DateTime<Utc>) -> DateTime<Utc> {
    match latest {
        Some(a) if a >= at => a,
        _ => at,
    }
}

// -- units -------------------------------------------------------------------

fn episode_candidates(episodes: &[&Episode], ctx: &Ctx<'_>) -> Vec<Cleanup> {
    episodes
        .iter()
        .filter(|e| {
            !e.in_flight && !episode_kept(ctx.show, e) && aired(e, ctx.today) && !e.files.is_empty()
        })
        .filter_map(|e| {
            let done_at = *ctx.done.get(&e.id)?;
            build(ctx, Unit::Episode, e.season_number, &[e], &[e], done_at)
        })
        .collect()
}

fn season_candidates(episodes: &[&Episode], ctx: &Ctx<'_>) -> Vec<Cleanup> {
    let mut seasons: HashMap<i32, Vec<&Episode>> = HashMap::new();
    for episode in episodes {
        seasons
            .entry(episode.season_number)
            .or_default()
            .push(episode);
    }
    seasons
        .into_iter()
        .filter_map(|(season, season_episodes)| season_cleanup(ctx, season, &season_episodes))
        .collect()
}

fn season_cleanup(ctx: &Ctx<'_>, season: i32, episodes: &[&Episode]) -> Option<Cleanup> {
    let with_files: Vec<&Episode> = episodes
        .iter()
        .copied()
        .filter(|e| !e.files.is_empty())
        .collect();
    if episodes.iter().any(|e| e.in_flight)
        || episodes.iter().any(|e| episode_kept(ctx.show, e))
        || !episodes.iter().all(|e| aired(e, ctx.today))
        || episodes.iter().any(|e| e.files.is_empty() && e.monitored)
        || with_files.is_empty()
    {
        return None;
    }
    let mut done_at = None;
    for episode in &with_files {
        done_at = Some(later(done_at, *ctx.done.get(&episode.id)?));
    }
    // Every episode of the season is affected (so the job unmonitors the
    // file-less ones too); only those with files contribute files.
    build(ctx, Unit::Season, season, episodes, &with_files, done_at?)
}

/// A keep covers its own level and everything below it. Under the season
/// unit an episode keep also holds its whole season back.
fn episode_kept(show: &Show, episode: &Episode) -> bool {
    show.keeps.iter().any(|keep| match keep_scope(keep) {
        KeepScope::Show => true,
        KeepScope::Season(s) => s == episode.season_number,
        KeepScope::Episode(id) => id == episode.id,
    })
}

fn aired(episode: &Episode, today: NaiveDate) -> bool {
    episode.air_date.is_some_and(|date| date <= today)
}

fn build(
    ctx: &Ctx<'_>,
    unit: Unit,
    season: i32,
    episodes: &[&Episode],
    file_episodes: &[&Episode],
    done_at: DateTime<Utc>,
) -> Option<Cleanup> {
    // A grace too large to represent is never reached.
    let eligible_at = ctx
        .rule
        .grace_days
        .checked_mul(SECONDS_PER_DAY)
        .and_then(TimeDelta::try_seconds)
        .and_then(|grace| done_at.checked_add_signed(grace))?;
    if eligible_at > ctx.now {
        return None;
    }
    let mut ordered = episodes.to_vec();
    // Elixir orders a nil episode number after every number.
    ordered.sort_by_key(|e| (e.episode_number.is_none(), e.episode_number));
    let mut seen = HashSet::new();
    let files: Vec<FileRef> = file_episodes
        .iter()
        .flat_map(|e| &e.files)
        .filter(|f| seen.insert(f.id))
        .cloned()
        .collect();
    let mut cleanup = Cleanup {
        media_item_id: ctx.show.media_item_id,
        title: ctx.show.title.clone(),
        unit,
        season_number: season,
        episode_ids: ordered.iter().map(|e| e.id).collect(),
        file_ids: Vec::new(),
        files: Vec::new(),
        bytes: 0,
        eligible_at,
    };
    put_files(&mut cleanup, files);
    Some(cleanup)
}

fn put_files(cleanup: &mut Cleanup, files: Vec<FileRef>) {
    cleanup.file_ids = files.iter().map(|f| f.id).collect();
    cleanup.bytes = files
        .iter()
        .fold(0_i64, |sum, f| sum.saturating_add(f.size.unwrap_or(0)));
    cleanup.files = files;
}

// -- files shared between episodes -------------------------------------------

/// A file is trashed only when every episode it covers is in some cleanup of
/// this evaluation. One that is not is held back, and the episodes it covers
/// leave their cleanups. That can strand another file on one of those
/// episodes, so repeat until nothing more is held. Each round removes at
/// least one file, so it terminates.
fn settle_files(mut cleanups: Vec<Cleanup>) -> Vec<Cleanup> {
    loop {
        let covered: HashSet<Uuid> = cleanups
            .iter()
            .flat_map(|c| c.episode_ids.iter().copied())
            .collect();
        let held: Vec<&FileRef> = cleanups
            .iter()
            .flat_map(|c| &c.files)
            .filter(|f| !f.episode_ids.iter().all(|id| covered.contains(id)))
            .collect();
        if held.is_empty() {
            return assign_files_once(cleanups);
        }
        let held_ids: HashSet<Uuid> = held.iter().map(|f| f.id).collect();
        let held_episodes: HashSet<Uuid> = held
            .iter()
            .flat_map(|f| f.episode_ids.iter().copied())
            .collect();
        for cleanup in &mut cleanups {
            cleanup.episode_ids.retain(|id| !held_episodes.contains(id));
            let files: Vec<FileRef> = cleanup
                .files
                .iter()
                .filter(|f| !held_ids.contains(&f.id))
                .cloned()
                .collect();
            put_files(cleanup, files);
        }
    }
}

/// Cleanups arrive in eligibility order. A file listed by several goes to the
/// first, so its bytes count once, and that cleanup also takes every episode
/// the file covers. An episode may then be listed by more than one cleanup.
/// A cleanup left without files is dropped.
///
/// A cleanup that absorbs another cleanup's episode through a shared file can
/// only go once that episode is due too, so its `eligible_at` becomes the
/// latest `eligible_at` of any cleanup listing an episode it now covers.
fn assign_files_once(cleanups: Vec<Cleanup>) -> Vec<Cleanup> {
    let mut due: HashMap<Uuid, DateTime<Utc>> = HashMap::new();
    for cleanup in &cleanups {
        for id in &cleanup.episode_ids {
            let entry = due.entry(*id).or_insert(cleanup.eligible_at);
            *entry = later(Some(*entry), cleanup.eligible_at);
        }
    }

    let mut seen: HashSet<Uuid> = HashSet::new();
    let mut kept = Vec::new();
    for mut cleanup in cleanups {
        let files: Vec<FileRef> = cleanup
            .files
            .iter()
            .filter(|f| !seen.contains(&f.id))
            .cloned()
            .collect();
        if files.is_empty() {
            continue;
        }
        let episode_ids = uniq(
            cleanup
                .episode_ids
                .iter()
                .chain(files.iter().flat_map(|f| &f.episode_ids))
                .copied(),
        );
        cleanup.eligible_at = episode_ids
            .iter()
            .map(|id| due.get(id).copied().unwrap_or(cleanup.eligible_at))
            .fold(cleanup.eligible_at, |acc, at| later(Some(acc), at));
        seen.extend(files.iter().map(|f| f.id));
        cleanup.episode_ids = episode_ids;
        put_files(&mut cleanup, files);
        kept.push(cleanup);
    }
    kept
}
