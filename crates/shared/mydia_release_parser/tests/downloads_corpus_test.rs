#![allow(
    clippy::cast_precision_loss,
    clippy::collapsible_if,
    clippy::doc_markdown,
    clippy::expect_used,
    clippy::float_cmp,
    clippy::needless_lifetimes,
    clippy::panic,
    clippy::redundant_closure,
    clippy::redundant_closure_for_method_calls,
    clippy::ref_option,
    clippy::similar_names,
    clippy::too_many_arguments,
    clippy::unwrap_used,
    reason = "ported Elixir golden tests: assertions, fixtures and literal floats"
)]
//! Partial port of `test/mydia/downloads/release_parser_corpus_test.exs`.
//!
//! The Elixir downloads suite goes through `Mydia.Downloads.ReleaseIntake.parse_release/1`,
//! which validates and — critically — strips torrent-name noise (`[...]`,
//! `{...}`, `【...】` blocks and CJK season markers `第N季`) before calling
//! `ReleaseParser.parse/1`. `ReleaseIntake` is not part of this crate, so:
//!
//! - The pure release-name cases (no tracker brackets / CJK cleaning needed)
//!   are ported against `parse` directly, keeping the same frozen-tier
//!   assertions (type, lowercased title, year/season/episodes).
//! - The cleaning-dependent cases (4 tests: 3 tracker-tag cases and the CJK
//!   bracket/season marker case) are recorded as `#[ignore]` placeholders with
//!   the original inputs, because the parser alone does not perform that
//!   cleaning. The validator's reject-tier behavior is also outside this crate.

use mydia_release_parser::{MediaType, parse};

fn lower_title(input: &str) -> String {
    parse(input).title.unwrap_or_default().to_lowercase()
}

#[test]
fn movie_the_matrix_1999() {
    let info = parse("The.Matrix.1999.1080p.BluRay.x264-SPARKS");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(
        lower_title("The.Matrix.1999.1080p.BluRay.x264-SPARKS"),
        "the matrix"
    );
    assert_eq!(info.year, Some(1999));
}

#[test]
fn movie_inception_2010() {
    let info = parse("Inception (2010) 720p BluRay x264-YIFY");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(
        lower_title("Inception (2010) 720p BluRay x264-YIFY"),
        "inception"
    );
    assert_eq!(info.year, Some(2010));
}

#[test]
fn movie_dune_2021() {
    let info = parse("Dune.2021.2160p.WEB-DL.x265-EVO");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(lower_title("Dune.2021.2160p.WEB-DL.x265-EVO"), "dune");
    assert_eq!(info.year, Some(2021));
}

#[test]
fn movie_the_lord_of_the_rings_2001() {
    let info = parse("The.Lord.of.the.Rings.2001.1080p.BluRay.x264-GROUP");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(
        lower_title("The.Lord.of.the.Rings.2001.1080p.BluRay.x264-GROUP"),
        "the lord of the rings"
    );
    assert_eq!(info.year, Some(2001));
}

#[test]
fn movie_interstellar_2014() {
    let info = parse("Interstellar.2014.1080p.BluRay.x264");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(
        lower_title("Interstellar.2014.1080p.BluRay.x264"),
        "interstellar"
    );
    assert_eq!(info.year, Some(2014));
}

#[test]
fn episode_breaking_bad_s01e01() {
    let info = parse("Breaking.Bad.S01E01.720p.HDTV.x264-CTU");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("Breaking.Bad.S01E01.720p.HDTV.x264-CTU"),
        "breaking bad"
    );
    assert_eq!(info.season, Some(1));
    assert_eq!(info.episodes, Some(vec![1]));
}

#[test]
fn episode_friends_s1e5() {
    let info = parse("Friends.S1E5.1080p.WEB-DL.x264-NTb");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(lower_title("Friends.S1E5.1080p.WEB-DL.x264-NTb"), "friends");
    assert_eq!(info.season, Some(1));
    assert_eq!(info.episodes, Some(vec![5]));
}

#[test]
fn episode_game_of_thrones_1x01() {
    let info = parse("Game.of.Thrones.1x01.720p.HDTV.x264-CTU");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("Game.of.Thrones.1x01.720p.HDTV.x264-CTU"),
        "game of thrones"
    );
    assert_eq!(info.season, Some(1));
    assert_eq!(info.episodes, Some(vec![1]));
}

#[test]
fn episode_the_big_bang_theory_s10e15() {
    let info = parse("The.Big.Bang.Theory.S10E15.1080p.WEB-DL.x264-RBB");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("The.Big.Bang.Theory.S10E15.1080p.WEB-DL.x264-RBB"),
        "the big bang theory"
    );
    assert_eq!(info.season, Some(10));
    assert_eq!(info.episodes, Some(vec![15]));
}

#[test]
fn episode_stranger_things_s02e03() {
    let info = parse("Stranger.Things.S02E03.1080p.WEBRip.x265");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("Stranger.Things.S02E03.1080p.WEBRip.x265"),
        "stranger things"
    );
    assert_eq!(info.season, Some(2));
    assert_eq!(info.episodes, Some(vec![3]));
}

#[test]
fn episode_breaking_bad_s05e01_dual() {
    let info = parse("Breaking.Bad.S05E01.DUAL.1080p.BluRay.x264-GRP");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("Breaking.Bad.S05E01.DUAL.1080p.BluRay.x264-GRP"),
        "breaking bad"
    );
    assert_eq!(info.season, Some(5));
    assert_eq!(info.episodes, Some(vec![1]));
}

#[test]
fn season_pack_house_of_the_dragon_s01() {
    let info = parse("House.of.the.Dragon.S01.COMPLETE.2160p.BluRay.x265-GROUP");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("House.of.the.Dragon.S01.COMPLETE.2160p.BluRay.x265-GROUP"),
        "house of the dragon"
    );
    assert_eq!(info.season, Some(1));
    // Season pack: a season with no specific episodes.
    assert!(
        info.episodes
            .as_ref()
            .is_none_or(|episodes| episodes.is_empty())
    );
}

#[test]
fn season_pack_yellowstone_s04() {
    let info = parse("Yellowstone.S04.1080p.BluRay.x264-MIXED");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("Yellowstone.S04.1080p.BluRay.x264-MIXED"),
        "yellowstone"
    );
    assert_eq!(info.season, Some(4));
    assert!(
        info.episodes
            .as_ref()
            .is_none_or(|episodes| episodes.is_empty())
    );
}

#[test]
fn season_pack_naruto_s2() {
    let info = parse("Naruto.S2.720p.WEB-DL.x264-GRP");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(lower_title("Naruto.S2.720p.WEB-DL.x264-GRP"), "naruto");
    assert_eq!(info.season, Some(2));
    assert!(
        info.episodes
            .as_ref()
            .is_none_or(|episodes| episodes.is_empty())
    );
}

#[test]
fn season_pack_the_last_of_us_s02() {
    let info = parse("The.Last.of.Us.S02.1080p.WEB-DL.DDP5.1.x265-GROUP");
    assert_eq!(info.r#type, MediaType::TvShow);
    assert_eq!(
        lower_title("The.Last.of.Us.S02.1080p.WEB-DL.DDP5.1.x265-GROUP"),
        "the last of us"
    );
    assert_eq!(info.season, Some(2));
    assert!(
        info.episodes
            .as_ref()
            .is_none_or(|episodes| episodes.is_empty())
    );
}

#[test]
fn edition_movie_blade_runner_1982() {
    // Edition extraction (Director's Cut, Extended, ...) is not represented;
    // the release must still classify as a movie with the base title.
    let info = parse("Blade.Runner.1982.Directors.Cut.1080p.BluRay.x264-GROUP");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(info.year, Some(1982));
    assert!(
        info.title
            .unwrap_or_default()
            .to_lowercase()
            .contains("blade runner")
    );
}

#[test]
fn edition_movie_watchmen_2009() {
    let info = parse("Watchmen.2009.Extended.Cut.1080p.BluRay.x264-GROUP");
    assert_eq!(info.r#type, MediaType::Movie);
    assert_eq!(info.year, Some(2009));
    assert!(
        info.title
            .unwrap_or_default()
            .to_lowercase()
            .contains("watchmen")
    );
}

// ---- Skipped: require Mydia.Downloads.ReleaseIntake.clean_torrent_name/1 ----

#[test]
#[ignore = "non-parser: ReleaseIntake strips leading tracker bracket tags before parse"]
fn skipped_cleaned_tracker_bracket_tags() {
    // Original Elixir cases (all expect clean titles after tracker-tag removal):
    //   "[47BT]Yellowstone.S02.1080p.BluRay.x264-MIXED" -> "yellowstone", season 2
    //   "[Ex-torrenty.org]The.Last.of.Us.S02.1080p.WEB-DL.x265" -> "the last of us", season 2
    //   "[Tracker]Severance.S02.MULTi.1080p.WEB-DL.x264-GRP" -> "severance", season 2
}

#[test]
#[ignore = "non-parser: ReleaseIntake strips CJK brackets and 第N季 season markers before parse"]
fn skipped_cjk_brackets_and_season_markers() {
    // Original Elixir case:
    //   "【高清剧集网 www.BTHDTV.com】猎魔人 第二季.The.Witcher.S02E01.1080p.WEB-DL.x265"
    //   -> tv_show, season 2, episodes [1], title "猎魔人 The Witcher"
}
