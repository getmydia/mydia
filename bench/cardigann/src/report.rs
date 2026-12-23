//! What a run measured, for people (`report.md`) and for later questions
//! (`results.json`).

use std::collections::BTreeMap;
use std::path::Path;

use chrono::NaiveDate;
use serde::Serialize;

use crate::corpus::Skipped;
use crate::matcher::diff;
use crate::metrics::{AGREEMENT, DownloadRow, Engine, Metrics, Outcome, Row};
use crate::release::Release;

#[derive(Debug, Clone, Serialize)]
pub struct RunInfo {
    pub date: NaiveDate,
    pub mydia_commit: String,
    pub prowlarr_version: String,
    pub definitions_commit: String,
    /// Only some of the definitions ran.
    pub limited: bool,
}

#[derive(Debug, Serialize)]
pub struct Results {
    pub run: RunInfo,
    pub metrics: Metrics,
    pub rows: Vec<Row>,
    pub downloads: Vec<DownloadRow>,
    pub skipped: Vec<Skipped>,
}

/// Writes both files into `dir`, which is created.
pub fn write(dir: &Path, results: &Results) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("report.md"), markdown(results))?;
    let json = serde_json::to_string_pretty(results)?;
    std::fs::write(dir.join("results.json"), json)?;
    Ok(())
}

#[must_use]
pub fn markdown(results: &Results) -> String {
    let Results {
        run,
        metrics,
        rows,
        downloads,
        skipped,
    } = results;
    let mut sections = vec![
        format!(
            "# Library indexer engines against Prowlarr\n\n\
             Run on {} with Mydia `{}`, Prowlarr {} and the definitions of `{}`.{}",
            run.date,
            run.mydia_commit,
            run.prowlarr_version,
            run.definitions_commit,
            if run.limited {
                " Only some of the definitions ran."
            } else {
                ""
            },
        ),
        coverage(metrics),
        fidelity(metrics),
        regressions(metrics, rows),
        latency(metrics),
        download_checks(metrics, downloads),
        errors(metrics, rows),
        left_out(skipped),
        every_query(rows),
    ];
    sections.push(String::new());
    sections.join("\n\n")
}

fn coverage(metrics: &Metrics) -> String {
    let rows = Engine::ALL.map(|engine| {
        let found = metrics.coverage.get(&engine).copied().unwrap_or_default();
        vec![
            engine.label().to_owned(),
            format!("{found} of {}", metrics.definitions),
        ]
    });
    format!(
        "## Coverage\n\nDefinitions that returned a release for at least one query.\n\n{}",
        table(&["Engine", "Definitions"], rows)
    )
}

fn fidelity(metrics: &Metrics) -> String {
    let judged = metrics.judged;
    let rows = Engine::OURS.map(|engine| {
        let agreed = metrics.fidelity.get(&engine).copied().unwrap_or_default();
        vec![
            engine.label().to_owned(),
            format!("{agreed} of {judged} ({})", percent(agreed, judged)),
        ]
    });
    format!(
        "## Fidelity\n\nDefinitions whose results matched Prowlarr's (a Jaccard similarity of at \
         least {AGREEMENT}) on every query that Prowlarr found something for.\n\n{}",
        table(&["Engine", "Agrees"], rows)
    )
}

fn regressions(metrics: &Metrics, rows: &[Row]) -> String {
    let title = "## Regressions\n\nThe built-in engine agrees with Prowlarr and the \
                 Prowlarr-based one does not.\n\n";
    let differing = rows
        .iter()
        .filter(|row| metrics.regressions.contains(&row.id))
        .filter(|row| {
            row.similarity(Engine::ProwlarrBased)
                .is_none_or(|score| score < AGREEMENT)
        })
        .filter(|row| row.similarity(Engine::Builtin).is_some());
    let table = table(
        &[
            "Definition",
            "Query",
            "Releases (Prowlarr / Built-in / Prowlarr-based)",
            "Similarity",
            "Only in Prowlarr",
            "Only in the Prowlarr-based engine",
        ],
        differing.map(|row| {
            let found = |engine| row.outcome(engine).result.as_deref().unwrap_or_default();
            let diff = diff(found(Engine::Prowlarr), found(Engine::ProwlarrBased));
            vec![
                row.id.clone(),
                row.query.to_owned(),
                Engine::ALL
                    .map(|engine| cell(row.outcome(engine)))
                    .join(" / "),
                score(row, Engine::ProwlarrBased),
                titles(&diff.only_left),
                titles(&diff.only_right),
            ]
        }),
    );
    format!("{title}{table}")
}

fn latency(metrics: &Metrics) -> String {
    let rows = metrics.latency.iter().map(|(engine, latency)| {
        vec![
            engine.label().to_owned(),
            format!("{:.1}", latency.p50_ms),
            format!("{:.1}", latency.p95_ms),
            latency.searches.to_string(),
        ]
    });
    format!(
        "## Added latency\n\nTime per search minus the time its requests took, over searches \
         where all three engines found something and the definition asks for no wait between \
         requests.\n\n{}",
        table(&["Engine", "p50 (ms)", "p95 (ms)", "Searches"], rows)
    )
}

fn download_checks(metrics: &Metrics, downloads: &[DownloadRow]) -> String {
    let rows = metrics.downloads.iter().map(|(engine, tally)| {
        vec![
            engine.label().to_owned(),
            tally.matching.to_string(),
            tally.different.to_string(),
            tally.failed.to_string(),
        ]
    });
    let mut text = format!(
        "## Downloads\n\nWhether a grab of a release that all three found led to the torrent \
         that Prowlarr's did. Does not affect the badges.\n\n{}",
        table(&["Engine", "Same", "Different", "Failed"], rows)
    );
    let mut notes = Vec::new();
    for row in downloads {
        for engine in Engine::ALL {
            let what = match (row.hash(engine), &row.prowlarr) {
                (Err(failure), _) => format!("{}: {}", failure.kind, failure.detail),
                (Ok(ours), Ok(theirs)) if ours != theirs => "another torrent".to_owned(),
                _ => continue,
            };
            notes.push(format!(
                "- {} ({}: {})",
                row.id,
                engine.label(),
                line(&what)
            ));
        }
    }
    if !notes.is_empty() {
        text = format!("{text}\n\n{}", notes.join("\n"));
    }
    text
}

fn errors(metrics: &Metrics, rows: &[Row]) -> String {
    let example = |engine: Engine, cause: &str| {
        rows.iter()
            .filter_map(|row| row.outcome(engine).result.as_ref().err())
            .find(|failure| failure.kind == cause)
            .map_or_else(String::new, |failure| failure.detail.clone())
    };
    let causes = metrics.errors.iter().flat_map(|(engine, causes)| {
        causes.iter().map(|(cause, ids)| {
            vec![
                engine.label().to_owned(),
                cause.clone(),
                ids.len().to_string(),
                ids.join(", "),
                example(*engine, cause),
            ]
        })
    });
    let head = ["Engine", "Cause", "Definitions", "Which", "The first one"];
    format!("## Errors\n\n{}", table(&head, causes))
}

fn left_out(skipped: &[Skipped]) -> String {
    let mut reasons: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for one in skipped {
        reasons.entry(&one.reason).or_default().push(&one.id);
    }
    let rows = reasons
        .into_iter()
        .map(|(reason, ids)| vec![reason.to_owned(), ids.len().to_string(), ids.join(", ")]);
    format!(
        "## Left out\n\n{}",
        table(&["Reason", "Definitions", "Which"], rows)
    )
}

fn every_query(rows: &[Row]) -> String {
    let rows = rows.iter().map(|row| {
        let mut cells = vec![row.id.clone(), row.query.to_owned()];
        cells.extend(Engine::ALL.map(|engine| cell(row.outcome(engine))));
        cells.extend(Engine::OURS.map(|engine| score(row, engine)));
        cells
    });
    format!(
        "## Every query\n\nReleases found, or the cause of a failure, and the similarity to \
         Prowlarr's results.\n\n{}",
        table(
            &[
                "Definition",
                "Query",
                "Prowlarr",
                "Built-in",
                "Prowlarr-based",
                "Similarity, built-in",
                "Similarity, Prowlarr-based",
            ],
            rows
        )
    )
}

fn cell(outcome: &Outcome) -> String {
    match &outcome.result {
        Ok(releases) => releases.len().to_string(),
        Err(failure) => failure.kind.clone(),
    }
}

fn score(row: &Row, engine: Engine) -> String {
    row.similarity(engine)
        .map_or_else(|| "n/a".to_owned(), |score| format!("{score:.2}"))
}

/// The first three.
fn titles(releases: &[Release]) -> String {
    let titles: Vec<&str> = releases
        .iter()
        .take(3)
        .map(|release| release.title.as_str())
        .collect();
    titles.join("; ")
}

fn percent(part: usize, whole: usize) -> String {
    if whole == 0 {
        return "n/a".to_owned();
    }
    #[expect(clippy::cast_precision_loss, reason = "counts of definitions")]
    let percent = part as f64 * 100.0 / whole as f64;
    format!("{percent:.1}%")
}

fn table(head: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let row = |cells: Vec<String>| format!("| {} |", cells.join(" | "));
    let mut lines = vec![
        row(head.iter().map(|&cell| cell.to_owned()).collect()),
        format!("|{}", "---|".repeat(head.len())),
    ];
    let first = lines.len();
    lines.extend(rows.into_iter().map(|cells| {
        row(cells
            .iter()
            .map(|cell| line(cell).replace('|', "\\|"))
            .collect())
    }));
    if lines.len() == first {
        return "None.".to_owned();
    }
    lines.join("\n")
}

/// On one line, as a table or list needs it.
fn line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
