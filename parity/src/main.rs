//! `parity` command line.

use std::io::Write;
use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use mydia_parity::{BASELINE_SQL, Slices, Source, build_inventory};

#[derive(Parser)]
#[command(name = "parity", about = "Parity tracking for the mydia Rust port")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Extract every Elixir surface into `parity/inventory.json`.
    Inventory {
        /// Path to the mydia git repository (read through `git show`, never modified).
        #[arg(long)]
        mydia: PathBuf,
        /// Commit to read. Required until `parity/slices.toml` carries `tracked_mydia_commit`.
        #[arg(long)]
        commit: String,
        /// Integration denylist and slice mapping.
        #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/slices.toml"))]
        slices: PathBuf,
        /// Baseline SQLite schema.
        #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../", "crates/kernel/db/baseline/sqlite.sql"))]
        baseline: PathBuf,
        /// Output file.
        #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/inventory.json"))]
        out: PathBuf,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Inventory {
            mydia,
            commit,
            slices,
            baseline,
            out,
        } => {
            let source = Source::open(&mydia, &commit)?;
            let slices = Slices::load(&slices)?;
            let sql = std::fs::read_to_string(&baseline)
                .with_context(|| format!("reading {BASELINE_SQL} at {}", baseline.display()))?;
            let inventory = build_inventory(&source, &sql, &slices.integrations.deny)?;
            let mut json = serde_json::to_string_pretty(&inventory)?;
            json.push('\n');
            std::fs::write(&out, json).with_context(|| format!("writing {}", out.display()))?;

            let mut counts = std::collections::BTreeMap::new();
            for s in &inventory {
                *counts.entry(format!("{:?}", s.kind)).or_insert(0usize) += 1;
            }
            let mut stdout = std::io::stdout().lock();
            writeln!(
                stdout,
                "{} surfaces at {} -> {}",
                inventory.len(),
                source.commit(),
                out.display()
            )?;
            for (kind, n) in counts {
                writeln!(stdout, "  {kind}: {n}")?;
            }
        }
    }
    Ok(())
}
