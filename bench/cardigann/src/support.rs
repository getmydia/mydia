//! Writes what the badges on the Indexers page are drawn from.

use std::path::Path;

use mydia_indexers::cardigann::support::EngineSupport;

use crate::metrics::Metrics;
use crate::report::RunInfo;

/// Fewer definitions with results from Prowlarr than this mean that something
/// was wrong with the run, not with the trackers.
pub const MIN_ANSWERED: usize = 30;

#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("a run with --only or --limit says nothing about the definitions it left out")]
    Limited,
    #[error(
        "Prowlarr returned results for only {answered} definitions, and {MIN_ANSWERED} are needed"
    )]
    TooFewFromProwlarr { answered: usize },
    #[error("could not write the file: {0}")]
    Io(#[from] std::io::Error),
}

/// Replaces the file at `path`, whole or not at all.
pub fn write_support(path: &Path, run: &RunInfo, metrics: &Metrics) -> Result<(), Refusal> {
    if run.limited {
        return Err(Refusal::Limited);
    }
    if metrics.judged < MIN_ANSWERED {
        return Err(Refusal::TooFewFromProwlarr {
            answered: metrics.judged,
        });
    }
    let support = EngineSupport {
        verified_on: Some(run.date),
        prowlarr_version: run.prowlarr_version.clone(),
        definitions_commit: run.definitions_commit.clone(),
        verified: metrics.verified.clone(),
    };
    let mut text = serde_json::to_string_pretty(&support).map_err(std::io::Error::from)?;
    text.push('\n');
    let partial = path.with_extension("json.partial");
    std::fs::write(&partial, text)?;
    std::fs::rename(&partial, path)?;
    Ok(())
}
