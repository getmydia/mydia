//! Shared selection pipeline (`RankingOptions`, `ReleaseRanker`,
//! `ProfileLimits`, `ReleaseIdentity`, `GrabDelay`, custom formats and audio
//! policy), exercised without a database.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "test: setup/assertion failures must fail the test, and score components are fixed constants"
)]

use chrono::{Duration, TimeZone as _, Utc};
use mydia_indexers::grab_delay::{GrabDecision, select as grab_delay_select};
use mydia_indexers::model::SearchResult;
use mydia_indexers::profile_limits;
use mydia_indexers::ranking::{
    RankedResult, RankingOptions, RankingOptionsInput, deduplicate, rank_all, rank_and_dedupe,
    score_result_with_options,
};
use mydia_indexers::release_identity::{IdentityKind, ReleaseIdentityTarget};
use mydia_quality::custom_formats::{CompiledFormat, compile_patterns};
use mydia_quality::{
    AudioLanguagePolicy, LanguagePolicySource, MediaType, QualityProfileView, QualityStandards,
    parse_release_quality,
};
use uuid::Uuid;

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn profile(standards: QualityStandards) -> QualityProfileView {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
    QualityProfileView {
        id: Uuid::new_v4(),
        name: "Test Profile".to_owned(),
        description: None,
        upgrades_allowed: true,
        upgrade_until_score: Some(85),
        min_upgrade_margin: 5,
        grab_delay_hours: 0,
        is_system: false,
        version: 1,
        source_url: None,
        last_synced_at: None,
        quality_standards: Some(standards),
        custom_format_scores: Vec::new(),
        is_default: false,
        inserted_at: now,
        updated_at: now,
    }
}

fn release(title: &str, seeders: i64) -> SearchResult {
    let mut result = SearchResult::new(
        title,
        1024 * 1024 * 100,
        Some(seeders),
        Some(1),
        format!("magnet:?xt=urn:btih:{:040}", title.len()),
        "Tracker",
    );
    result.download_protocol = Some("torrent".to_owned());
    result.quality = Some(parse_release_quality(title));
    result
}

fn options(
    profile: Option<QualityProfileView>,
    media_type: MediaType,
    query: &str,
) -> RankingOptions {
    RankingOptions::from_input(RankingOptionsInput {
        quality_profile: profile,
        media_type,
        search_query: Some(query.to_owned()),
        ..RankingOptionsInput::default()
    })
}

#[test]
fn ranking_prefers_profile_resolution_over_first_result_seeders() {
    // The profile stores preferred resolutions ascending (the shipped "Any"
    // shape); RankingOptions sorts them best-first, so 1080p wins even though
    // the 480p release has 90x the seeders and appears first.
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["480p", "1080p"])),
        ..QualityStandards::default()
    };
    let opts = options(
        Some(profile(standards)),
        MediaType::Movie,
        "The Matrix 1999",
    );
    let results = vec![
        release("The Matrix 1999 480p WEB-DL x264", 900),
        release("The Matrix 1999 1080p WEB-DL x264", 10),
    ];
    let ranked = rank_all(results, &opts);
    assert_eq!(ranked.len(), 2);
    assert!(
        ranked[0].result.title.contains("1080p"),
        "expected 1080p first, ranked: {:?}",
        ranked
            .iter()
            .map(|r| (&r.result.title, r.score))
            .collect::<Vec<_>>()
    );
}

#[test]
fn profile_limits_reject_releases_below_min_resolution() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        min_resolution: Some("1080p".to_owned()),
        ..QualityStandards::default()
    };
    let opts = options(
        Some(profile(standards)),
        MediaType::Movie,
        "The Matrix 1999",
    );
    let results = vec![
        release("The Matrix 1999 720p WEB-DL x264", 900),
        release("The Matrix 1999 1080p WEB-DL x264", 10),
    ];

    let ranked = rank_all(results.clone(), &opts);
    assert_eq!(ranked.len(), 1);
    assert!(ranked[0].result.title.contains("1080p"));
    let violation = profile_limits::violation(&results[0], &opts).unwrap();
    assert!(
        violation.starts_with("resolution_below_minimum: 720p < 1080p"),
        "{violation}"
    );

    // Manual search disables removal: the violating release stays, below the
    // compliant one, with its limit violation recorded.
    let manual = RankingOptions {
        apply_profile_limits: false,
        ..opts
    };
    let ranked = rank_all(results, &manual);
    assert_eq!(ranked.len(), 2);
    assert!(ranked[0].result.title.contains("1080p"));
    assert_eq!(
        ranked[1].breakdown.limit_violation.as_deref(),
        Some("resolution_below_minimum: 720p < 1080p")
    );
}

#[test]
fn identity_mismatches_are_removed_before_ranking() {
    let target = ReleaseIdentityTarget::from_parts(IdentityKind::Movie, Some(2031), &["Lantern"]);
    let mut opts = options(None, MediaType::Movie, "Lantern 2031");
    opts.identity_target = Some(target.clone());
    let results = vec![
        release(
            "2031-05-12 Lantern Vale (Harbor Chapter 1 Arrival) 1080p",
            500,
        ),
        release("Lantern.2031.1080p.WEB-DL.x264", 20),
    ];
    let ranked = rank_all(results.clone(), &opts);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].result.title, "Lantern.2031.1080p.WEB-DL.x264");

    // A year more than one away is a mismatch too.
    let year_mismatch = vec![release("Lantern.1990.1080p.WEB-DL.x264", 500)];
    assert!(rank_all(year_mismatch, &opts).is_empty());

    // Without removal (manual search), mismatch stays below every match.
    let manual = RankingOptions {
        apply_identity_removal: false,
        ..opts
    };
    let ranked = rank_all(results, &manual);
    assert_eq!(ranked.len(), 2);
    assert_eq!(ranked[0].result.title, "Lantern.2031.1080p.WEB-DL.x264");
    assert!(ranked[1].result.title.contains("Lantern Vale"));
}

#[test]
fn custom_formats_reject_and_score_and_audio_policy_ranks_languages() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        ..QualityStandards::default()
    };
    let reject_cam = CompiledFormat {
        slug: "cam".to_owned(),
        name: "CAM".to_owned(),
        score: 0,
        reject: true,
        patterns: compile_patterns(&[r"\bCAM\b".to_owned()]).unwrap(),
    };
    let prefer_remux = CompiledFormat {
        slug: "remux".to_owned(),
        name: "REMUX".to_owned(),
        score: 100,
        reject: false,
        patterns: compile_patterns(&[r"\bREMUX\b".to_owned()]).unwrap(),
    };
    let audio_policy = AudioLanguagePolicy::new(["fr", "en"], LanguagePolicySource::Server, None);
    let mut opts = options(Some(profile(standards)), MediaType::Movie, "Film 1080p");
    opts.custom_formats = vec![reject_cam, prefer_remux];
    opts.audio_policy = Some(audio_policy);

    let results = vec![
        release("Film.2024.CAM.1080p.x264", 900),
        release("Film.2024.1080p.WEB-DL.x264", 50),
        release("Film.2024.1080p.REMUX.x264", 50),
        release("Film.2024.1080p.WEB-DL.FRENCH.x264", 50),
    ];
    let ranked = rank_all(results, &opts);
    // The rejecting custom format removed the CAM release.
    assert!(
        ranked
            .iter()
            .all(|entry| !entry.result.title.contains(".CAM.")),
        "CAM release should be rejected by custom format"
    );
    // The French release ranks first on audio language rank.
    assert!(
        ranked[0].result.title.contains("FRENCH"),
        "expected FRENCH first, ranked: {:?}",
        ranked
            .iter()
            .map(|r| (&r.result.title, r.breakdown.language_rank))
            .collect::<Vec<_>>()
    );
    assert_eq!(ranked[0].breakdown.language_rank, 0);
    assert_eq!(ranked[0].breakdown.audio_languages, vec!["fr"]);
    assert!(!ranked[0].breakdown.audio_assumed);
    // Between the two remaining same-resolution releases, the custom format
    // score puts REMUX ahead of the plain WEB-DL and the breakdown records it.
    let remux = ranked
        .iter()
        .find(|entry| entry.result.title.contains("REMUX"))
        .unwrap();
    let plain = ranked
        .iter()
        .find(|entry| entry.result.title == "Film.2024.1080p.WEB-DL.x264")
        .unwrap();
    assert_eq!(remux.breakdown.custom_format_score, 100);
    assert_eq!(plain.breakdown.custom_format_score, 0);
    assert!(remux.score > plain.score);
}

fn single_ranked(
    title: &str,
    seeders: i64,
    published_at: Option<chrono::DateTime<Utc>>,
) -> RankedResult {
    let mut result = release(title, seeders);
    result.published_at = published_at;
    let opts = options(None, MediaType::Movie, "Glass Harbor 2031");
    let outcome = score_result_with_options(&result, &opts);
    RankedResult {
        score: outcome.breakdown.total,
        breakdown: outcome.breakdown,
        result,
    }
}

#[test]
fn grab_delay_waits_for_fresh_release_and_grabs_when_old_or_bypassed() {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        ..QualityStandards::default()
    };
    let mut delay_profile = profile(standards);
    delay_profile.grab_delay_hours = 24;
    delay_profile.upgrade_until_score = Some(100);
    let opts = options(
        Some(delay_profile.clone()),
        MediaType::Movie,
        "Glass Harbor 2031",
    );

    // One hour old: hold until 24h after publication.
    let fresh = single_ranked(
        "Glass.Harbor.2031.1080p.WEB-DL",
        40,
        Some(now - Duration::hours(1)),
    );
    let published = fresh.result.published_at.unwrap();
    match grab_delay_select(vec![fresh.clone()], &opts, now, false) {
        GrabDecision::Wait { until, best } => {
            assert_eq!(until, published + Duration::hours(24));
            assert_eq!(best.result.title, "Glass.Harbor.2031.1080p.WEB-DL");
        }
        other => panic!("expected wait, got {other:?}"),
    }

    // Older than the delay: grab now.
    let old = single_ranked(
        "Glass.Harbor.2031.1080p.WEB-DL",
        40,
        Some(now - Duration::hours(25)),
    );
    assert!(matches!(
        grab_delay_select(vec![old], &opts, now, false),
        GrabDecision::Grab(_)
    ));

    // No date counts as old; a future date cannot stretch the wait past the
    // delay from now.
    let undated = single_ranked("Glass.Harbor.2031.1080p.WEB-DL", 40, None);
    assert!(matches!(
        grab_delay_select(vec![undated], &opts, now, false),
        GrabDecision::Grab(_)
    ));
    let future = single_ranked(
        "Glass.Harbor.2031.1080p.WEB-DL",
        40,
        Some(now + Duration::hours(10)),
    );
    match grab_delay_select(vec![future], &opts, now, false) {
        GrabDecision::Wait { until, .. } => assert_eq!(until, now + Duration::hours(24)),
        other => panic!("expected wait, got {other:?}"),
    }

    // User-started search bypasses the delay.
    assert!(matches!(
        grab_delay_select(vec![fresh], &opts, now, true),
        GrabDecision::Grab(_)
    ));

    // A best release at or above `upgrade_until_score` grabs immediately.
    let mut cutoff_profile = delay_profile;
    cutoff_profile.upgrade_until_score = Some(50);
    let cutoff_opts = options(Some(cutoff_profile), MediaType::Movie, "Glass Harbor 2031");
    let fresh = single_ranked(
        "Glass.Harbor.2031.1080p.WEB-DL",
        40,
        Some(now - Duration::hours(1)),
    );
    assert!(matches!(
        grab_delay_select(vec![fresh], &cutoff_opts, now, false),
        GrabDecision::Grab(_)
    ));
}

#[test]
fn tv_identity_penalty_prefers_the_matching_episode_over_a_pack() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        ..QualityStandards::default()
    };
    let mut opts = options(
        Some(profile(standards)),
        MediaType::Episode,
        "Lantern Vale S01E05",
    );
    opts.expected_season = Some(1);
    opts.expected_episode = Some(5);
    let results = vec![
        release("Lantern.Vale.S01.1080p.WEB-DL.x264", 500),
        release("Lantern.Vale.S01E04.1080p.WEB-DL.x264", 400),
        release("Lantern.Vale.S01E05.1080p.WEB-DL.x264", 10),
    ];
    let ranked = rank_all(results, &opts);
    assert_eq!(ranked.len(), 3);
    assert_eq!(
        ranked[0].result.title,
        "Lantern.Vale.S01E05.1080p.WEB-DL.x264"
    );
    assert_eq!(ranked[0].breakdown.identity_penalty, 0.0);
    assert_eq!(ranked[1].breakdown.identity_penalty, -1000.0);
    assert_eq!(ranked[2].breakdown.identity_penalty, -1000.0);
}

#[test]
fn score_breakdown_size_records_the_quality_file_size_component() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        movie_min_size_mb: Some(50),
        movie_max_size_mb: Some(200),
        ..QualityStandards::default()
    };
    let opts = options(
        Some(profile(standards)),
        MediaType::Movie,
        "Glass Harbor 2031",
    );
    let result = release("Glass.Harbor.2031.1080p.WEB-DL.x264", 40);
    let outcome = score_result_with_options(&result, &opts);
    assert_eq!(outcome.breakdown.size, 75.0);

    let opts_no_profile = options(None, MediaType::Movie, "Glass Harbor 2031");
    let outcome = score_result_with_options(&result, &opts_no_profile);
    assert_eq!(outcome.breakdown.size, 0.0);
}

#[test]
fn season_pack_quality_scoring_uses_per_episode_size() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        episode_min_size_mb: Some(500),
        episode_max_size_mb: Some(2_000),
        ..QualityStandards::default()
    };
    let mut opts = options(
        Some(profile(standards)),
        MediaType::Episode,
        "Lantern Vale S01",
    );
    opts.episode_count = Some(10);

    let mut pack = release("Lantern.Vale.S01.1080p.WEB-DL.x264", 40);
    pack.size = 10 * 1024 * 1024 * 1024;
    let outcome = score_result_with_options(&pack, &opts);
    assert_eq!(outcome.breakdown.size, 75.0);
    assert!(outcome.violations.is_empty(), "{:?}", outcome.violations);

    let ranked = rank_all(vec![pack.clone()], &opts);
    assert_eq!(
        ranked.len(),
        1,
        "the per-episode pack size is inside bounds"
    );

    let without_count = RankingOptions {
        episode_count: None,
        ..opts.clone()
    };
    assert!(rank_all(vec![pack.clone()], &without_count).is_empty());

    let single = release("Lantern.Vale.S01E01.720p.WEB-DL.x264", 40);
    let mut single = single;
    single.size = 10 * 1024 * 1024 * 1024;
    assert!(
        rank_all(vec![single], &opts).is_empty(),
        "a single episode is never divided by episode_count"
    );
}

#[test]
fn slash_search_ranks_episode_results_without_the_movie_identity_penalty() {
    let mut episode = release("Show.S01E01.1080p.WEB-DL.x264", 100);
    episode.quality = Some(parse_release_quality(&episode.title));
    let movie_like = release("Show.2020.1080p.WEB-DL.x264", 1);
    let ranked = rank_and_dedupe(vec![movie_like, episode], "Show", 0, 1, false);
    assert_eq!(ranked.len(), 1);
    assert_eq!(ranked[0].title, "Show.S01E01.1080p.WEB-DL.x264");
}

#[test]
fn tied_duplicates_keep_the_first_copy() {
    let first = release("Film.2024.1080p.WEB-DL.x264", 50);
    let second = release("Film.2024.1080p.WEB-DL.x264", 50);
    let first = SearchResult {
        indexer: "First".to_owned(),
        ..first
    };
    let second = SearchResult {
        indexer: "Second".to_owned(),
        ..second
    };
    let deduped = deduplicate(vec![first, second]);
    assert_eq!(deduped.len(), 1);
    assert_eq!(deduped[0].indexer, "First");
}

#[test]
fn grab_delay_with_null_upgrade_cutoff_waits_for_the_delay() {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        ..QualityStandards::default()
    };
    let mut delay_profile = profile(standards);
    delay_profile.grab_delay_hours = 24;
    delay_profile.upgrade_until_score = None;
    let opts = options(Some(delay_profile), MediaType::Movie, "Glass Harbor 2031");
    let fresh = single_ranked(
        "Glass.Harbor.2031.1080p.WEB-DL",
        40,
        Some(now - Duration::hours(1)),
    );
    assert!(matches!(
        grab_delay_select(vec![fresh], &opts, now, false),
        GrabDecision::Wait { .. }
    ));
}
