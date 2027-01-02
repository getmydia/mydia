//! The quality guide's rules: every combination of answers makes a profile
//! that does what the answers say, and the library analysis reads files right.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_quality::guide::matching::{GuideIssue, LibraryFile, compare};
use mydia_quality::guide::suggest::{SuggestionReason, suggest, summarize};
use mydia_quality::guide::{
    GuideAnswers, GuideAudio, GuideCodec, GuideHdr, GuideNote, GuideResolution, GuideSize,
    GuideUpgrades,
};
use mydia_quality::{
    BUILTIN_FORMATS, CanonicalAttrs, CompiledFormat, HdrBase, MediaFileInput, MediaType,
    UpgradeOptions, UpgradeVerdict, check_upgrade, compile_patterns, is_below_cutoff,
    is_better_file, parse_release_quality, score_media_file, score_title,
};
use mydia_quality::{ComparatorProfile, guide::GuideRules};
use uuid::Uuid;

const MB: u64 = 1024 * 1024;
const GB: u64 = 1024 * MB;

fn every_answer() -> Vec<GuideAnswers> {
    let mut out = Vec::new();
    for resolution in [
        GuideResolution::Hd,
        GuideResolution::FullHd,
        GuideResolution::PreferUhd,
        GuideResolution::UhdOnly,
    ] {
        for size in [
            GuideSize::Small,
            GuideSize::Balanced,
            GuideSize::High,
            GuideSize::Remux,
        ] {
            for codec in [
                GuideCodec::Any,
                GuideCodec::PreferX265,
                GuideCodec::AvoidX265,
            ] {
                for hdr in [GuideHdr::Sdr, GuideHdr::Hdr10, GuideHdr::DolbyVision] {
                    for audio in [GuideAudio::Any, GuideAudio::Surround, GuideAudio::Lossless] {
                        for upgrades in [
                            GuideUpgrades::Never,
                            GuideUpgrades::Target,
                            GuideUpgrades::Best,
                        ] {
                            out.push(GuideAnswers {
                                resolution,
                                size,
                                codec,
                                hdr,
                                audio,
                                upgrades,
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

fn answers() -> GuideAnswers {
    GuideAnswers {
        resolution: GuideResolution::FullHd,
        size: GuideSize::Balanced,
        codec: GuideCodec::Any,
        hdr: GuideHdr::Sdr,
        audio: GuideAudio::Any,
        upgrades: GuideUpgrades::Target,
    }
}

fn comparator(rules: &GuideRules) -> ComparatorProfile {
    ComparatorProfile {
        upgrades_allowed: rules.upgrades_allowed,
        upgrade_until_score: Some(rules.upgrade_until_score),
        min_upgrade_margin: Some(rules.min_upgrade_margin),
        quality_standards: Some(rules.quality_standards.clone()),
    }
}

/// The best file possible for `answers`, at `resolution`.
fn best(rules: &GuideRules, resolution: &str) -> CanonicalAttrs {
    let standards = &rules.quality_standards;
    let first = |list: &Option<Vec<String>>, other: &str| {
        list.as_ref()
            .and_then(|items| items.first())
            .map_or_else(|| other.to_owned(), Clone::clone)
    };
    CanonicalAttrs {
        resolution: Some(resolution.to_owned()),
        video_codec: Some(first(&standards.preferred_video_codecs, "h264")),
        audio_codec: Some(first(&standards.preferred_audio_codecs, "aac")),
        audio_channels: Some(first(&standards.preferred_audio_channels, "2.0")),
        hdr_tokens: Some(
            standards
                .hdr_formats
                .iter()
                .flatten()
                .take(1)
                .cloned()
                .collect(),
        ),
        source: Some(first(&standards.preferred_sources, "BluRay")),
        file_size_mb: standards.movie_min_size_mb,
        media_type: MediaType::Movie,
    }
}

#[test]
fn every_combination_of_answers_makes_a_profile_that_works() {
    for answers in every_answer() {
        let rules = answers.build();
        let standards = &rules.quality_standards;
        standards.validate().unwrap();
        assert!(
            (1..=100).contains(&rules.upgrade_until_score),
            "{answers:?}"
        );
        assert!(rules.description.len() < 255, "{answers:?}");

        let cutoff = f64::from(rules.upgrade_until_score);
        let margin = f64::from(rules.min_upgrade_margin);
        let (lowest, wanted) = answers.resolution.range();
        let score = |attrs: &CanonicalAttrs| score_media_file(Some(standards), attrs).score;

        let top = score(&best(&rules, wanted));
        assert!(
            top >= cutoff,
            "unreachable cutoff: {answers:?} {top} {cutoff}"
        );

        if lowest != wanted {
            let fallback = score(&best(&rules, lowest));
            assert!(fallback > 0.0, "the fallback is refused: {answers:?}");
            // Any file of the wanted resolution that fits replaces it.
            let plain = CanonicalAttrs {
                source: best(&rules, wanted).source,
                hdr_tokens: Some(Vec::new()),
                ..best(&rules, wanted)
            };
            assert!(
                score(&plain) >= fallback + margin,
                "{wanted} does not replace {lowest}: {answers:?} {} {fallback}",
                score(&plain)
            );
        }
    }
}

#[test]
fn a_file_that_has_what_was_asked_for_ends_the_upgrades() {
    for answers in every_answer() {
        if answers.upgrades != GuideUpgrades::Target {
            continue;
        }
        let answers = answers.normalized();
        let rules = answers.build();
        let (_, wanted) = answers.resolution.range();
        // The least that still answers every question, from an unknown source.
        let plain = CanonicalAttrs {
            video_codec: Some("h265".to_owned()),
            audio_codec: Some(
                if answers.audio == GuideAudio::Lossless {
                    "flac"
                } else {
                    "aac"
                }
                .to_owned(),
            ),
            audio_channels: Some(
                if answers.audio == GuideAudio::Any {
                    "2.0"
                } else {
                    "5.1"
                }
                .to_owned(),
            ),
            hdr_tokens: Some(Vec::new()),
            source: (answers.size == GuideSize::Remux).then(|| "REMUX".to_owned()),
            ..best(&rules, wanted)
        };
        let score = score_media_file(Some(&rules.quality_standards), &plain).score;
        assert!(
            score >= f64::from(rules.upgrade_until_score),
            "{answers:?}: {score} is under {}",
            rules.upgrade_until_score
        );
    }
}

#[test]
fn a_stereo_file_is_not_enough_for_surround_sound() {
    let answers = GuideAnswers {
        audio: GuideAudio::Surround,
        ..answers()
    };
    let profile = comparator(&answers.build());
    let below = |audio: &str| {
        let mut input = file("M", "1080p", "H.264", audio, 8 * GB).input;
        input.source_metadata = Some("BluRay".to_owned());
        is_below_cutoff(&input, &profile, MediaType::Movie)
    };
    assert!(below("AAC 2.0"));
    assert!(!below("DD+ 5.1"));
    assert!(!below("TrueHD 7.1"));
}

#[test]
fn answers_another_answer_makes_meaningless_change_nothing() {
    let plain = answers().build();
    let hdr = GuideAnswers {
        hdr: GuideHdr::DolbyVision,
        ..answers()
    };
    assert_eq!(hdr.build(), plain);
    let uhd = GuideAnswers {
        resolution: GuideResolution::UhdOnly,
        ..answers()
    };
    let avoid = GuideAnswers {
        codec: GuideCodec::AvoidX265,
        ..uhd
    };
    assert_eq!(avoid.build(), uhd.build());
    assert!(
        !uhd.build()
            .custom_format_scores
            .iter()
            .any(|f| f.format_slug == "x265-hd")
    );
}

#[test]
fn notes_explain_surprising_combinations() {
    let uhd = GuideAnswers {
        resolution: GuideResolution::UhdOnly,
        audio: GuideAudio::Lossless,
        ..answers()
    };
    assert_eq!(
        uhd.build().notes,
        [
            GuideNote::UhdOnlySkipsTitles,
            GuideNote::LosslessNeedsLargerFiles,
            GuideNote::DolbyVisionOnlyRefused
        ]
    );
    let avoid = GuideAnswers {
        resolution: GuideResolution::PreferUhd,
        codec: GuideCodec::AvoidX265,
        hdr: GuideHdr::DolbyVision,
        ..answers()
    };
    assert_eq!(avoid.build().notes, [GuideNote::UhdIsAlwaysX265]);
    assert_eq!(answers().build().notes, []);
}

fn formats() -> Vec<CompiledFormat> {
    BUILTIN_FORMATS
        .iter()
        .map(|format| CompiledFormat {
            slug: format.slug.to_owned(),
            name: format.name.to_owned(),
            score: 0,
            reject: false,
            patterns: compile_patterns(
                &format
                    .patterns
                    .iter()
                    .map(|p| (*p).to_owned())
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        })
        .collect()
}

#[test]
fn built_in_formats_match_the_releases_they_describe() {
    let formats = formats();
    let found = |title: &str| -> Vec<String> { score_title(title, &formats).matched };
    for (title, expected) in [
        ("Movie.2020.1080p.BluRay.x264-GROUP", &[][..]),
        ("Movie.2020.1080p.WEB-DL.DDP5.1.H.264-GROUP", &[]),
        ("Movie.2020.2160p.WEB-DL.DV.HDR10.H.265-GROUP", &[]),
        ("Movie.2020.2160p.WEB-DL.DV.HDR10+.H.265-GROUP", &[]),
        ("Movie.2020.2160p.WEB-DL.DV.HDR.H.265-GROUP", &[]),
        (
            "Movie.2020.2160p.UHD.BluRay.REMUX.HEVC.TrueHD.7.1-GROUP",
            &[],
        ),
        ("Movie.2020.1080p.BluRay.REMUX.AVC.DTS-HD.MA.5.1-GROUP", &[]),
        ("Movie.2020.2160p.UHD.BluRay.x265-GROUP", &[]),
        ("Step.Up.3D.2010.1080p.BluRay.x264-GROUP", &[]),
        ("Show.S01E01.1080p.SBS.WEB-DL.AAC2.0.H.264-GROUP", &[]),
        ("The.Complete.Guide.2020.1080p.WEB-DL.H.264-GROUP", &[]),
        ("Full.Metal.Jacket.1987.1080p.BluRay.x264-GROUP", &[]),
        ("Full.Blu.Ray.Tour.2010.1080p.BluRay.x264-GROUP", &[]),
        ("Show.COMPLETE.BluRay.1080p.x264-GROUP", &[]),
        ("Movie.2020.COMPLETE.UHD.BLURAY-GROUP", &["Full disc"]),
        (
            "Movie.2020.1080p.Blu-ray.AVC.DTS-HD.MA.5.1-GROUP",
            &["Full disc"],
        ),
        ("Movie.2020.COMPLETE.BLURAY-GROUP", &["Full disc"]),
        (
            "Movie.2020.2160p.UHD.Blu-ray.HEVC.TrueHD.7.1-GROUP",
            &["Full disc"],
        ),
        ("Movie.2020.BD50.1080p-GROUP", &["Full disc"]),
        ("Movie.2020.3D.1080p.BluRay.x264-GROUP", &["3D"]),
        ("Movie.2020.1080p.Half-SBS.BluRay.x264-GROUP", &["3D"]),
        ("Movie.1980.2160p.AI.Upscaled.H.265-GROUP", &["Upscaled"]),
        (
            "Movie.2020.2160p.WEB-DL.DV.H.265-GROUP",
            &["Dolby Vision without HDR10"],
        ),
        ("Movie.2020.1080p.WEB-DL.x265-GROUP", &["x265 below 4K"]),
        ("Movie.2020.720p.BluRay.HEVC-GROUP", &["x265 below 4K"]),
        ("Movie.2020.1080p.WEB-DL.AV1-GROUP", &["AV1"]),
        (
            "Movie (2020) [1080p] [BluRay] [5.1] [YTS.MX]",
            &["Low quality groups"],
        ),
        ("Movie.2020.1080p.BluRay.x264-YIFY", &["Low quality groups"]),
    ] {
        assert_eq!(found(title), expected, "{title}");
    }
}

fn file(title: &str, resolution: &str, codec: &str, audio: &str, size: u64) -> LibraryFile {
    let id = Uuid::new_v4();
    LibraryFile {
        subject: id,
        item: id,
        title: title.to_owned(),
        media_type: MediaType::Movie,
        monitored: true,
        profile: None,
        input: MediaFileInput {
            resolution: Some(resolution.to_owned()),
            codec: Some(codec.to_owned()),
            audio_codec: Some(audio.to_owned()),
            size_bytes: Some(size),
            analyzed: true,
            ..MediaFileInput::default()
        },
    }
}

#[test]
fn a_library_is_compared_by_the_best_file_of_each_title() {
    let good = file("Good", "1080p", "H.264", "AAC 5.1", 8 * GB);
    let worse_copy = LibraryFile {
        input: file("Good", "720p", "H.264", "AAC 2.0", 2 * GB).input,
        ..good.clone()
    };
    let mut waiting = file("Waiting", "1080p", "H.264", "AAC 5.1", 8 * GB);
    waiting.input.analyzed = false;
    let files = [
        worse_copy,
        good,
        file("Low", "720p", "H.264", "AAC 5.1", 3 * GB),
        file("Sharp", "2160p", "HEVC", "AAC 5.1", 12 * GB),
        file("Huge", "1080p", "H.264", "AAC 5.1", 40 * GB),
        waiting,
    ];
    let report = compare(answers(), &answers().build(), &files, None);
    assert_eq!(
        (report.checked, report.matching, report.unchecked),
        (4, 1, 1)
    );
    // Too many pixels or too big is never replaced by something smaller.
    assert_eq!(report.upgradable, 1);
    let counted: Vec<_> = report.issues.iter().map(|i| (i.issue, i.count)).collect();
    assert_eq!(
        counted,
        [
            (GuideIssue::LowerResolution, 1),
            (GuideIssue::HigherResolution, 1),
            (GuideIssue::TooLarge, 1)
        ]
    );
    let titles: Vec<_> = report.examples.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(titles, ["Low", "Sharp", "Huge"]);

    let never = GuideAnswers {
        upgrades: GuideUpgrades::Never,
        ..answers()
    };
    assert_eq!(compare(never, &never.build(), &files, None).upgradable, 0);
}

#[test]
fn upgrades_are_counted_for_the_titles_they_reach() {
    let low = |profile, monitored| LibraryFile {
        profile,
        monitored,
        ..file("Low", "720p", "H.264", "AAC 5.1", 3 * GB)
    };
    let (guide, other) = (Uuid::new_v4(), Uuid::new_v4());
    let files = [
        low(None, true),
        low(Some(guide), true),
        low(Some(other), true),
        low(None, false),
    ];
    let report = compare(answers(), &answers().build(), &files, Some(guide));
    assert_eq!((report.upgradable, report.upgradable_elsewhere), (3, 1));
}

#[test]
fn of_copies_outside_the_limits_the_one_with_the_least_wrong_counts() {
    let clean = file("Movie", "1080p", "H.264", "AAC 5.1", 40 * GB);
    let mut cinema = clean.clone();
    cinema.input.source_metadata = Some("CAM".to_owned());
    for files in [[clean.clone(), cinema.clone()], [cinema, clean]] {
        let report = compare(answers(), &answers().build(), &files, None);
        assert_eq!((report.issues.len(), report.upgradable), (1, 0));
        assert_eq!(report.issues.first().unwrap().issue, GuideIssue::TooLarge);
    }
}

#[test]
fn a_copy_with_the_sound_asked_for_counts_before_a_better_picture() {
    let surround = GuideAnswers {
        codec: GuideCodec::PreferX265,
        audio: GuideAudio::Surround,
        ..answers()
    };
    let mut stereo = file("Movie", "1080p", "HEVC", "AAC 2.0", 8 * GB);
    stereo.input.source_metadata = Some("BluRay".to_owned());
    let mut fits = LibraryFile {
        input: file("Movie", "1080p", "H.264", "DD+ 5.1", 8 * GB).input,
        ..stereo.clone()
    };
    fits.input.source_metadata = Some("WEB-DL".to_owned());
    for files in [[stereo.clone(), fits.clone()], [fits, stereo]] {
        let report = compare(surround, &surround.build(), &files, None);
        assert_eq!(report.upgradable, 0);
    }
}

#[test]
fn short_episodes_are_not_too_small() {
    let mut short = file("Short", "1080p", "H.264", "AAC 2.0", 88 * MB);
    short.media_type = MediaType::Episode;
    let report = compare(answers(), &answers().build(), &[short], None);
    assert_eq!((report.matching, report.upgradable), (1, 0));
}

#[test]
fn channels_come_from_the_stream_when_the_description_has_none() {
    let mut counted = file("Counted", "1080p", "H.264", "aac", 8 * GB);
    counted.input.audio_channel_count = Some(6);
    let mut named = file("Named", "1080p", "H.264", "AAC Stereo", 8 * GB);
    named.input.audio_channel_count = Some(6);
    let audio = summarize(&[counted, named]).audio;
    let audio: Vec<_> = audio.iter().map(|a| (a.value.as_str(), a.count)).collect();
    assert_eq!(audio, [("stereo", 1), ("surround", 1)]);
}

#[test]
fn a_size_many_files_exceed_is_not_suggested() {
    let library = |large: usize| -> Vec<LibraryFile> {
        (0..20)
            .map(|n| if n < large { 8 * GB } else { 2 * GB })
            .map(|size| file("Movie", "1080p", "H.264", "AAC 2.0", size))
            .collect()
    };
    let size = |large| suggest(&library(large)).unwrap().answers.size;
    assert_eq!(size(2), GuideSize::Small);
    assert_eq!(size(4), GuideSize::Balanced);

    let far_larger: Vec<_> = (0..10)
        .map(|n| if n < 4 { 25 * GB } else { 2 * GB })
        .map(|size| file("Movie", "1080p", "H.264", "AAC 2.0", size))
        .collect();
    let suggestion = suggest(&far_larger).unwrap();
    assert_eq!(suggestion.answers.size, GuideSize::High);
}

#[test]
fn codec_sound_and_hdr_are_compared_with_the_answers() {
    let answers = GuideAnswers {
        resolution: GuideResolution::PreferUhd,
        codec: GuideCodec::AvoidX265,
        hdr: GuideHdr::Hdr10,
        audio: GuideAudio::Surround,
        ..answers()
    };
    let mut dolby = file("Dolby", "2160p", "HEVC", "DD+ 5.1", 20 * GB);
    dolby.input.dolby_vision_profile = Some(5);
    let mut hdr = file("HDR", "2160p", "HEVC", "DD+ 5.1", 20 * GB);
    hdr.input.hdr_format = Some(HdrBase::Hdr10);
    let files = [
        dolby,
        hdr,
        file("Stereo", "1080p", "HEVC", "AAC 2.0", 8 * GB),
    ];
    let report = compare(answers, &answers.build(), &files, None);
    assert_eq!(report.matching, 1);
    let issues = |title: &str| {
        report
            .examples
            .iter()
            .find(|example| example.title == title)
            .map(|example| example.issues.clone())
            .unwrap()
    };
    assert_eq!(issues("Dolby"), [GuideIssue::Hdr]);
    assert_eq!(
        issues("Stereo"),
        [
            GuideIssue::LowerResolution,
            GuideIssue::Codec,
            GuideIssue::Audio
        ]
    );
}

#[test]
fn a_4k_web_release_replaces_a_1080p_disc_but_never_the_reverse() {
    let answers = GuideAnswers {
        resolution: GuideResolution::PreferUhd,
        size: GuideSize::High,
        ..answers()
    };
    let profile = comparator(&answers.build());
    let mut full_hd = file("M", "1080p", "H.264", "TrueHD Atmos 7.1", 20 * GB).input;
    full_hd.source_metadata = Some("BluRay".to_owned());
    let verdict = |input: &MediaFileInput, name: &str| {
        check_upgrade(
            input,
            &parse_release_quality(name),
            Some(20 * GB),
            &profile,
            MediaType::Movie,
            &UpgradeOptions::default(),
        )
    };
    assert!(is_below_cutoff(&full_hd, &profile, MediaType::Movie));
    // Not even when nothing about it but the resolution can be better.
    for upgrades in [GuideUpgrades::Target, GuideUpgrades::Best] {
        let profile = comparator(
            &GuideAnswers {
                upgrades,
                ..answers
            }
            .build(),
        );
        assert!(is_below_cutoff(&full_hd, &profile, MediaType::Movie));
    }
    assert!(matches!(
        verdict(&full_hd, "M.2020.2160p.WEB-DL.DDP5.1.H.265-GROUP"),
        UpgradeVerdict::Upgrade { .. }
    ));
    let uhd = file("M", "2160p", "HEVC", "DD+ 5.1", 20 * GB).input;
    assert!(!is_below_cutoff(&uhd, &profile, MediaType::Movie));
    assert!(!matches!(
        verdict(&uhd, "M.2020.1080p.BluRay.TrueHD.7.1.x264-GROUP"),
        UpgradeVerdict::Upgrade { .. }
    ));
}

#[test]
fn what_was_asked_for_counts_whatever_else_a_file_has() {
    let verdict = |answers: GuideAnswers, input: &MediaFileInput, name: &str| {
        check_upgrade(
            input,
            &parse_release_quality(name),
            Some(12 * GB),
            &comparator(&answers.build()),
            MediaType::Movie,
            &UpgradeOptions::default(),
        )
    };

    // Good picture does not make up for stereo.
    let surround = GuideAnswers {
        codec: GuideCodec::PreferX265,
        audio: GuideAudio::Surround,
        ..answers()
    };
    let mut stereo = file("M", "1080p", "HEVC", "DD+ 2.0", 8 * GB).input;
    stereo.source_metadata = Some("BluRay".to_owned());
    let profile = comparator(&surround.build());
    assert!(is_below_cutoff(&stereo, &profile, MediaType::Movie));
    let worse_picture = "M.2020.1080p.WEB-DL.DDP5.1.H.264-GROUP";
    assert!(matches!(
        verdict(surround, &stereo, worse_picture),
        UpgradeVerdict::Upgrade { .. }
    ));
    // And once it has surround sound, it does not go back.
    let web = file("M", "1080p", "H.264", "DD+ 5.1", 8 * GB).input;
    assert!(!is_below_cutoff(&web, &profile, MediaType::Movie));
    assert!(matches!(
        verdict(surround, &web, "M.2020.1080p.BluRay.DDP2.0.x265-GROUP"),
        UpgradeVerdict::BelowMargin { .. }
    ));
    assert!(!is_better_file(
        &web,
        &stereo,
        20.0,
        &profile,
        MediaType::Movie
    ));
    assert!(is_better_file(
        &stereo,
        &web,
        -5.0,
        &profile,
        MediaType::Movie
    ));

    // A 4K release replaces a 1080p one that is better in all other ways.
    let uhd = GuideAnswers {
        resolution: GuideResolution::PreferUhd,
        size: GuideSize::High,
        hdr: GuideHdr::Hdr10,
        audio: GuideAudio::Lossless,
        ..answers()
    };
    let mut disc = file("M", "1080p", "HEVC", "TrueHD Atmos 7.1", 20 * GB).input;
    disc.hdr_format = Some(HdrBase::Hdr10);
    disc.source_metadata = Some("BluRay".to_owned());
    assert!(matches!(
        verdict(uhd, &disc, "M.2020.2160p.WEB-DL.DDP5.1.HDR.H.265-GROUP"),
        UpgradeVerdict::Upgrade { .. }
    ));
    // Not one the profile never takes.
    assert!(!matches!(
        verdict(uhd, &disc, "M.2020.2160p.CAM.DDP5.1.H.265-GROUP"),
        UpgradeVerdict::Upgrade { .. }
    ));
}

#[test]
fn an_oversized_file_only_gives_way_to_a_higher_resolution() {
    let answers = GuideAnswers {
        resolution: GuideResolution::PreferUhd,
        size: GuideSize::Small,
        audio: GuideAudio::Surround,
        ..answers()
    };
    let profile = comparator(&answers.build());
    let mut remux = file("M", "1080p", "H.264", "DTS-HD MA 2.0", 30 * GB).input;
    remux.source_metadata = Some("REMUX".to_owned());
    let upgrades = |name: &str| {
        matches!(
            check_upgrade(
                &remux,
                &parse_release_quality(name),
                Some(10 * GB),
                &profile,
                MediaType::Movie,
                &UpgradeOptions::default(),
            ),
            UpgradeVerdict::Upgrade { .. }
        )
    };
    assert!(upgrades("M.2020.2160p.WEB-DL.DDP5.1.H.265-GROUP"));
    assert!(!upgrades("M.2020.2160p.CAM.DDP5.1.H.265-GROUP"));
    assert!(!upgrades("M.2020.1080p.WEB-DL.DDP5.1.H.264-GROUP"));
    let smaller = file("M", "1080p", "H.264", "DD+ 5.1", 5 * GB).input;
    assert!(!is_better_file(
        &remux,
        &smaller,
        80.0,
        &profile,
        MediaType::Movie
    ));
}

#[test]
fn unknown_sound_does_not_make_upgrades_go_in_circles() {
    let lossless = GuideAnswers {
        audio: GuideAudio::Lossless,
        ..answers()
    };
    let profile = comparator(&lossless.build());
    let flac = file("M", "1080p", "H.264", "FLAC 5.1", 8 * GB).input;
    let pcm = file("M", "1080p", "HEVC", "PCM 5.1", 8 * GB).input;
    let better = |current, new| is_better_file(current, new, 7.0, &profile, MediaType::Movie);
    assert!(better(&pcm, &flac));
    assert!(!better(&flac, &pcm));

    // Nor does an unknown resolution.
    let mut unknown = flac.clone();
    unknown.resolution = None;
    assert!(better(&unknown, &flac));
    assert!(!better(&flac, &unknown));
}

#[test]
fn nothing_is_suggested_for_a_nearly_empty_library() {
    assert_eq!(suggest(&[]), None);
    let few: Vec<_> = (0..3)
        .map(|_| file("A", "720p", "H.264", "AAC 2.0", GB))
        .collect();
    assert_eq!(suggest(&few[..2]), None);
    assert!(suggest(&few).is_some());
    let mut waiting = file("A", "1080p", "H.264", "AAC 2.0", GB);
    waiting.input.analyzed = false;
    assert_eq!(suggest(std::slice::from_ref(&waiting)), None);
    assert_eq!(summarize(&[waiting]).unchecked, 1);
}

#[test]
fn a_small_x265_library_is_recognized() {
    let files: Vec<_> = (0..10)
        .map(|_| file("A", "1080p", "HEVC", "AAC 2.0", 2 * GB))
        .collect();
    let suggestion = suggest(&files).unwrap();
    assert_eq!(
        suggestion.answers,
        GuideAnswers {
            size: GuideSize::Small,
            codec: GuideCodec::PreferX265,
            ..answers()
        }
    );
    assert!(
        suggestion
            .reasons
            .contains(&SuggestionReason::X265 { percent: 100 })
    );
    // Its own suggestion fits it.
    let report = compare(
        suggestion.answers,
        &suggestion.answers.build(),
        &files,
        None,
    );
    assert_eq!(report.matching, 10);
}

#[test]
fn a_4k_remux_library_is_recognized_from_its_file_names() {
    let files: Vec<_> = (0..4)
        .map(|n| {
            let mut file = file("A", "2160p", "HEVC", "TrueHD Atmos 7.1", 60 * GB);
            file.input.relative_path = Some(format!(
                "Movie {n} (2020)/Movie.{n}.2020.2160p.BluRay.REMUX.HEVC-GROUP.mkv"
            ));
            file.input.hdr_format = Some(HdrBase::Hdr10);
            file.input.dolby_vision_profile = (n < 2).then_some(7);
            file
        })
        .collect();
    assert_eq!(
        suggest(&files).unwrap().answers,
        GuideAnswers {
            resolution: GuideResolution::UhdOnly,
            size: GuideSize::Remux,
            codec: GuideCodec::Any,
            hdr: GuideHdr::DolbyVision,
            audio: GuideAudio::Lossless,
            upgrades: GuideUpgrades::Target,
        }
    );
}

#[test]
fn a_few_4k_titles_do_not_suggest_4k() {
    let library = |uhd: usize| -> Vec<_> {
        (0..10)
            .map(|n| {
                let resolution = if n < uhd { "2160p" } else { "1080p" };
                file("A", resolution, "HEVC", "AAC 2.0", 8 * GB)
            })
            .collect()
    };
    let resolution = |uhd| suggest(&library(uhd)).unwrap().answers.resolution;
    assert_eq!(resolution(3), GuideResolution::FullHd);
    assert_eq!(resolution(4), GuideResolution::PreferUhd);
}

#[test]
fn a_long_show_counts_as_one_title() {
    let show = Uuid::new_v4();
    let mut files: Vec<_> = (0..200)
        .map(|_| {
            let mut episode = file("Show", "720p", "H.264", "AAC 2.0", 400 * MB);
            episode.item = show;
            episode.media_type = MediaType::Episode;
            episode
        })
        .collect();
    files.extend((0..4).map(|_| file("Movie", "1080p", "H.264", "AC-3 5.1", 8 * GB)));
    let suggestion = suggest(&files).unwrap();
    assert_eq!(suggestion.answers.resolution, GuideResolution::FullHd);
    assert_eq!(suggestion.answers.audio, GuideAudio::Surround);
    let summary = summarize(&files);
    assert_eq!((summary.movies, summary.episodes), (4, 200));
    assert_eq!(summary.resolutions[0].value, "720p");
}
