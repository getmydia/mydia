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
//! Port of `test/mydia/library/release_parser/corpus_test.exs`.
//!
//! Runs the Rust V3 parser against the harvested Sonarr + Radarr corpus
//! (2,305 cases) with the exact Elixir corpus semantics:
//! - Unsupported fields are ignored (`absolute_episode`, `absolute_episodes`,
//!   `version`, `proper`, `repack`, `airdate`, `cleaned`, `special_episode`,
//!   `season_part`, `part`, `reality`, `language_tags`, `language`, `hash`,
//!   `first_season`, `month`, `day`). Other fixture fields such as `edition`,
//!   `tmdb_id`, `imdb_id`, `expected` are likewise not in the supported set.
//! - Supported fields: `title`, `season`, `episode`, `episodes`, `year`,
//!   `release_group`.
//! - Season/episode expected `0` means "no assertion" (Sonarr encodes missing
//!   info as 0).
//! - Titles are normalized by lowercasing, replacing `[-_.':]` with a space,
//!   collapsing whitespace and trimming.
//! - A case with no supported assertions counts as a pass.
//!
//! Current Elixir main passes 1,786/2,305 = 77.5% and asserts only a smoke
//! floor >= 70%. This port pins the exact Elixir pass count (and total), so
//! any other divergence from Elixir — including an accidental extra pass — fails:
//! the target is identical results, not 100%. Known failure clusters are
//! reported below.
//!
//! The downloads corpus (`test/mydia/downloads/release_parser_corpus_test.exs`)
//! is handled in `downloads_corpus_test.rs`: the cases expressible as pure
//! release-name parses are ported there, and the ones that depend on
//! `ReleaseIntake` torrent-name cleaning are skipped with a note.

use std::collections::BTreeMap;

use mydia_release_parser::{ParsedFileInfo, parse};
use serde_json::{Map, Value, json};

const IGNORED_FIELDS: &[&str] = &[
    "absolute_episode",
    "absolute_episodes",
    "version",
    "proper",
    "repack",
    "airdate",
    "cleaned",
    "special_episode",
    "season_part",
    "part",
    "reality",
    "language_tags",
    "language",
    "hash",
    "first_season",
    "month",
    "day",
];

/// Supported fields in alphabetical order, matching Elixir's small-map
/// iteration order used when it picks the first failing field for a cluster.
const SUPPORTED_FIELDS: &[&str] = &[
    "episode",
    "episodes",
    "release_group",
    "season",
    "title",
    "year",
];

const ELIXIR_BASELINE_PASS: usize = 1786;
/// Cases only this port passes: `series_pack` drops "Complete Series" from the
/// title ("Series Title Complete Series S01 S04 ...").
const SERIES_PACK_PASS: usize = 1;
const ELIXIR_BASELINE_TOTAL: usize = 2305;

#[derive(Debug, Clone)]
struct CorpusCase {
    input: String,
    expected: Map<String, Value>,
    source_method: String,
    source_label: &'static str,
}

#[derive(Debug)]
struct Fixture {
    source: String,
    source_ref: Option<String>,
    harvested_at: Option<String>,
    cases: Vec<CorpusCase>,
    exclusions: Vec<Value>,
}

fn load_fixture(label: &'static str, json_text: &str) -> Fixture {
    let root: Value = serde_json::from_str(json_text).expect("valid fixture JSON");
    let cases = root["cases"]
        .as_array()
        .expect("fixture cases array")
        .iter()
        .map(|case| {
            let input = case["input"]
                .as_str()
                .expect("case input string")
                .to_string();
            let expected = case["expected"]
                .as_object()
                .unwrap_or_else(|| panic!("case expected map for {input:?}"))
                .clone();
            let source_method = case["source_method"].as_str().unwrap_or("").to_string();
            CorpusCase {
                input,
                expected,
                source_method,
                source_label: label,
            }
        })
        .collect();

    Fixture {
        source: root["source"]
            .as_str()
            .expect("fixture source string")
            .to_string(),
        source_ref: root["source_ref"].as_str().map(str::to_string),
        harvested_at: root["harvested_at"].as_str().map(str::to_string),
        cases,
        exclusions: root["exclusions"].as_array().cloned().unwrap_or_default(),
    }
}

fn sonarr_fixture() -> Fixture {
    load_fixture("sonarr", include_str!("fixtures/sonarr_corpus.json"))
}

fn radarr_fixture() -> Fixture {
    load_fixture("radarr", include_str!("fixtures/radarr_corpus.json"))
}

fn all_cases() -> Vec<CorpusCase> {
    let mut cases = sonarr_fixture().cases;
    cases.extend(radarr_fixture().cases);
    cases
}

fn normalize_title(s: &str) -> String {
    let lowered = s.to_lowercase();
    let replaced: String = lowered
        .chars()
        .map(|c| match c {
            '-' | '_' | '.' | '\'' | ':' => ' ',
            other => other,
        })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn opt_string_value(value: &Option<String>) -> Value {
    match value {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    }
}

fn opt_i32_value(value: Option<i32>) -> Value {
    match value {
        Some(n) => Value::from(n),
        None => Value::Null,
    }
}

fn actual_field_value(result: &ParsedFileInfo, field: &str) -> Value {
    match field {
        "title" => opt_string_value(&result.title),
        "year" => opt_i32_value(result.year),
        "season" => opt_i32_value(result.season),
        "episode" => match result
            .episodes
            .as_ref()
            .and_then(|episodes| episodes.first())
        {
            Some(episode) => Value::from(*episode),
            None => Value::Null,
        },
        "episodes" => match &result.episodes {
            Some(episodes) => json!(episodes),
            None => Value::Null,
        },
        "release_group" => opt_string_value(&result.release_group),
        other => panic!("unsupported corpus field {other:?}"),
    }
}

fn field_match(field: &str, expected: &Value, actual: &Value) -> bool {
    // Sonarr fixtures encode "no info" as 0 for episode/season. Treat that
    // as "no assertion" so we don't penalize correct nil parses.
    if matches!(field, "season" | "episode") && expected.as_i64() == Some(0) {
        return true;
    }

    if field == "title" {
        if let (Some(expected_title), Some(actual_title)) = (expected.as_str(), actual.as_str()) {
            return normalize_title(expected_title) == normalize_title(actual_title);
        }
    }

    expected == actual
}

fn field_cluster(field: &str) -> &'static str {
    match field {
        "title" => "title_mismatch",
        "season" => "season_mismatch",
        "episode" => "episode_mismatch",
        "episodes" => "episodes_mismatch",
        "year" => "year_mismatch",
        "release_group" => "release_group_mismatch",
        _ => "other",
    }
}

#[derive(Debug)]
struct CaseOutcome {
    passed: bool,
    input: String,
    source_method: String,
    source_label: &'static str,
    cluster: &'static str,
    expected_field: Option<&'static str>,
    expected_value: Option<Value>,
    actual_value: Option<Value>,
}

fn run_case(case: &CorpusCase) -> CaseOutcome {
    let result = parse(&case.input);

    // Filter to fields the corpus can evaluate (unsupported fixture fields are
    // dropped, then only supported fields are considered).
    let assertions: Vec<(&'static str, &Value)> = SUPPORTED_FIELDS
        .iter()
        .filter_map(|&field| {
            if IGNORED_FIELDS.contains(&field) {
                return None;
            }
            case.expected.get(field).map(|value| (field, value))
        })
        .collect();

    if assertions.is_empty() {
        // Nothing supported — count as pass (no assertion to fail).
        return CaseOutcome {
            passed: true,
            input: case.input.clone(),
            source_method: case.source_method.clone(),
            source_label: case.source_label,
            cluster: "no_supported_fields",
            expected_field: None,
            expected_value: None,
            actual_value: None,
        };
    }

    let mut failure: Option<(&'static str, &Value, Value)> = None;
    for (field, expected) in assertions {
        let actual = actual_field_value(&result, field);
        if !field_match(field, expected, &actual) {
            failure = Some((field, expected, actual));
            break;
        }
    }

    match failure {
        None => CaseOutcome {
            passed: true,
            input: case.input.clone(),
            source_method: case.source_method.clone(),
            source_label: case.source_label,
            cluster: "ok",
            expected_field: None,
            expected_value: None,
            actual_value: None,
        },
        Some((field, expected, actual)) => CaseOutcome {
            passed: false,
            input: case.input.clone(),
            source_method: case.source_method.clone(),
            source_label: case.source_label,
            cluster: field_cluster(field),
            expected_field: Some(field),
            expected_value: Some(expected.clone()),
            actual_value: Some(actual),
        },
    }
}

#[test]
fn sonarr_and_radarr_corpus_pass_rate_meets_elixir_baseline() {
    let cases = all_cases();
    let total = cases.len();

    assert_eq!(
        total, ELIXIR_BASELINE_TOTAL,
        "expected the 2,305-case harvested Sonarr+Radarr corpus"
    );

    let outcomes: Vec<CaseOutcome> = cases.iter().map(run_case).collect();
    let pass_count = outcomes.iter().filter(|o| o.passed).count();
    let fail_count = outcomes.len() - pass_count;
    let rate = pass_count as f64 / total as f64;

    let mut cluster_counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    for outcome in outcomes.iter().filter(|o| !o.passed) {
        *cluster_counts.entry(outcome.cluster).or_insert(0) += 1;
    }
    let mut cluster_breakdown: Vec<(&'static str, usize)> = cluster_counts.into_iter().collect();
    cluster_breakdown.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));

    println!("\n========================================");
    println!(
        "Corpus pass rate: {pass_count}/{total} ({:.1}%)",
        rate * 100.0
    );
    println!("Failures: {fail_count}");
    println!("By cluster:");
    for (cluster, n) in &cluster_breakdown {
        println!("  {cluster}: {n}");
    }
    println!("========================================\n");

    // Print a handful of examples per failing cluster for diagnostics.
    let mut by_cluster: BTreeMap<&'static str, Vec<&CaseOutcome>> = BTreeMap::new();
    for outcome in outcomes.iter().filter(|o| !o.passed) {
        by_cluster.entry(outcome.cluster).or_default().push(outcome);
    }
    for (cluster, list) in &by_cluster {
        println!("Cluster {cluster} — first 5 examples:");
        for r in list.iter().take(5) {
            println!("  [{}] INPUT: {}", r.source_label, r.input);
            println!(
                "  EXPECTED: {:?} = {:?}",
                r.expected_field, r.expected_value
            );
            println!("  GOT: {:?}", r.actual_value);
            println!("  SOURCE_METHOD: {}", r.source_method);
        }
        println!();
    }

    // Smoke floor from Elixir: >= 70%, as in the Elixir corpus test.
    assert!(
        rate >= 0.70,
        "Corpus pass rate {:.1}% below 70% smoke-test floor. See cluster breakdown above.",
        rate * 100.0
    );
    // Elixir main passes 1,786/2,305 (77.5%), and `series_pack` adds one. The
    // other known failures are expected to stay failures.
    assert_eq!(
        pass_count,
        ELIXIR_BASELINE_PASS + SERIES_PACK_PASS,
        "Corpus pass count {pass_count}/{total} differs from Elixir's {ELIXIR_BASELINE_PASS}/{ELIXIR_BASELINE_TOTAL} plus {SERIES_PACK_PASS}. \
         See cluster breakdown above."
    );
}

#[test]
fn sonarr_and_radarr_fixture_metadata_is_preserved() {
    let sonarr = sonarr_fixture();
    let radarr = radarr_fixture();

    assert_eq!(sonarr.source, "https://github.com/Sonarr/Sonarr");
    assert_eq!(
        sonarr.source_ref.as_deref(),
        Some("4c66cc2c330050131fa31b4be8667415ebe28b7e")
    );
    assert_eq!(
        sonarr.harvested_at.as_deref(),
        Some("2026-05-13T15:26:42.366348Z")
    );
    assert_eq!(sonarr.cases.len(), 1348);
    assert_eq!(sonarr.exclusions.len(), 21);

    assert_eq!(radarr.source, "https://github.com/Radarr/Radarr");
    assert_eq!(
        radarr.source_ref.as_deref(),
        Some("065414211d275a86c7b580d000065f548aafbcb5")
    );
    assert_eq!(
        radarr.harvested_at.as_deref(),
        Some("2026-05-13T15:26:43.764364Z")
    );
    assert_eq!(radarr.cases.len(), 957);
    assert_eq!(radarr.exclusions.len(), 33);

    assert_eq!(sonarr.cases.len() + radarr.cases.len(), 2305);

    for case in sonarr.cases.iter().chain(radarr.cases.iter()) {
        assert!(!case.input.is_empty());
        assert!(!case.expected.is_empty() || !case.input.is_empty());
    }
}

#[test]
fn bitmagnet_sample_fixture_metadata_is_preserved() {
    let root: Value =
        serde_json::from_str(include_str!("fixtures/bitmagnet_sample.json")).expect("json");
    assert_eq!(root["source"], "bitmagnet-mock");
    assert_eq!(root["sampled_at"], "2026-05-13T15:26:47.568488Z");

    let cases = root["cases"].as_array().expect("cases");
    assert_eq!(cases.len(), 2);

    assert_eq!(cases[0]["input"], "Mock.Show.S01E01.1080p.WEB-DL.x265-MOCK");
    assert_eq!(
        cases[0]["info_hash"],
        "0000000000000000000000000000000000000001"
    );
    assert_eq!(cases[0]["soft_truth"]["title"], "Mock Show");
    assert_eq!(cases[0]["soft_truth"]["content_type"], "tv_show");
    assert_eq!(cases[0]["soft_truth"]["video_resolution"], "1080p");

    assert_eq!(cases[1]["input"], "Mock.Movie.2024.2160p.BluRay.x265-MOCK");
    assert_eq!(
        cases[1]["info_hash"],
        "0000000000000000000000000000000000000002"
    );
    assert_eq!(cases[1]["soft_truth"]["title"], "Mock Movie");
    assert_eq!(cases[1]["soft_truth"]["content_type"], "movie");
    assert_eq!(cases[1]["soft_truth"]["video_resolution"], "2160p");
}

#[test]
fn bitmagnet_sample_inputs_parse_to_their_soft_truth() {
    use mydia_release_parser::MediaType;

    let root: Value =
        serde_json::from_str(include_str!("fixtures/bitmagnet_sample.json")).expect("json");
    let cases = root["cases"].as_array().expect("cases");

    let tv = parse(cases[0]["input"].as_str().unwrap());
    assert_eq!(tv.r#type, MediaType::TvShow);
    assert_eq!(tv.title.as_deref(), Some("Mock Show"));
    assert_eq!(tv.quality.resolution.as_deref(), Some("1080p"));

    let movie = parse(cases[1]["input"].as_str().unwrap());
    assert_eq!(movie.r#type, MediaType::Movie);
    assert_eq!(movie.title.as_deref(), Some("Mock Movie"));
    assert_eq!(movie.quality.resolution.as_deref(), Some("2160p"));
}
