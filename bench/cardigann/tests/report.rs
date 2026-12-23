use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use mydia_cardigann_bench::corpus::{Corpus, Settings, Skipped};
use mydia_cardigann_bench::engines::Prowlarr;
use mydia_cardigann_bench::metrics::{DownloadRow, Failure, Outcome, Row, compute};
use mydia_cardigann_bench::oracle::Oracle;
use mydia_cardigann_bench::redact::Redactor;
use mydia_cardigann_bench::report::{Results, markdown, write};
use mydia_cardigann_bench::runner::{Contestant, Contestants, run};
use mydia_net::Client;

use crate::common::{definition, serve};
use crate::metrics::{failed, ok, row};
use crate::support::run_info;

fn timed(outcome: Outcome) -> Outcome {
    Outcome {
        wall: Some(Duration::from_millis(30)),
        network: Some(Duration::from_millis(10)),
        ..outcome
    }
}

fn results(rows: Vec<Row>, downloads: Vec<DownloadRow>) -> Results {
    Results {
        run: run_info(),
        metrics: compute(&rows, &downloads),
        rows,
        downloads,
        skipped: vec![
            Skipped {
                id: "p1".to_owned(),
                reason: "private, and no credentials given".to_owned(),
            },
            Skipped {
                id: "p2".to_owned(),
                reason: "private, and no credentials given".to_owned(),
            },
            Skipped {
                id: "lost".to_owned(),
                reason: "not downloaded: HTTP 404".to_owned(),
            },
        ],
    }
}

#[test]
fn the_report_has_its_sections_in_order_with_their_numbers() {
    let rows = vec![
        row("agrees", ok(&["x"]), timed(ok(&["x"])), timed(ok(&["x"]))),
        row(
            "worse",
            ok(&["x", "a|b"]),
            timed(ok(&["x", "a|b"])),
            timed(ok(&["x", "z"])),
        ),
        row("broken", failed("http"), failed("crash"), ok(&[])),
    ];
    let hash = || Ok("1".to_owned());
    let downloads = vec![DownloadRow {
        id: "agrees".to_owned(),
        prowlarr: hash(),
        builtin: hash(),
        prowlarr_based: Err(Failure::new("engine", "why")),
    }];
    let text = markdown(&results(rows, downloads));
    let mut rest = text.as_str();
    for expected in [
        "2032-05-04",
        "`aaaa`",
        "1.2.3.4",
        "`bbbb`",
        "## Coverage",
        "| Prowlarr | 2 of 3 |",
        "## Fidelity",
        "| Built-in | 2 of 2 (100.0%) |",
        "| Prowlarr-based | 1 of 2 (50.0%) |",
        "## Regressions",
        "| worse | movie | 2 / 2 / 2 | 0.33 | a\\|b | z |",
        "## Added latency",
        "| Built-in | 20.0 | 20.0 | 2 |",
        "## Downloads",
        "| Built-in | 1 | 0 | 0 |",
        "| Prowlarr-based | 0 | 0 | 1 |",
        "agrees (Prowlarr-based: engine: why)",
        "## Errors",
        "| Prowlarr | http | 1 | broken |",
        "| Built-in | crash | 1 | broken |",
        "## Left out",
        "| not downloaded: HTTP 404 | 1 | lost |",
        "| private, and no credentials given | 2 |",
        "## Every query",
        "| agrees | movie | 1 | 1 | 1 | 1.00 | 1.00 |",
        "| broken | movie | http | crash | 0 | n/a | n/a |",
    ] {
        let at = rest.find(expected);
        assert!(at.is_some(), "no {expected} in the rest of\n{text}");
        rest = &rest[at.unwrap() + expected.len()..];
    }
}

#[tokio::test]
async fn no_secret_reaches_the_report() {
    // A Prowlarr that repeats whatever it was sent.
    let echo = |request: axum::extract::Request| async move {
        let key = request.headers()["x-api-key"].to_str().unwrap().to_owned();
        let query = "title=x&password=hunter%202%21";
        let message = format!("no {} with {key}, {query}, hunter 2!", request.uri());
        (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({"message": message})),
        )
    };
    let base = serve(Router::new().fallback(echo)).await;
    let secrets = ["the-api-key", "hunter 2!"];
    let oracle = Oracle::new(Client::direct(), &base, secrets[0].to_owned());
    let fake: Arc<dyn Contestant> = Arc::new(Prowlarr(Arc::new(oracle)));
    let contestants = Contestants {
        prowlarr: Arc::clone(&fake),
        builtin: Arc::clone(&fake),
        prowlarr_based: fake,
    };
    let mut private = definition("private-site", String::new());
    private.settings = Settings::from([("password".to_owned(), secrets[1].to_owned())]);
    let corpus = Corpus {
        commit: String::new(),
        definitions: vec![private],
        skipped: Vec::new(),
    };
    let redactor = Redactor::new(secrets.map(str::to_owned));
    let (rows, downloads) = run(&corpus, &contestants, &redactor, |_| {}).await;
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("new/folder");
    write(&out, &results(rows, downloads)).unwrap();
    for name in ["report.md", "results.json"] {
        let text = std::fs::read_to_string(out.join(name)).unwrap();
        assert!(
            text.contains("[removed]"),
            "{name} has no trace of the error"
        );
        for secret in ["the-api-key", "hunter 2", "hunter%202"] {
            assert!(!text.contains(secret), "a secret is in {name}");
        }
    }
}

#[test]
fn the_results_file_has_every_title_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let rows = vec![row(
        "a",
        ok(&["Tin Meadow"]),
        timed(ok(&["Iron Meadow"])),
        failed("crash"),
    )];
    write(dir.path(), &results(rows, Vec::new())).unwrap();
    let text = std::fs::read_to_string(dir.path().join("results.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let row = &json["rows"][0];
    assert_eq!(row["prowlarr"]["result"]["Ok"][0]["title"], "Tin Meadow");
    assert_eq!(row["builtin"]["result"]["Ok"][0]["title"], "Iron Meadow");
    assert_eq!(row["builtin"]["wall_ms"], 30.0);
    assert_eq!(row["prowlarr_based"]["result"]["Err"]["kind"], "crash");
}
