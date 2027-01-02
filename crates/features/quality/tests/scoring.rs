//! Domain tests for release quality parsing, source detection precision,
//! canonical attribute normalization, profile standards validation/scoring,
//! upgrade comparison, profile limits, and custom format pattern matching.
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "test: assertions must fail loudly with exact values"
)]

use mydia_quality::attrs::{
    HdrBase, HdrInfo, MediaFileInput, MediaType, from_media_file, from_quality,
};
use mydia_quality::comparator::{
    ComparatorProfile, UpgradeOptions, UpgradeReason, UpgradeVerdict, check_upgrade, clears_margin,
    is_below_cutoff, profile_limit_violation, score_file,
};
use mydia_quality::custom_formats::{
    CompiledFormat, PatternMatchStatus, compile_pattern, compile_patterns, score_title, slugify,
    test_patterns, validate_patterns,
};
use mydia_quality::languages::{
    AudioLanguagePolicy, FileLanguages, LanguageComparison, LanguagePolicySource, ReleaseLanguages,
    compare_languages, detect_file_languages, gap, none_preferred,
};
use mydia_quality::parser::{
    ParsedQuality, effective_resolution, parse_release_quality, quality_score,
};
use mydia_quality::sources;
use mydia_quality::standards::{QualityStandards, score_media_file};

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_owned()).collect()
}

#[test]
fn parses_release_quality_and_trash_score() {
    let q1 = parse_release_quality("Movie.Name.2023.1080p.BluRay.x264.DTS-Group");
    assert_eq!(q1.resolution.as_deref(), Some("1080p"));
    assert_eq!(q1.source.as_deref(), Some("BluRay"));
    assert_eq!(q1.codec.as_deref(), Some("x264"));
    assert_eq!(q1.audio.as_deref(), Some("DTS"));
    assert_eq!(q1.hdr_format, None);
    assert!(!q1.dolby_vision);
    assert!(!q1.proper);
    assert!(!q1.repack);
    assert_eq!(quality_score(&q1), 800 + 450 + 100 + 100);

    let q2 = parse_release_quality("Show.S01E01.2160p.WEB-DL.DDP5.1.HDR.H.265-Group");
    assert_eq!(q2.resolution.as_deref(), Some("2160p"));
    assert_eq!(q2.source.as_deref(), Some("WEB-DL"));
    assert_eq!(q2.codec.as_deref(), Some("H.265"));
    assert_eq!(q2.audio.as_deref(), Some("DD+ 5.1"));
    assert_eq!(q2.hdr_format, Some(HdrBase::Hdr10));
    assert!(!q2.dolby_vision);

    let q3 = parse_release_quality(
        "Movie.2026.2160p.REMUX.TrueHD.Atmos.7.1.DV.HDR10+.HEVC.PROPER.REPACK-GRP",
    );
    assert_eq!(q3.resolution.as_deref(), Some("2160p"));
    assert_eq!(q3.source.as_deref(), Some("REMUX"));
    assert_eq!(q3.codec.as_deref(), Some("H.265"));
    assert_eq!(q3.audio.as_deref(), Some("TrueHD Atmos 7.1"));
    assert_eq!(q3.hdr_format, Some(HdrBase::Hdr10Plus));
    assert!(q3.dolby_vision);
    assert!(q3.proper);
    assert!(q3.repack);
}

#[test]
fn untagged_release_effective_resolution_is_360p() {
    let q = parse_release_quality("Movie.XviD-AFG");
    assert_eq!(q.resolution, None);
    assert_eq!(q.codec.as_deref(), Some("XviD"));
    assert_eq!(effective_resolution(Some(&q)), "360p");
    assert_eq!(effective_resolution(None), "360p");
}

#[test]
fn source_detection_cam_tier_precision_rules() {
    // Ordinary words containing cam-tier substrings never match.
    assert_eq!(
        sources::detect("Ghosts.2026.1080p.WEB-DL"),
        Some("WEB-DL".into())
    );
    assert_eq!(
        sources::detect("Watchmen.2026.1080p.WEB-DL"),
        Some("WEB-DL".into())
    );
    assert_eq!(sources::detect("Scream.2026.1080p.x264"), None);

    // Lowercase short forms are not tags.
    assert_eq!(sources::detect("Movie.2026.1080p.ts.x264"), None);
    assert_eq!(sources::detect("Movie.2026.1080p.cam.x264"), None);

    // Trailing -TS is a release group, not Telesync.
    assert_eq!(sources::detect("Movie.2026.1080p.x264-TS"), None);

    // First word of title is title zone.
    assert_eq!(sources::detect("Ts.Marlow.2026.1080p.x264"), None);

    // Episode title word `Cam` is lowercase.
    assert_eq!(
        sources::detect("Show.S02E03.Cam.and.Mitch.1080p.WEB-DL"),
        Some("WEB-DL".into())
    );

    // Explicit BluRay outranks cam-tier elsewhere in the name.
    assert_eq!(
        sources::detect("Movie.2026.1080p.BluRay.TS.x264"),
        Some("BluRay".into())
    );

    // Explicit cam-tier detections.
    assert_eq!(
        sources::detect("Movie.2026.1080p.TELESYNC.x264"),
        Some("Telesync".into())
    );
    assert_eq!(
        sources::detect("Movie.2026.1080p.HDTS.x264"),
        Some("Telesync".into())
    );
    assert_eq!(
        sources::detect("Movie.2026.1080p.HDCAM.x264"),
        Some("CAM".into())
    );
    assert_eq!(
        sources::detect("Movie.2026.1080p.CAM.x264"),
        Some("CAM".into())
    );
    assert!(sources::is_cam_tier(Some("Telesync")));
    assert!(!sources::is_cam_tier(Some("BluRay")));
    assert!(!sources::is_cam_tier(None));
}

#[test]
fn attrs_normalizes_media_files_and_releases_consistently() {
    let file = MediaFileInput {
        resolution: Some("4K".to_owned()),
        codec: Some("HEVC (Main 10)".to_owned()),
        audio_codec: Some("truehd".to_owned()),
        audio_codec_raw: Some("TrueHD Atmos 7.1".to_owned()),
        audio_channel_count: None,
        hdr_format: Some(HdrBase::Hdr10),
        dolby_vision_profile: Some(8),
        dolby_vision_bl_compat_id: Some(1),
        source_metadata: Some("BDRip".to_owned()),
        relative_path: None,
        size_bytes: Some(10 * 1024 * 1024 * 1024),
        analyzed: true,
        audio_languages: Vec::new(),
    };

    let attrs = from_media_file(&file, MediaType::Movie);
    assert_eq!(attrs.resolution.as_deref(), Some("2160p"));
    assert_eq!(attrs.video_codec.as_deref(), Some("h265"));
    assert_eq!(attrs.audio_codec.as_deref(), Some("atmos"));
    assert_eq!(attrs.audio_channels.as_deref(), Some("7.1"));
    assert_eq!(
        attrs.hdr_tokens,
        Some(vec!["dolby_vision".to_owned(), "hdr10".to_owned()])
    );
    assert_eq!(attrs.source.as_deref(), Some("BluRay"));
    assert_eq!(attrs.file_size_mb, Some(10240));

    // Cam-tier fallback from relative_path when source_metadata is absent.
    let cam_file = MediaFileInput {
        resolution: Some("1080p".to_owned()),
        codec: Some("h264".to_owned()),
        relative_path: Some("Movie.2026.HDTS.x264.mkv".to_owned()),
        analyzed: true,
        ..MediaFileInput::default()
    };
    let cam_attrs = from_media_file(&cam_file, MediaType::Movie);
    assert_eq!(cam_attrs.source.as_deref(), Some("Telesync"));
    assert_eq!(cam_attrs.hdr_tokens, Some(vec![])); // analyzed SDR -> empty vec, not None

    // Release without HDR token yields hdr_tokens = None (so comparator neutralizes it).
    let rel = parse_release_quality("Movie.2026.1080p.BluRay.Atmos.5.1.x265-GRP");
    let rel_attrs = from_quality(&rel, Some(4 * 1024 * 1024 * 1024), MediaType::Movie);
    assert_eq!(rel_attrs.hdr_tokens, None);
    // Bare Atmos in a release title has unknown audio_codec (not TrueHD Atmos).
    assert_eq!(rel_attrs.audio_codec, None);
    assert_eq!(rel_attrs.audio_channels, None);

    // Pre-parsed Quality with "Atmos 5.1" drops codec but keeps channels.
    let atmos_q = ParsedQuality {
        audio: Some("Atmos 5.1".to_owned()),
        ..ParsedQuality::default()
    };
    let atmos_attrs = from_quality(&atmos_q, None, MediaType::Movie);
    assert_eq!(atmos_attrs.audio_codec, None);
    assert_eq!(atmos_attrs.audio_channels.as_deref(), Some("5.1"));

    // HdrInfo display
    assert_eq!(
        HdrInfo {
            base: Some(HdrBase::Hdr10Plus),
            dv_profile: None,
            bl_compat_id: None
        }
        .display(),
        Some("HDR10+")
    );
}

#[test]
fn quality_standards_folds_legacy_sources_and_validates() {
    let mut standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        preferred_sources: Some(s(&["BDRip", "WEB-DL", "BRRip"])),
        excluded_sources: Some(s(&["BDRip", "CAM"])),
        freeleech_preference: Some("prefer".to_owned()),
        ..QualityStandards::default()
    };
    standards.fold_legacy_sources();
    assert_eq!(standards.preferred_sources, Some(s(&["BluRay", "WEB-DL"])));
    assert_eq!(standards.excluded_sources, Some(s(&["CAM"])));
    assert!(standards.validate().is_ok());

    let empty_res = QualityStandards::default();
    assert!(
        empty_res
            .validate()
            .unwrap_err()
            .to_string()
            .contains("must include at least one preferred resolution")
    );

    let bad_range = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        min_resolution: Some("2160p".to_owned()),
        max_resolution: Some("720p".to_owned()),
        ..QualityStandards::default()
    };
    assert!(
        bad_range
            .validate()
            .unwrap_err()
            .to_string()
            .contains("cannot be greater than max_resolution")
    );

    let bad_freeleech = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        freeleech_preference: Some("always".to_owned()),
        ..QualityStandards::default()
    };
    assert!(
        bad_freeleech
            .validate()
            .unwrap_err()
            .to_string()
            .contains("freeleech_preference")
    );
}

#[test]
fn scoring_and_upgrade_comparator_behave_like_elixir() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p", "2160p"])),
        min_resolution: Some("720p".to_owned()),
        max_resolution: Some("2160p".to_owned()),
        preferred_video_codecs: Some(s(&["hevc", "h264"])),
        preferred_audio_codecs: Some(s(&["atmos", "truehd", "eac3"])),
        preferred_audio_channels: Some(s(&["7.1", "5.1"])),
        preferred_sources: Some(s(&["REMUX", "BluRay", "WEB-DL"])),
        excluded_sources: Some(s(&["CAM", "Telesync"])),
        hdr_formats: Some(s(&["dolby_vision", "hdr10"])),
        movie_min_size_mb: Some(1024),
        movie_max_size_mb: Some(20480),
        ..QualityStandards::default()
    };

    let profile = ComparatorProfile {
        upgrades_allowed: true,
        upgrade_until_score: Some(90),
        min_upgrade_margin: Some(5),
        quality_standards: Some(standards.clone()),
    };

    // Unanalyzed file is unscorable and not below cutoff.
    let unanalyzed = MediaFileInput {
        analyzed: false,
        ..MediaFileInput::default()
    };
    assert_eq!(score_file(&unanalyzed, &profile, MediaType::Movie), None);
    assert!(!is_below_cutoff(&unanalyzed, &profile, MediaType::Movie));

    // Low quality 720p h264 file is below cutoff and gets upgraded by 1080p HEVC BluRay.
    let current_file = MediaFileInput {
        resolution: Some("720p".to_owned()),
        codec: Some("h264".to_owned()),
        audio_codec_raw: Some("DD+ 5.1".to_owned()),
        size_bytes: Some(3 * 1024 * 1024 * 1024),
        analyzed: true,
        ..MediaFileInput::default()
    };
    let current_score = score_file(&current_file, &profile, MediaType::Movie).unwrap();
    assert!(current_score < 90.0, "expected < 90, got {current_score}");
    assert!(is_below_cutoff(&current_file, &profile, MediaType::Movie));

    let candidate = parse_release_quality("Movie.2026.1080p.BluRay.DDP5.1.x265-GRP");
    match check_upgrade(
        &current_file,
        &candidate,
        Some(8 * 1024 * 1024 * 1024),
        &profile,
        MediaType::Movie,
        &UpgradeOptions::default(),
    ) {
        UpgradeVerdict::Upgrade {
            current,
            candidate,
            delta,
        } => {
            assert_eq!(current, current_score);
            assert!(candidate > current);
            assert!(delta >= 5.0);
        }
        other => panic!("expected Upgrade, got {other:?}"),
    }

    // Identical release has delta 0.0 and is rejected even when min_upgrade_margin is 0.
    let zero_margin_profile = ComparatorProfile {
        min_upgrade_margin: Some(0),
        ..profile
    };
    assert!(!clears_margin(0.0, &zero_margin_profile));
    assert!(clears_margin(0.1, &zero_margin_profile));

    // Excluded source causes a violation and score 0.0.
    let cam_file = MediaFileInput {
        resolution: Some("1080p".to_owned()),
        codec: Some("h264".to_owned()),
        relative_path: Some("Movie.2026.1080p.TELESYNC.mkv".to_owned()),
        analyzed: true,
        ..MediaFileInput::default()
    };
    let cam_attrs = from_media_file(&cam_file, MediaType::Movie);
    let cam_res = score_media_file(Some(&standards), &cam_attrs);
    assert_eq!(cam_res.score, 0.0);
    assert!(!cam_res.violations.is_empty());

    // Profile limits: untagged release assumes 360p -> violates min_resolution 720p.
    let untagged = parse_release_quality("Movie.XviD-AFG");
    let limit = profile_limit_violation(
        Some(&untagged),
        None,
        None,
        false,
        &standards,
        MediaType::Movie,
    );
    assert!(
        limit
            .as_deref()
            .is_some_and(|m| m.starts_with("resolution_below_minimum: 360p (assumed"))
    );

    // Season pack per-episode sizing: 10 GB pack / 10 episodes = 1024 MB per episode -> within 1024..20480.
    let ep_standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        episode_min_size_mb: Some(500),
        episode_max_size_mb: Some(2000),
        ..QualityStandards::default()
    };
    let pack = parse_release_quality("Show.S01.1080p.WEB-DL.x265-GRP");
    assert_eq!(
        profile_limit_violation(
            Some(&pack),
            Some(10 * 1_048_576 * 1024),
            Some(10),
            true,
            &ep_standards,
            MediaType::Episode,
        ),
        None
    );
}

#[test]
fn custom_formats_slugify_validate_and_score() {
    assert_eq!(slugify("French VFF!"), "french-vff");
    assert_eq!(slugify("  1080p / x265  "), "1080p-x265");

    assert!(validate_patterns(&[]).is_err());
    assert!(validate_patterns(&[r"[invalid".to_owned()]).is_err());
    assert!(validate_patterns(&[r"\bVFF\b".to_owned()]).is_ok());

    let formats = vec![
        CompiledFormat {
            slug: "lang-vff".to_owned(),
            name: "VFF".to_owned(),
            score: 150,
            reject: false,
            patterns: compile_patterns(&s(&[r"\bVFF\b", r"\bTRUEFRENCH\b"])).unwrap(),
        },
        CompiledFormat {
            slug: "lang-vostfr".to_owned(),
            name: "VOSTFR".to_owned(),
            score: 500,
            reject: true,
            patterns: vec![compile_pattern(r"\bVOSTFR\b").unwrap()],
        },
    ];

    let ok_res = score_title("Film.2024.TrueFrench.1080p.WEB-DL", &formats);
    assert_eq!(ok_res.score, 150);
    assert!(!ok_res.reject);
    assert_eq!(ok_res.matched, vec!["VFF"]);

    // Rejecting format contributes 0 score even when score field is non-zero.
    let rej_res = score_title("Film.2024.VFF.VOSTFR.1080p", &formats);
    assert_eq!(rej_res.score, 150);
    assert!(rej_res.reject);
    assert_eq!(rej_res.matched, vec!["VFF", "VOSTFR"]);

    let pat_res = test_patterns(&s(&[r"\bVFF\b", r"\bVOSTFR\b", r"[bad"]), "Film.2024.VFF");
    assert_eq!(pat_res[0].result, PatternMatchStatus::Match);
    assert_eq!(pat_res[1].result, PatternMatchStatus::Miss);
    assert!(matches!(
        pat_res[2].result,
        PatternMatchStatus::Error { .. }
    ));
}

#[test]
fn custom_formats_match_pcre_lookaround_and_backreferences() {
    assert!(validate_patterns(&[r"^(?!.*\bCAM\b).*$".to_owned()]).is_ok());
    assert!(validate_patterns(&[r"\b(\w+)\s+\1\b".to_owned()]).is_ok());

    let lookahead = compile_pattern(r"^(?!.*\bCAM\b).*$").unwrap();
    assert!(lookahead.is_match("Film.2026.1080p.WEB-DL").unwrap());
    assert!(!lookahead.is_match("Film.2026.CAM.1080p").unwrap());

    let backreference = compile_pattern(r"\b(\w+)-\1\b").unwrap();
    assert!(backreference.is_match("Film.2026.1080p-1080p").unwrap());
    assert!(!backreference.is_match("Film.2026.1080p-x264").unwrap());

    let lookbehind = compile_pattern(r"(?<=2026\.)1080p").unwrap();
    assert!(lookbehind.is_match("Film.2026.1080p").unwrap());
    assert!(!lookbehind.is_match("Film.2025.1080p").unwrap());

    let formats = vec![CompiledFormat {
        slug: "not-cam".to_owned(),
        name: "Not CAM".to_owned(),
        score: 50,
        reject: false,
        patterns: vec![lookahead],
    }];
    assert_eq!(score_title("Film.2026.CAM.1080p", &formats).score, 0);
    assert_eq!(score_title("Film.2026.1080p.WEB-DL", &formats).score, 50);

    let tested = test_patterns(
        &s(&[r"^(?!.*\bCAM\b).*$", r"\b(\w+)-\1\b"]),
        "Film.2026.1080p-1080p",
    );
    assert_eq!(tested[0].result, PatternMatchStatus::Match);
    assert_eq!(tested[1].result, PatternMatchStatus::Match);

    let invalid = compile_pattern("(unclosed").unwrap_err();
    assert_eq!(invalid, "missing closing parenthesis at position 9");
}

/// Elixir compiles `[:unicode, :caseless]` without `:ucp`: `\d`, `\w`, `\s`
/// and `\b` are ASCII classes, their negations match every other code point.
#[test]
fn custom_format_classes_and_boundaries_are_ascii_like_pcre_without_ucp() {
    let matches =
        |pattern: &str, title: &str| compile_pattern(pattern).unwrap().is_match(title).unwrap();

    // Arabic-indic digit three, e acute, no-break space.
    assert!(!matches(r"\d", "\u{663}"));
    assert!(matches(r"\d", "x1"));
    assert!(matches(r"\D", "\u{663}"));
    assert!(!matches(r"^\w+$", "caf\u{e9}"));
    assert!(matches(r"^\w+$", "cafe_1"));
    assert!(matches(r"\W", "\u{e9}"));
    assert!(!matches(r"\s", "\u{a0}"));
    assert!(matches(r"\s", "a b"));
    assert!(matches(r"\S", "\u{a0}"));

    // `\b` sits between an ASCII word character and anything else, so a
    // non-ASCII letter next to `foo` is a boundary (a Unicode `\b` is not).
    assert!(matches(r"\bfoo\b", "\u{e9}foo\u{e9}"));
    assert!(matches(r"\bfoo\b", "Film.foo.1080p"));
    assert!(!matches(r"\bfoo\b", "Film.xfoox.1080p"));
    assert!(matches(r"foo\B", "foox"));
    assert!(!matches(r"foo\B", "foo.x"));

    // Inside a character class. PCRE2 reads `-` after a `\w` escape as a
    // range, so Elixir rejects `[\w-.]`; the escaped hyphen is a literal.
    assert!(!matches(r"^[\d]+$", "\u{663}"));
    assert_eq!(
        compile_pattern(r"^[\w-.]+$").unwrap_err(),
        "invalid range in character class at position 5"
    );
    assert!(matches(r"^[\w\-.]+$", "a-b.c"));
    assert!(!matches(r"^[\w\-.]+$", "caf\u{e9}"));
    assert!(matches(r"^[^\d]+$", "\u{663}"));
    assert!(matches(r"[\D]", "\u{663}"));

    // Groups and backreferences keep their numbering.
    assert!(matches(r"\b(\w+)-\1\b", "x 1080p-1080p"));

    // A compile error reports PCRE2's message and position in the pattern.
    let invalid = compile_pattern(r"\d\w)x").unwrap_err();
    assert_eq!(invalid, "unmatched closing parenthesis at position 4");
    let invalid = compile_pattern(r"\d\w(unclosed").unwrap_err();
    assert_eq!(invalid, "missing closing parenthesis at position 13");
}

#[test]
fn catastrophic_custom_format_pattern_is_bounded_and_misses() {
    let evil = compile_pattern("(a+)+$").unwrap();
    let subject = format!("{}!", "a".repeat(60));

    // The pattern exhausts PCRE2's match limit, as Elixir's :re.run/3 does.
    let error = evil.is_match(&subject).unwrap_err();
    assert!(error.contains("match limit"), "{error}");

    // A pattern that aborts is treated as a miss.
    let formats = vec![CompiledFormat {
        slug: "evil".to_owned(),
        name: "Evil".to_owned(),
        score: 100,
        reject: false,
        patterns: vec![evil],
    }];
    let result = score_title(&subject, &formats);
    assert_eq!(result.score, 0);
    assert!(result.matched.is_empty());
}

#[test]
fn custom_formats_support_pcre_recursion_and_literal_quoting() {
    // Named group recursion matches balanced parentheses.
    let parens = compile_pattern(r"^(?<paren>\((?:[^()]|(?&paren))*\))$").unwrap();
    assert!(parens.is_match("(a(b)c)").unwrap());
    assert!(!parens.is_match("(a(b)c").unwrap());

    // Numeric subroutine call matches palindromes.
    let palindrome = compile_pattern(r"^(.|(.)(?1)\2)$").unwrap();
    assert!(palindrome.is_match("abcba").unwrap());
    assert!(!palindrome.is_match("abcab").unwrap());

    // Whole-pattern recursion compiles as in Elixir.
    assert!(validate_patterns(&[r"(?R)".to_owned()]).is_ok());

    // \Q..\E quotes metacharacters literally, case-insensitively.
    let quoted = compile_pattern(r"\Qa.b\E").unwrap();
    assert!(quoted.is_match("A.B").unwrap());
    assert!(!quoted.is_match("AxB").unwrap());

    // Escapes and class delimiters inside \Q..\E are literal too.
    let quoted_class = compile_pattern(r"\Q\d[\E").unwrap();
    assert!(quoted_class.is_match(r"x\d[y").unwrap());
    assert!(!quoted_class.is_match("x1y").unwrap());
}

fn detected(languages: &[&str], assumed: bool) -> ReleaseLanguages {
    ReleaseLanguages {
        languages: s(languages),
        assumed,
    }
}

fn show_policy(languages: &[&str]) -> AudioLanguagePolicy {
    AudioLanguagePolicy::new(languages, LanguagePolicySource::Show, Some("ja"))
}

fn server_policy() -> AudioLanguagePolicy {
    AudioLanguagePolicy::new(["original", "en"], LanguagePolicySource::Server, Some("ja"))
}

#[test]
fn release_and_file_languages_match_elixir_vocabulary() {
    let cases: &[(&str, Option<&str>, &[&str], bool)] = &[
        (
            "[BlackRabbit] Kaiju Garden (2021) - S02 [Bluray-1080p][Opus 2.0][Dual Audio][AV1]",
            Some("ja"),
            &["en", "ja"],
            false,
        ),
        (
            "Kaiju.Garden.S03E01.1080p.WEBRip.Dual.Audio.AV1-Breeze.mkv",
            Some("ja"),
            &["en", "ja"],
            false,
        ),
        (
            "Kaiju.Garden.S03E04.1080p.CR.WEB-DL.JPN.AAC2.0.H.264.MSubs-ToonsHub.mkv",
            Some("ja"),
            &["ja"],
            false,
        ),
        (
            "[TRC] Kaiju Garden - S02 [English Dub] [CR WEB-RIP 1080p HEVC-10 AAC]",
            Some("ja"),
            &["en"],
            false,
        ),
        (
            "[NekoLATAM].Kaiju.Garden.S01E23.WEBDL-1080p.x264.AAC.2.0[ES+JA].[Spanish.Latino].mkv",
            Some("ja"),
            &["es", "ja"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.TRUEFRENCH.1080p.WEB.x264",
            Some("en"),
            &["fr"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.WEB.x264.Hindi.Dubbed",
            Some("en"),
            &["hi"],
            false,
        ),
        (
            "[Feibanyama] Kaiju Garden S02 [BILIBILI WebRip 2160p HEVC OPUS Multi-Subs]",
            Some("ja"),
            &["ja"],
            true,
        ),
        (
            "Kaiju Garden S03E06 VOSTFR 1080p WEB x264 AAC -Tsundere-Raws (CR).mkv",
            Some("ja"),
            &["ja"],
            true,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.WEB.x264.ESub",
            Some("en"),
            &["en"],
            true,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.BluRay.[DTS+AAC].x264",
            Some("en"),
            &["en"],
            true,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.WEB.x264-DUALiTY",
            Some("en"),
            &["en"],
            true,
        ),
        (
            "Paper.Lantern.Club.2024.GER.DL.1080p.BluRay.x264",
            Some("en"),
            &["de"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.DEU.1080p.WEB.x264",
            Some("en"),
            &["de"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.PL.1080p.WEB-DL.x264.AC3-R22",
            Some("en"),
            &["pl"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.PLDUB.1080p.WEB.x264",
            Some("en"),
            &["pl"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.WEB.x264.Lektor.PL",
            Some("en"),
            &["pl"],
            false,
        ),
        (
            "Paper.Lantern.Club.2024.1080p.WEB.x264-PLAYWEB",
            Some("en"),
            &["en"],
            true,
        ),
        (
            "Kaiju.Garden.S02.1080p.CR.WEB-DL.AAC2.0.H.264-VARYG",
            Some("ja"),
            &["ja"],
            true,
        ),
    ];

    for (title, original, languages, assumed) in cases {
        assert_eq!(
            ReleaseLanguages::detect(Some(title), *original),
            detected(languages, *assumed),
            "{title}"
        );
    }

    assert_eq!(
        ReleaseLanguages::detect(Some("Kaiju.Garden.S01.Dual.Audio.1080p"), None),
        detected(&["en"], false)
    );
    assert_eq!(
        ReleaseLanguages::detect(Some("Kaiju.Garden.S01.1080p"), None),
        ReleaseLanguages {
            languages: Vec::new(),
            assumed: true,
        }
    );
    assert_eq!(
        ReleaseLanguages::detect(None, Some("ja")),
        detected(&["ja"], true)
    );

    // FileLanguages.detect reads canonical codes from audio stream tags,
    // sorted and deduplicated, ignoring undetermined tags.
    let file = MediaFileInput {
        audio_languages: s(&["jpn", "eng", "ja"]),
        ..MediaFileInput::default()
    };
    assert_eq!(
        detect_file_languages(&file),
        FileLanguages::Known(s(&["en", "ja"]))
    );
    let undetermined = MediaFileInput {
        audio_languages: s(&["und", ""]),
        ..MediaFileInput::default()
    };
    assert_eq!(detect_file_languages(&undetermined), FileLanguages::Unknown);
    let untagged = MediaFileInput::default();
    assert_eq!(detect_file_languages(&untagged), FileLanguages::Unknown);

    // FileLanguages.gap?, none_preferred? and compare.
    let server = server_policy();
    let show = show_policy(&["en"]);
    assert!(!gap(Some(&server), &FileLanguages::Known(s(&["ja"]))));
    assert!(!gap(Some(&server), &FileLanguages::Known(s(&["en"]))));
    assert!(gap(Some(&server), &FileLanguages::Known(s(&["it"]))));
    assert!(gap(Some(&show), &FileLanguages::Known(s(&["ja"]))));
    assert!(!gap(Some(&show), &FileLanguages::Known(s(&["en", "ja"]))));
    assert!(!gap(Some(&show), &FileLanguages::Unknown));
    assert!(!gap(None, &FileLanguages::Known(s(&["it"]))));

    assert!(none_preferred(
        Some(&server),
        &FileLanguages::Known(s(&["ru"]))
    ));
    assert!(!none_preferred(
        Some(&server),
        &FileLanguages::Known(s(&["en"]))
    ));
    assert!(!none_preferred(Some(&server), &FileLanguages::Unknown));
    assert!(!none_preferred(None, &FileLanguages::Known(s(&["ru"]))));

    let show_en = show_policy(&["en"]);
    assert_eq!(
        compare_languages(
            Some(&show_en),
            &FileLanguages::Known(s(&["ja"])),
            &FileLanguages::Known(s(&["en", "ja"])),
        ),
        LanguageComparison::Better
    );
    assert_eq!(
        compare_languages(
            Some(&show_en),
            &FileLanguages::Known(s(&["en"])),
            &FileLanguages::Known(s(&["ja"])),
        ),
        LanguageComparison::Worse
    );
    assert_eq!(
        compare_languages(
            Some(&show_en),
            &FileLanguages::Known(s(&["en"])),
            &FileLanguages::Known(s(&["en", "ja"])),
        ),
        LanguageComparison::Equal
    );
    assert_eq!(
        compare_languages(
            Some(&show_en),
            &FileLanguages::Unknown,
            &FileLanguages::Known(s(&["en"])),
        ),
        LanguageComparison::Equal
    );
    assert_eq!(
        compare_languages(
            None,
            &FileLanguages::Known(s(&["ja"])),
            &FileLanguages::Known(s(&["en"]))
        ),
        LanguageComparison::Equal
    );
    assert_eq!(
        FileLanguages::Known(s(&["en", "ja"])).to_list(),
        s(&["en", "ja"])
    );
    assert_eq!(FileLanguages::Unknown.to_list(), Vec::<String>::new());
}

#[test]
fn comparator_language_verdicts_and_reasons() {
    let standards = QualityStandards {
        preferred_resolutions: Some(s(&["1080p"])),
        ..QualityStandards::default()
    };
    let profile = |margin: i32| ComparatorProfile {
        upgrades_allowed: true,
        upgrade_until_score: Some(85),
        min_upgrade_margin: Some(margin),
        quality_standards: Some(standards.clone()),
    };
    let file = |languages: &[&str], resolution: &str| MediaFileInput {
        resolution: Some(resolution.to_owned()),
        codec: Some("h264".to_owned()),
        size_bytes: Some(2 * 1024 * 1024 * 1024),
        analyzed: true,
        audio_languages: s(languages),
        ..MediaFileInput::default()
    };
    let quality = || ParsedQuality {
        resolution: Some("1080p".to_owned()),
        ..ParsedQuality::default()
    };
    let size = Some(2 * 1024 * 1024 * 1024);

    let judge = |file: &MediaFileInput,
                 candidate: &ParsedQuality,
                 profile: &ComparatorProfile,
                 policy: Option<&AudioLanguagePolicy>,
                 languages: Option<ReleaseLanguages>,
                 reasons: Vec<UpgradeReason>| {
        check_upgrade(
            file,
            candidate,
            size,
            profile,
            MediaType::Episode,
            &UpgradeOptions {
                audio_policy: policy.cloned(),
                candidate_languages: languages,
                reasons,
            },
        )
    };

    // An explicit match for the show's language wins without clearing the unreachable margin.
    assert_eq!(
        judge(
            &file(&["jpn"], "1080p"),
            &quality(),
            &profile(100),
            Some(&show_policy(&["en"])),
            Some(detected(&["en", "ja"], false)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::LanguageUpgrade
    );

    // An assumed detection wins only when the file carries no preferred language.
    assert_eq!(
        judge(
            &file(&["rus"], "1080p"),
            &quality(),
            &profile(100),
            Some(&server_policy()),
            Some(detected(&["ja"], true)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::LanguageUpgrade
    );
    assert_eq!(
        judge(
            &file(&["eng"], "1080p"),
            &quality(),
            &profile(100),
            Some(&show_policy(&["ja", "en"])),
            Some(detected(&["ja"], true)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::SameLanguage
    );

    // A candidate that drops the file's language is refused, even for a quality search.
    assert_eq!(
        judge(
            &file(&["eng"], "720p"),
            &quality(),
            &profile(0),
            Some(&show_policy(&["en"])),
            Some(detected(&["ja"], false)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::DropsLanguage
    );

    // A language win does not count on a quality-only search.
    assert!(matches!(
        judge(
            &file(&["jpn"], "1080p"),
            &quality(),
            &profile(100),
            Some(&show_policy(&["en"])),
            Some(detected(&["en"], false)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::BelowMargin { .. }
    ));

    // Equal rank is a quality question, asked only by a quality search.
    assert_eq!(
        judge(
            &file(&["jpn"], "720p"),
            &quality(),
            &profile(0),
            Some(&server_policy()),
            Some(detected(&["ja"], false)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::SameLanguage
    );
    match judge(
        &file(&["jpn"], "720p"),
        &quality(),
        &profile(0),
        Some(&server_policy()),
        Some(detected(&["ja"], false)),
        vec![UpgradeReason::Quality],
    ) {
        UpgradeVerdict::Upgrade { delta, .. } => assert!(delta > 0.0),
        other => panic!("expected Upgrade, got {other:?}"),
    }
    assert!(matches!(
        judge(
            &file(&["jpn"], "720p"),
            &quality(),
            &profile(100),
            Some(&server_policy()),
            Some(detected(&["ja"], false)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::BelowMargin { .. }
    ));

    // Language-only reasons without :quality: a better language wins, an equal
    // rank is SameLanguage and never falls through to quality scoring.
    assert_eq!(
        judge(
            &file(&["jpn"], "720p"),
            &quality(),
            &profile(0),
            Some(&show_policy(&["en"])),
            Some(detected(&["en"], false)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::LanguageUpgrade
    );

    // A file with untagged audio skips the language rules.
    assert_eq!(
        judge(
            &file(&["und"], "720p"),
            &quality(),
            &profile(0),
            Some(&show_policy(&["en"])),
            Some(detected(&["en"], false)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::SameLanguage
    );
    assert!(matches!(
        judge(
            &file(&["und"], "720p"),
            &quality(),
            &profile(0),
            Some(&show_policy(&["en"])),
            Some(detected(&["en"], false)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::Upgrade { .. }
    ));

    // With no options it is the quality comparison it always was.
    assert!(matches!(
        check_upgrade(
            &file(&["jpn"], "720p"),
            &quality(),
            size,
            &profile(0),
            MediaType::Movie,
            &UpgradeOptions::default(),
        ),
        UpgradeVerdict::Upgrade { .. }
    ));

    // A guess that names no language is ignored.
    let language_less_policy = AudioLanguagePolicy::new(["en"], LanguagePolicySource::Show, None);
    assert!(matches!(
        judge(
            &file(&["eng"], "720p"),
            &quality(),
            &profile(0),
            Some(&language_less_policy),
            Some(detected(&[], true)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::Upgrade { .. }
    ));
    assert_eq!(
        judge(
            &file(&["eng"], "720p"),
            &quality(),
            &profile(0),
            Some(&language_less_policy),
            Some(detected(&[], true)),
            vec![UpgradeReason::Language],
        ),
        UpgradeVerdict::SameLanguage
    );

    // A guessed original language still cannot replace the show's chosen language.
    assert_eq!(
        judge(
            &file(&["eng"], "720p"),
            &quality(),
            &profile(0),
            Some(&show_policy(&["en", "ja"])),
            Some(detected(&["ja"], true)),
            vec![UpgradeReason::Quality],
        ),
        UpgradeVerdict::DropsLanguage
    );

    // Preferred language upgrades also work with both reasons present.
    assert_eq!(
        judge(
            &file(&["ru"], "720p"),
            &quality(),
            &profile(100),
            Some(&server_policy()),
            Some(detected(&["en", "ja"], false)),
            vec![UpgradeReason::Quality, UpgradeReason::Language],
        ),
        UpgradeVerdict::LanguageUpgrade
    );
    assert!(matches!(
        judge(
            &file(&["ja"], "720p"),
            &quality(),
            &profile(0),
            Some(&server_policy()),
            Some(detected(&["ja"], false)),
            vec![UpgradeReason::Quality, UpgradeReason::Language],
        ),
        UpgradeVerdict::Upgrade { .. }
    ));
}
