use std::path::Path;

use chrono::NaiveDate;
use mydia_cardigann_bench::metrics::{Metrics, Row, compute};
use mydia_cardigann_bench::report::RunInfo;
use mydia_cardigann_bench::support::{Refusal, write_support};
use mydia_indexers::cardigann::prowlarr::EngineKind;
use mydia_indexers::cardigann::support::EngineSupport;

use crate::metrics::{ok, row};

pub fn run_info() -> RunInfo {
    RunInfo {
        date: NaiveDate::from_ymd_opt(2032, 5, 4).unwrap(),
        mydia_commit: "aaaa".to_owned(),
        prowlarr_version: "1.2.3.4".to_owned(),
        definitions_commit: "bbbb".to_owned(),
        limited: false,
    }
}

/// A run where Prowlarr found something on `answered` definitions.
fn measured(answered: usize) -> Metrics {
    let rows: Vec<Row> = (0..answered)
        .rev()
        .map(|n| row(&format!("site-{n:02}"), ok(&["x"]), ok(&["x"]), ok(&["y"])))
        .chain([row("silent", ok(&[]), ok(&["x"]), ok(&["x"]))])
        .collect();
    compute(&rows, &[])
}

fn files_in(dir: &Path) -> Vec<String> {
    let names = std::fs::read_dir(dir).unwrap();
    names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn the_written_file_is_what_the_server_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engine_support.json");
    write_support(&path, &run_info(), &measured(30)).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let support: EngineSupport = serde_json::from_str(&text).unwrap();
    assert_eq!(support.verified_on, Some(run_info().date));
    assert_eq!(support.prowlarr_version, "1.2.3.4");
    assert_eq!(support.definitions_commit, "bbbb");
    assert_eq!(support.verified.len(), 30);
    assert_eq!(support.verified_engines("site-07"), [EngineKind::Builtin]);
    assert!(support.verified_engines("silent").is_empty());
    assert!(text.find("site-01").unwrap() < text.find("site-02").unwrap());
    assert!(text.ends_with("}\n"));
    assert_eq!(files_in(dir.path()), ["engine_support.json"]);
}

#[test]
fn a_run_that_proves_too_little_leaves_the_file_alone() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("engine_support.json");
    std::fs::write(&path, "before").unwrap();
    let few = write_support(&path, &run_info(), &measured(29)).unwrap_err();
    assert!(
        matches!(few, Refusal::TooFewFromProwlarr { answered: 29 }),
        "{few}"
    );
    let limited = RunInfo {
        limited: true,
        ..run_info()
    };
    let limited = write_support(&path, &limited, &measured(40)).unwrap_err();
    assert!(matches!(limited, Refusal::Limited), "{limited}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "before");
    assert_eq!(files_in(dir.path()), ["engine_support.json"]);
}
