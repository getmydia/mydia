use std::time::Duration;

use mydia_cardigann_bench::metrics::{DownloadRow, Engine, Failure, Outcome, Row, Tally, compute};
use mydia_cardigann_bench::release::Release;
use mydia_indexers::cardigann::prowlarr::EngineKind;

pub fn ok(titles: &[&str]) -> Outcome {
    let releases = titles.iter().map(|title| Release {
        title: (*title).to_owned(),
        size: Some(1),
        ..Release::default()
    });
    Outcome {
        result: Ok(releases.collect()),
        wall: None,
        network: None,
    }
}

pub fn failed(kind: &str) -> Outcome {
    Outcome {
        result: Err(Failure::new(kind, "why")),
        wall: None,
        network: None,
    }
}

fn timed(wall: u64, network: u64) -> Outcome {
    Outcome {
        wall: Some(Duration::from_millis(wall)),
        network: Some(Duration::from_millis(network)),
        ..ok(&["x"])
    }
}

pub fn row(id: &str, prowlarr: Outcome, builtin: Outcome, prowlarr_based: Outcome) -> Row {
    Row {
        id: id.to_owned(),
        query: "movie",
        delayed: false,
        prowlarr,
        builtin,
        prowlarr_based,
    }
}

#[test]
fn fidelity_leaves_out_definitions_prowlarr_fails_on_and_regressions_list_builtin_only_agreement() {
    let metrics = compute(
        &[
            row("a", ok(&["x", "y"]), ok(&["x", "y"]), ok(&["x", "y"])),
            row("b", ok(&["x"]), ok(&["x"]), ok(&[])),
            row("c", ok(&["x"]), ok(&[]), ok(&["x"])),
            row("d", failed("http"), ok(&["z"]), ok(&[])),
        ],
        &[],
    );
    assert_eq!(metrics.definitions, 4);
    assert_eq!(metrics.judged, 3);
    assert_eq!(metrics.fidelity[&Engine::Builtin], 2);
    assert_eq!(metrics.fidelity[&Engine::ProwlarrBased], 2);
    assert_eq!(metrics.coverage[&Engine::Prowlarr], 3);
    assert_eq!(metrics.coverage[&Engine::Builtin], 3);
    assert_eq!(metrics.coverage[&Engine::ProwlarrBased], 2);
    assert_eq!(metrics.regressions, ["b"]);
}

#[test]
fn a_definition_agrees_only_when_every_query_does() {
    let metrics = compute(
        &[
            row("a", ok(&["x"]), ok(&["x"]), ok(&["x"])),
            row("a", ok(&["x"]), ok(&["x"]), ok(&["y"])),
        ],
        &[],
    );
    assert_eq!(metrics.judged, 1);
    assert_eq!(metrics.fidelity[&Engine::Builtin], 1);
    assert_eq!(metrics.fidelity[&Engine::ProwlarrBased], 0);
    assert_eq!(metrics.regressions, ["a"]);
}

#[test]
fn agreement_starts_at_95_percent() {
    let titles: Vec<String> = (0..20).map(|n| format!("t{n}")).collect();
    let titles: Vec<&str> = titles.iter().map(String::as_str).collect();
    let with = |n: usize| row("a", ok(&titles), ok(&titles[..n]), ok(&titles));
    assert_eq!(compute(&[with(19)], &[]).fidelity[&Engine::Builtin], 1);
    assert_eq!(compute(&[with(18)], &[]).fidelity[&Engine::Builtin], 0);
}

#[test]
fn verified_needs_results_and_agreement_on_every_query_prowlarr_answered() {
    let both = [EngineKind::Builtin, EngineKind::Prowlarr];
    let metrics = compute(
        &[
            row("agrees", ok(&["x"]), ok(&["x"]), ok(&["x"])),
            row("agrees", ok(&["y"]), ok(&["y"]), ok(&["y"])),
            row("half", ok(&["x"]), ok(&["x"]), ok(&["x"])),
            row("half", ok(&["y"]), ok(&["z"]), ok(&["y"])),
            row("empty", ok(&[]), ok(&["x"]), ok(&["x"])),
            row("empty", ok(&[]), ok(&[]), ok(&[])),
            row("one-answer", ok(&["x"]), ok(&["x"]), ok(&["x"])),
            row("one-answer", ok(&[]), ok(&["z"]), failed("timeout")),
            row("error", ok(&["x"]), failed("crash"), failed("timeout")),
        ],
        &[],
    );
    let verified: Vec<(&str, &[EngineKind])> = metrics
        .verified
        .iter()
        .map(|(id, engines)| (id.as_str(), engines.as_slice()))
        .collect();
    assert_eq!(
        verified,
        [
            ("agrees", &both[..]),
            ("half", &both[1..]),
            ("one-answer", &both[..]),
        ]
    );
}

#[test]
fn latency_is_wall_minus_network_where_all_three_answered_without_a_delay() {
    let times = [(100, 90), (200, 150), (300, 250), (1000, 900)];
    let mut rows: Vec<Row> = times
        .map(|(wall, network)| {
            row(
                "a",
                ok(&["x"]),
                timed(wall + 10, network),
                timed(wall, network),
            )
        })
        .into();
    rows.push(Row {
        delayed: true,
        ..row("b", ok(&["x"]), timed(9000, 1), timed(9000, 1))
    });
    rows.push(row("c", ok(&[]), timed(9000, 1), timed(9000, 1)));
    rows.push(row("d", ok(&["x"]), failed("timeout"), timed(9000, 1)));
    let latency = compute(&rows, &[]).latency;
    let based = &latency[&Engine::ProwlarrBased];
    assert_eq!(
        (based.p50_ms, based.p95_ms, based.searches),
        (50.0, 100.0, 4)
    );
    assert_eq!(latency[&Engine::Builtin].searches, 4);
    assert!(!latency.contains_key(&Engine::Prowlarr));
}

#[test]
fn latency_of_nothing_is_missing() {
    assert!(
        compute(&[row("a", ok(&["x"]), ok(&["x"]), ok(&["x"]))], &[])
            .latency
            .is_empty()
    );
}

#[test]
fn errors_are_grouped_by_engine_and_cause() {
    let metrics = compute(
        &[
            row("a", failed("http"), failed("timeout"), ok(&[])),
            row("b", ok(&["x"]), failed("timeout"), failed("crash")),
        ],
        &[],
    );
    assert_eq!(metrics.errors[&Engine::Builtin]["timeout"], ["a", "b"]);
    assert_eq!(metrics.errors[&Engine::ProwlarrBased]["crash"], ["b"]);
    assert_eq!(metrics.errors[&Engine::Prowlarr]["http"], ["a"]);
}

#[test]
fn downloads_are_counted_and_do_not_affect_verified() {
    let rows = [row("a", ok(&["x"]), ok(&["x"]), ok(&["x"]))];
    let hash = |text: &str| Ok(text.to_owned());
    let download = |builtin, prowlarr_based| DownloadRow {
        id: "a".to_owned(),
        prowlarr: hash("1"),
        builtin,
        prowlarr_based,
    };
    let downloads = [
        download(hash("1"), hash("2")),
        download(Err(Failure::new("timeout", "")), hash("1")),
        // Nothing to compare with.
        DownloadRow {
            prowlarr: Err(Failure::new("http", "")),
            ..download(hash("1"), hash("1"))
        },
    ];
    let metrics = compute(&rows, &downloads);
    let tally = |matching, different, failed| Tally {
        matching,
        different,
        failed,
    };
    assert_eq!(metrics.downloads[&Engine::Builtin], tally(1, 0, 1));
    assert_eq!(metrics.downloads[&Engine::ProwlarrBased], tally(1, 1, 0));
    assert_eq!(metrics.downloads_not_judged, 1);
    assert_eq!(metrics.verified, compute(&rows, &[]).verified);
}
