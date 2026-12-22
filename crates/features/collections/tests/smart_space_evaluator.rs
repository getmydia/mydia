//! `smart_space::evaluator`, one test per test of Elixir's
//! `Mydia.SmartSpace.EvaluatorTest`. Elixir's test ids (`"e1"`, `"show-1"`)
//! become UUIDs holding the name's bytes, zero-padded, so UUID order is the
//! names' string order.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    reason = "test: an unexpected result must fail the test"
)]

use chrono::{DateTime, Days, NaiveDate, TimeDelta, TimeZone, Utc};
use mydia_collections::smart_space::evaluator::{Rule, effective_rule, eligible};
use mydia_collections::smart_space::inputs::{
    Cleanup, Episode, FileRef, Global, Inputs, KeepLevel, KeepRef, OverrideRule, SelectedUsers,
    Show, Unit, Watch,
};
use uuid::Uuid;

// -- helpers -----------------------------------------------------------------

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 20, 12, 0, 0).unwrap()
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 11, 20).unwrap()
}

fn long_ago() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0).unwrap()
}

fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
}

fn days(n: i64) -> TimeDelta {
    TimeDelta::seconds(n * 86_400)
}

/// A UUID holding `name`'s bytes, zero-padded.
fn id(name: &str) -> Uuid {
    let mut bytes = [0_u8; 16];
    bytes[..name.len()].copy_from_slice(name.as_bytes());
    Uuid::from_bytes(bytes)
}

fn name(uuid: &Uuid) -> String {
    String::from_utf8(
        uuid.as_bytes()
            .iter()
            .copied()
            .take_while(|b| *b != 0)
            .collect(),
    )
    .unwrap()
}

fn names(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(name).collect()
}

fn sorted_names(ids: &[Uuid]) -> Vec<String> {
    let mut out = names(ids);
    out.sort();
    out
}

fn show_id() -> Uuid {
    id("show-1")
}

fn inputs(shows: Vec<Show>) -> Inputs {
    Inputs {
        global: Global {
            enabled: true,
            unit: "season".into(),
            grace_days: 7,
            watched_by: "all_started".into(),
        },
        selected_user_ids: SelectedUsers::Ids(Vec::new()),
        shows,
    }
}

fn inputs_with(shows: Vec<Show>, f: impl FnOnce(&mut Inputs)) -> Inputs {
    let mut i = inputs(shows);
    f(&mut i);
    i
}

fn unit(u: &str) -> impl FnOnce(&mut Inputs) {
    let u = u.to_owned();
    move |i| i.global.unit = u
}

fn policy(p: &str) -> impl FnOnce(&mut Inputs) {
    let p = p.to_owned();
    move |i| i.global.watched_by = p
}

fn show(episodes: Vec<Episode>, watches: Vec<Watch>) -> Show {
    Show {
        title: Some("The Lantern Keepers".into()),
        episodes,
        watches,
        ..Show::new(show_id())
    }
}

fn show_with(episodes: Vec<Episode>, watches: Vec<Watch>, f: impl FnOnce(&mut Show)) -> Show {
    let mut s = show(episodes, watches);
    f(&mut s);
    s
}

/// An episode aired 2026-01-01 with one 100-byte file `file-<id>`.
fn ep(eid: &str, season: i32, number: i32) -> Episode {
    Episode {
        episode_number: Some(number),
        air_date: NaiveDate::from_ymd_opt(2026, 1, 1),
        files: vec![own(&format!("file-{eid}"), Some(100), eid)],
        ..Episode::new(id(eid), season)
    }
}

fn ep_with(eid: &str, season: i32, number: i32, f: impl FnOnce(&mut Episode)) -> Episode {
    let mut e = ep(eid, season, number);
    f(&mut e);
    e
}

/// A file covering only `eid`.
fn own(fid: &str, size: Option<i64>, eid: &str) -> FileRef {
    FileRef {
        id: id(fid),
        size,
        episode_ids: vec![id(eid)],
    }
}

/// A file covering several episodes.
fn double(fid: &str, eids: &[&str]) -> FileRef {
    FileRef {
        id: id(fid),
        size: Some(300),
        episode_ids: eids.iter().map(|e| id(e)).collect(),
    }
}

fn watch(user: &str, eid: &str) -> Watch {
    watch_at(user, eid, Some(long_ago()), true)
}

fn watch_at(user: &str, eid: &str, at: Option<DateTime<Utc>>, watched: bool) -> Watch {
    Watch {
        user_id: id(user),
        episode_id: id(eid),
        watched,
        last_watched_at: at,
    }
}

fn unwatched(user: &str, eid: &str) -> Watch {
    watch_at(user, eid, Some(long_ago()), false)
}

/// Two-episode season 1.
fn season_one() -> Vec<Episode> {
    vec![ep("e1", 1, 1), ep("e2", 1, 2)]
}

fn watched_by(user: &str, episodes: &[Episode]) -> Vec<Watch> {
    episodes
        .iter()
        .map(|e| watch_at(user, &name(&e.id), Some(long_ago()), true))
        .collect()
}

fn run(inputs: &Inputs) -> Vec<Cleanup> {
    eligible(inputs, now(), today())
}

fn episode_id_lists(result: &[Cleanup]) -> Vec<Vec<String>> {
    let mut lists: Vec<Vec<String>> = result.iter().map(|c| names(&c.episode_ids)).collect();
    lists.sort();
    lists
}

fn keep(level: KeepLevel, season_number: Option<i32>, episode: Option<&str>) -> KeepRef {
    KeepRef {
        level,
        season_number,
        episode_id: episode.map(id),
    }
}

fn custom(u: Option<&str>, grace: Option<i64>) -> OverrideRule {
    OverrideRule {
        mode: "custom".into(),
        unit: u.map(str::to_owned),
        grace_days: grace,
    }
}

// -- watched_by all_started --------------------------------------------------

#[test]
fn all_started_every_user_who_started_has_watched_is_eligible() {
    let eps = season_one();
    let mut watches = watched_by("a", &eps);
    watches.extend(watched_by("b", &eps));
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].unit, Unit::Season);
    assert_eq!(result[0].season_number, 1);
}

#[test]
fn all_started_user_who_started_but_did_not_finish_blocks() {
    let eps = season_one();
    let mut watches = watched_by("a", &eps);
    watches.extend([watch("b", "e1"), unwatched("b", "e2")]);
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn all_started_unwatched_record_blocks_only_its_episode_under_episode_unit() {
    let eps = season_one();
    let mut watches = watched_by("a", &eps);
    watches.push(watch("b", "e1"));
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].episode_ids), ["e1"]);
}

#[test]
fn all_started_user_who_never_started_does_not_block() {
    let eps = season_one();
    // "c" has no records at all for this show, so is not required.
    let other_show = show_with(vec![ep("x1", 1, 1)], vec![unwatched("c", "x1")], |s| {
        s.media_item_id = id("show-2");
    });
    let watches = watched_by("a", &eps);
    let result = run(&inputs(vec![show(eps, watches), other_show]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].media_item_id, show_id());
}

#[test]
fn all_started_nobody_started_yields_nothing() {
    assert!(run(&inputs(vec![show(season_one(), vec![])])).is_empty());
}

// -- watched_by any ----------------------------------------------------------

#[test]
fn any_one_watcher_suffices() {
    let eps = season_one();
    let mut watches = watched_by("a", &eps);
    watches.push(unwatched("b", "e1"));
    assert_eq!(
        run(&inputs_with(vec![show(eps, watches)], policy("any"))).len(),
        1
    );
}

#[test]
fn any_eligible_at_comes_from_the_earliest_watched_record() {
    let eps = vec![ep("e1", 1, 1)];
    let early = at(2026, 11, 2, 8);
    let late = at(2026, 11, 5, 8);
    let watches = vec![
        watch_at("a", "e1", Some(late), true),
        watch_at("b", "e1", Some(early), true),
    ];
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "any".into();
        i.global.unit = "episode".into();
    }));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].eligible_at, early + days(7));
}

#[test]
fn any_no_watched_record_is_not_done() {
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![unwatched("a", "e1")];
    assert!(run(&inputs_with(vec![show(eps, watches)], policy("any"))).is_empty());
}

// -- watched_by selected -----------------------------------------------------

#[test]
fn selected_every_selected_user_watched_is_eligible_other_users_ignored() {
    let eps = season_one();
    let mut watches = watched_by("a", &eps);
    watches.push(unwatched("z", "e1"));
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "selected".into();
        i.selected_user_ids = SelectedUsers::Ids(vec![id("a")]);
    }));
    assert_eq!(result.len(), 1);
}

#[test]
fn selected_unstarted_selected_user_blocks() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "selected".into();
        i.selected_user_ids = SelectedUsers::Ids(vec![id("a"), id("b")]);
    }));
    assert!(result.is_empty());
}

#[test]
fn selected_empty_selected_list_yields_nothing() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "selected".into();
        i.selected_user_ids = SelectedUsers::Ids(vec![]);
    }));
    assert!(result.is_empty());
}

#[test]
fn selected_misconfigured_yields_nothing() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "selected".into();
        i.selected_user_ids = SelectedUsers::Misconfigured;
    }));
    assert!(result.is_empty());
}

// -- watch records without a timestamp ---------------------------------------

#[test]
fn required_watched_record_without_last_watched_at_is_not_done() {
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![watch("a", "e1"), watch_at("b", "e1", None, true)];
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn any_watched_record_without_last_watched_at_cannot_start_the_clock() {
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![watch_at("a", "e1", None, true)];
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.watched_by = "any".into();
        i.global.unit = "episode".into();
    }));
    assert!(result.is_empty());
}

// -- units -------------------------------------------------------------------

#[test]
fn season_unit_returns_one_cleanup_with_all_file_ids_and_summed_bytes() {
    let eps = vec![
        ep_with("e1", 1, 1, |e| {
            e.files = vec![own("f1", Some(100), "e1"), own("f1b", Some(50), "e1")];
        }),
        ep_with("e2", 1, 2, |e| e.files = vec![own("f2", Some(250), "e2")]),
    ];
    let watches = watched_by("a", &eps);
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    let cleanup = &result[0];
    assert_eq!(cleanup.media_item_id, show_id());
    assert_eq!(cleanup.title.as_deref(), Some("The Lantern Keepers"));
    assert_eq!(cleanup.unit, Unit::Season);
    assert_eq!(cleanup.season_number, 1);
    assert_eq!(cleanup.bytes, 400);
    assert_eq!(sorted_names(&cleanup.file_ids), ["f1", "f1b", "f2"]);
    assert_eq!(sorted_names(&cleanup.episode_ids), ["e1", "e2"]);
}

#[test]
fn season_unit_eligible_at_follows_the_latest_episode_done_at() {
    let eps = season_one();
    let later = at(2026, 11, 3, 10);
    let watches = vec![watch("a", "e1"), watch_at("a", "e2", Some(later), true)];
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].eligible_at, later + days(7));
}

#[test]
fn season_unit_splits_by_season() {
    let mut eps = season_one();
    eps.push(ep("e3", 2, 1));
    let watches = watched_by("a", &eps);
    let result = run(&inputs(vec![show(eps, watches)]));
    let mut seasons: Vec<i32> = result.iter().map(|c| c.season_number).collect();
    seasons.sort_unstable();
    assert_eq!(seasons, [1, 2]);
}

#[test]
fn episode_unit_returns_one_cleanup_per_done_episode() {
    let mut eps = season_one();
    eps.push(ep("e3", 1, 3));
    let watches = vec![watch("a", "e1"), watch("a", "e2"), unwatched("a", "e3")];
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert!(
        result
            .iter()
            .all(|c| c.unit == Unit::Episode && c.season_number == 1)
    );
    assert_eq!(episode_id_lists(&result), [["e1"], ["e2"]]);
    let mut files: Vec<Vec<String>> = result.iter().map(|c| names(&c.file_ids)).collect();
    files.sort();
    assert_eq!(files, [["file-e1"], ["file-e2"]]);
    assert!(result.iter().all(|c| c.bytes == 100));
}

#[test]
fn results_are_sorted_by_eligible_at_ascending() {
    let eps = vec![ep("e1", 1, 1), ep("e2", 1, 2), ep("e3", 1, 3)];
    let watches = vec![
        watch_at("a", "e1", Some(at(2026, 11, 4, 0)), true),
        watch_at("a", "e2", Some(at(2026, 11, 2, 0)), true),
        watch_at("a", "e3", Some(at(2026, 11, 3, 0)), true),
    ];
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    let order: Vec<Vec<String>> = result.iter().map(|c| names(&c.episode_ids)).collect();
    assert_eq!(order, [["e2"], ["e3"], ["e1"]]);
}

// -- grace -------------------------------------------------------------------

#[test]
fn grace_now_equal_to_eligible_at_is_included() {
    let watched_at = now() - days(7);
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![watch_at("a", "e1", Some(watched_at), true)];
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].eligible_at, now());
}

#[test]
fn grace_one_second_before_eligible_at_is_excluded() {
    let watched_at = now() - days(7) + TimeDelta::seconds(1);
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![watch_at("a", "e1", Some(watched_at), true)];
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn grace_zero_days_makes_a_just_watched_episode_eligible() {
    let eps = vec![ep("e1", 1, 1)];
    let watches = vec![watch_at("a", "e1", Some(now()), true)];
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.unit = "episode".into();
        i.global.grace_days = 0;
    }));
    assert_eq!(result.len(), 1);
}

#[test]
fn grace_a_later_last_watched_at_rewatch_moves_eligible_at() {
    let first = now() - days(10);
    let rewatch = now() - days(2);
    let run_at = |t| {
        let watches = vec![watch_at("a", "e1", Some(t), true)];
        run(&inputs_with(
            vec![show(vec![ep("e1", 1, 1)], watches)],
            unit("episode"),
        ))
    };
    assert_eq!(run_at(first).len(), 1);
    assert!(run_at(rewatch).is_empty());
}

#[test]
fn grace_the_latest_required_users_record_sets_done_at() {
    let eps = vec![ep("e1", 1, 1)];
    let recent = now() - days(2);
    let watches = vec![watch("a", "e1"), watch_at("b", "e1", Some(recent), true)];
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

// -- airing ------------------------------------------------------------------

fn tomorrow_finale() -> Episode {
    ep_with("e3", 1, 3, |e| {
        e.air_date = today().checked_add_days(Days::new(1));
        e.files = vec![];
    })
}

#[test]
fn airing_season_with_an_episode_airing_tomorrow_is_excluded_under_season_unit() {
    let mut eps = season_one();
    eps.push(tomorrow_finale());
    let watches = watched_by("a", &season_one());
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn airing_aired_done_episodes_are_included_under_episode_unit() {
    let mut eps = season_one();
    eps.push(tomorrow_finale());
    let watches = watched_by("a", &season_one());
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert_eq!(episode_id_lists(&result), [["e1"], ["e2"]]);
}

#[test]
fn airing_an_episode_airing_today_counts_as_aired() {
    let eps = vec![ep_with("e1", 1, 1, |e| e.air_date = Some(today()))];
    let watches = watched_by("a", &eps);
    assert_eq!(run(&inputs(vec![show(eps, watches)])).len(), 1);
}

#[test]
fn airing_no_air_date_is_excluded_under_season_unit() {
    let mut eps = season_one();
    eps.push(ep_with("e3", 1, 3, |e| {
        e.air_date = None;
        e.files = vec![];
    }));
    let watches = watched_by("a", &season_one());
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn airing_no_air_date_on_a_watched_episode_with_files_blocks_its_season() {
    let eps = vec![ep("e1", 1, 1), ep_with("e2", 1, 2, |e| e.air_date = None)];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn airing_an_unaired_episode_is_never_eligible_on_its_own_under_episode_unit() {
    let eps = vec![
        ep_with("e1", 1, 1, |e| e.air_date = None),
        ep_with("e2", 1, 2, |e| {
            e.air_date = today().checked_add_days(Days::new(3));
        }),
    ];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

// -- files -------------------------------------------------------------------

fn fileless_finale(monitored: bool) -> Episode {
    ep_with("e3", 1, 3, |e| {
        e.files = vec![];
        e.monitored = monitored;
    })
}

#[test]
fn files_aired_episode_without_files_is_not_required_to_be_watched() {
    let mut eps = season_one();
    eps.push(fileless_finale(false));
    let watches = watched_by("a", &season_one());
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].episode_ids), ["e1", "e2", "e3"]);
    assert_eq!(sorted_names(&result[0].file_ids), ["file-e1", "file-e2"]);
}

#[test]
fn files_an_aired_monitored_finale_without_files_holds_its_season() {
    let mut eps = season_one();
    eps.push(fileless_finale(true));
    let watches = watched_by("a", &season_one());
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn files_the_same_finale_unmonitored_lets_the_season_through() {
    let mut eps = season_one();
    eps.push(fileless_finale(false));
    let watches = watched_by("a", &season_one());
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].season_number, 1);
}

#[test]
fn files_a_monitored_episode_without_files_does_not_affect_episode_unit() {
    let mut eps = season_one();
    eps.push(fileless_finale(true));
    let watches = watched_by("a", &season_one());
    assert_eq!(
        run(&inputs_with(vec![show(eps, watches)], unit("episode"))).len(),
        2
    );
}

#[test]
fn files_season_with_no_files_yields_nothing() {
    let eps = vec![
        ep_with("e1", 1, 1, |e| e.files = vec![]),
        ep_with("e2", 1, 2, |e| e.files = vec![]),
    ];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn files_episode_with_no_files_yields_nothing_under_episode_unit() {
    let eps = vec![ep_with("e1", 1, 1, |e| e.files = vec![])];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn files_a_missing_file_size_counts_as_zero_bytes() {
    let eps = vec![ep_with("e1", 1, 1, |e| {
        e.files = vec![own("f1", None, "e1"), own("f2", Some(10), "e1")];
    })];
    let watches = watched_by("a", &eps);
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].bytes, 10);
}

// -- exclusions --------------------------------------------------------------

#[test]
fn exclusions_season_zero_is_never_eligible_under_season_unit() {
    let eps = vec![ep("s1", 0, 1), ep("s2", 0, 2)];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn exclusions_season_zero_is_never_eligible_under_episode_unit() {
    let eps = vec![ep("s1", 0, 1)];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn exclusions_show_keep_blocks_everything() {
    for u in ["season", "episode"] {
        let eps = season_one();
        let watches = watched_by("a", &eps);
        let s = show_with(eps, watches, |s| {
            s.keeps = vec![keep(KeepLevel::Show, None, None)];
        });
        assert!(run(&inputs_with(vec![s], unit(u))).is_empty(), "unit {u}");
    }
}

#[test]
fn exclusions_season_keep_blocks_that_season_only() {
    let mut eps = season_one();
    eps.push(ep("e3", 2, 1));
    let watches = watched_by("a", &eps);
    let s = show_with(eps, watches, |s| {
        s.keeps = vec![keep(KeepLevel::Season, Some(1), None)];
    });

    let result = run(&inputs(vec![s.clone()]));
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].season_number, 2);

    let result = run(&inputs_with(vec![s], unit("episode")));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].episode_ids), ["e3"]);
}

#[test]
fn exclusions_episode_keep_blocks_that_episode_under_episode_unit() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let s = show_with(eps, watches, |s| {
        s.keeps = vec![keep(KeepLevel::Episode, None, Some("e1"))];
    });
    let result = run(&inputs_with(vec![s], unit("episode")));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].episode_ids), ["e2"]);
}

#[test]
fn exclusions_a_malformed_keep_blocks_the_whole_show() {
    // Elixir's `%KeepRef{level: :decade}` case cannot be built: `KeepLevel`
    // has no other variant.
    let malformed = [
        keep(KeepLevel::Season, None, None),
        keep(KeepLevel::Episode, None, None),
        keep(KeepLevel::Season, Some(2), Some("e3")),
        keep(KeepLevel::Episode, Some(2), Some("e3")),
    ];
    for k in malformed {
        for u in ["season", "episode"] {
            let mut eps = season_one();
            eps.push(ep("e3", 2, 1));
            let watches = watched_by("a", &eps);
            let s = show_with(eps, watches, |s| s.keeps = vec![k.clone()]);
            assert!(
                run(&inputs_with(vec![s], unit(u))).is_empty(),
                "expected {k:?} to block the show under the {u} unit"
            );
        }
    }
}

#[test]
fn exclusions_an_episode_keep_under_season_unit_blocks_the_whole_season() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let s = show_with(eps, watches, |s| {
        s.keeps = vec![keep(KeepLevel::Episode, None, Some("e1"))];
    });
    assert!(run(&inputs(vec![s])).is_empty());
}

#[test]
fn exclusions_in_flight_episode_blocks_its_season_under_season_unit() {
    let eps = vec![ep("e1", 1, 1), ep_with("e2", 1, 2, |e| e.in_flight = true)];
    let watches = watched_by("a", &eps);
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn exclusions_in_flight_episode_without_files_still_blocks_its_season() {
    let mut eps = season_one();
    eps.push(ep_with("e3", 1, 3, |e| {
        e.files = vec![];
        e.in_flight = true;
    }));
    let watches = watched_by("a", &season_one());
    assert!(run(&inputs(vec![show(eps, watches)])).is_empty());
}

#[test]
fn exclusions_in_flight_episode_blocks_only_itself_under_episode_unit() {
    let eps = vec![ep("e1", 1, 1), ep_with("e2", 1, 2, |e| e.in_flight = true)];
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].episode_ids), ["e1"]);
}

#[test]
fn exclusions_in_flight_show_blocks_everything_in_the_show() {
    for u in ["season", "episode"] {
        let eps = season_one();
        let watches = watched_by("a", &eps);
        let s = show_with(eps, watches, |s| s.in_flight_show = true);
        assert!(run(&inputs_with(vec![s], unit(u))).is_empty(), "unit {u}");
    }
}

// -- rules -------------------------------------------------------------------

#[test]
fn rules_custom_override_applies_with_global_disabled() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let s = show_with(eps, watches, |s| {
        s.override_rule = Some(custom(Some("episode"), Some(0)));
    });
    let result = run(&inputs_with(vec![s], |i| i.global.enabled = false));
    assert_eq!(result.len(), 2);
    assert!(result.iter().all(|c| c.unit == Unit::Episode));
}

#[test]
fn rules_custom_override_grace_replaces_the_global_grace() {
    let watched = now() - days(3);
    let with_grace = |grace| {
        let s = show_with(
            vec![ep("e1", 1, 1)],
            vec![watch_at("a", "e1", Some(watched), true)],
            |s| s.override_rule = Some(custom(Some("season"), Some(grace))),
        );
        run(&inputs(vec![s]))
    };
    assert!(with_grace(30).is_empty());
    assert_eq!(with_grace(2).len(), 1);
}

#[test]
fn rules_off_override_with_global_enabled_skips() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let s = show_with(eps, watches, |s| {
        s.override_rule = Some(OverrideRule {
            mode: "off".into(),
            unit: None,
            grace_days: None,
        });
    });
    assert!(run(&inputs(vec![s])).is_empty());
}

#[test]
fn rules_no_override_with_global_disabled_skips() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], |i| {
        i.global.enabled = false;
    }));
    assert!(result.is_empty());
}

#[test]
fn rules_custom_override_missing_its_unit_or_grace_skips() {
    let overrides = [
        custom(None, Some(7)),
        custom(Some("season"), None),
        custom(Some("decade"), Some(7)),
        custom(Some("season"), Some(-1)),
    ];
    for o in overrides {
        let eps = season_one();
        let watches = watched_by("a", &eps);
        let s = show_with(eps, watches, |s| s.override_rule = Some(o.clone()));
        assert!(run(&inputs(vec![s])).is_empty(), "override {o:?}");
    }
}

#[test]
fn rules_an_unknown_global_unit_or_watched_by_yields_nothing() {
    let eps = season_one();
    let watches = watched_by("a", &eps);
    let s = show(eps, watches);
    assert!(run(&inputs_with(vec![s.clone()], unit("decade"))).is_empty());
    assert!(run(&inputs_with(vec![s], policy("whoever"))).is_empty());
}

// -- effective_rule ----------------------------------------------------------

#[test]
fn effective_rule_custom_returns_its_unit_and_grace() {
    let s = show_with(vec![], vec![], |s| {
        s.override_rule = Some(custom(Some("episode"), Some(3)));
    });
    let i = inputs_with(vec![s.clone()], |i| i.global.enabled = false);
    assert_eq!(
        effective_rule(&i, &s),
        Some(Rule {
            unit: Unit::Episode,
            grace_days: 3
        })
    );
}

#[test]
fn effective_rule_off_returns_none() {
    let s = show_with(vec![], vec![], |s| {
        s.override_rule = Some(OverrideRule {
            mode: "off".into(),
            unit: None,
            grace_days: None,
        });
    });
    assert_eq!(effective_rule(&inputs(vec![s.clone()]), &s), None);
}

#[test]
fn effective_rule_inherit_returns_the_global_rule_when_enabled_none_when_disabled() {
    let s = show(vec![], vec![]);
    assert_eq!(
        effective_rule(&inputs(vec![s.clone()]), &s),
        Some(Rule {
            unit: Unit::Season,
            grace_days: 7
        })
    );
    let disabled = inputs_with(vec![s.clone()], |i| i.global.enabled = false);
    assert_eq!(effective_rule(&disabled, &s), None);
}

// -- a file covering several episodes ----------------------------------------

#[test]
fn multi_episode_file_episode_unit_unwatched_partner_holds_the_file_and_the_episode() {
    let f = double("f910", &["e9", "e10"]);
    let eps = vec![
        ep_with("e9", 1, 9, |e| e.files = vec![f.clone()]),
        ep_with("e10", 1, 10, |e| e.files = vec![f.clone()]),
    ];
    let watches = vec![watch("a", "e9"), unwatched("a", "e10")];
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn multi_episode_file_episode_unit_both_watched_trashes_the_file_once() {
    let f = double("f910", &["e9", "e10"]);
    let eps = vec![
        ep_with("e9", 1, 9, |e| e.files = vec![f.clone()]),
        ep_with("e10", 1, 10, |e| e.files = vec![f.clone()]),
    ];
    let watches = watched_by("a", &eps);
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    // One cleanup takes the file and both episodes, so neither episode is
    // left monitored without its file.
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].file_ids), ["f910"]);
    assert_eq!(result[0].bytes, 300);
    assert_eq!(sorted_names(&result[0].episode_ids), ["e10", "e9"]);
}

#[test]
fn multi_episode_file_episode_unit_held_file_also_holds_another_version_on_the_same_episode() {
    let f = double("f910", &["e9", "e10"]);
    let eps = vec![
        ep_with("e9", 1, 9, |e| {
            e.files = vec![f.clone(), own("f9", Some(50), "e9")];
        }),
        ep_with("e10", 1, 10, |e| e.files = vec![f.clone()]),
    ];
    let watches = vec![watch("a", "e9"), unwatched("a", "e10")];
    assert!(run(&inputs_with(vec![show(eps, watches)], unit("episode"))).is_empty());
}

#[test]
fn multi_episode_file_season_unit_file_spanning_two_seasons_is_held_when_only_one_is_due() {
    let f = double("f-span", &["s1e2", "s2e1"]);
    let eps = vec![
        ep("s1e1", 1, 1),
        ep_with("s1e2", 1, 2, |e| e.files = vec![f.clone()]),
        ep_with("s2e1", 2, 1, |e| e.files = vec![f.clone()]),
        ep("s2e2", 2, 2),
    ];
    let watches = vec![watch("a", "s1e1"), watch("a", "s1e2"), watch("a", "s2e1")];
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    let cleanup = &result[0];
    assert_eq!(cleanup.season_number, 1);
    assert_eq!(names(&cleanup.file_ids), ["file-s1e1"]);
    assert_eq!(names(&cleanup.episode_ids), ["s1e1"]);
    assert_eq!(cleanup.bytes, 100);
}

#[test]
fn multi_episode_file_episode_unit_later_cleanup_trashing_another_version_keeps_its_episode() {
    let f = double("f910", &["e9", "e10"]);
    let eps = vec![
        ep_with("e9", 1, 9, |e| e.files = vec![f.clone()]),
        ep_with("e10", 1, 10, |e| {
            e.files = vec![f.clone(), own("g10", Some(40), "e10")];
        }),
    ];
    let later = at(2026, 11, 2, 10);
    let watches = vec![watch("a", "e9"), watch_at("a", "e10", Some(later), true)];
    let result = run(&inputs_with(vec![show(eps, watches)], unit("episode")));
    assert_eq!(result.len(), 2);
    assert_eq!(names(&result[0].file_ids), ["f910"]);
    assert_eq!(sorted_names(&result[0].episode_ids), ["e10", "e9"]);
    assert_eq!(names(&result[1].file_ids), ["g10"]);
    assert_eq!(names(&result[1].episode_ids), ["e10"]);
}

#[test]
fn multi_episode_file_no_cleanup_with_files_ever_lists_no_episodes() {
    let f = double("f910", &["e9", "e10"]);
    let span = double("f-span", &["e10", "s2e1"]);
    for u in ["episode", "season"] {
        let eps = vec![
            ep_with("e9", 1, 9, |e| e.files = vec![f.clone()]),
            ep_with("e10", 1, 10, |e| {
                e.files = vec![f.clone(), span.clone(), own("g10", Some(40), "e10")];
            }),
            ep_with("s2e1", 2, 1, |e| e.files = vec![span.clone()]),
        ];
        let watches = watched_by("a", &eps);
        let result = run(&inputs_with(vec![show(eps, watches)], unit(u)));
        assert!(!result.is_empty(), "unit {u}");
        assert!(
            result
                .iter()
                .all(|c| !c.episode_ids.is_empty() && !c.file_ids.is_empty()),
            "unit {u}"
        );
    }
}

#[test]
fn multi_episode_file_season_unit_episode_covered_only_through_a_link_is_not_fileless() {
    let f = double("f910", &["e9", "e10"]);
    // e10 is monitored and its only file is the e9 release: it does not hold
    // the season as a wanted, file-less episode.
    let eps = vec![
        ep_with("e9", 1, 9, |e| e.files = vec![f.clone()]),
        ep_with("e10", 1, 10, |e| {
            e.files = vec![f.clone()];
            e.monitored = true;
        }),
    ];
    let watches = watched_by("a", &eps);
    let result = run(&inputs(vec![show(eps, watches)]));
    assert_eq!(result.len(), 1);
    assert_eq!(names(&result[0].file_ids), ["f910"]);
    assert_eq!(names(&result[0].episode_ids), ["e9", "e10"]);
    assert_eq!(result[0].bytes, 300);
}
