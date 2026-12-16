//! `parity` command line.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use mydia_parity::check::{Junit, check, check_relay};
use mydia_parity::ledger::{self, load_all, sync, write_all};
use mydia_parity::replay::{Replay, RequestFile};
use mydia_parity::slices::SliceMap;
use mydia_parity::{BASELINE_SQL, Source, Surface, build_inventory, report};

const SLICES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/slices.toml");
const INVENTORY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/inventory.json");
const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/..");

#[derive(Parser)]
#[command(name = "parity", about = "Parity tracking for the mydia Rust port")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Inputs shared by `sync`, `check` and `report`.
#[derive(clap::Args)]
struct Paths {
    /// Slice map.
    #[arg(long, default_value = SLICES)]
    slices: PathBuf,
    /// Inventory written by `parity inventory`.
    #[arg(long, default_value = INVENTORY)]
    inventory: PathBuf,
    /// mydia-rs root holding `crates/` and `docs/`.
    #[arg(long, default_value = ROOT)]
    root: PathBuf,
}

/// `parity replay` arguments.
#[derive(clap::Args)]
struct ReplayArgs {
    /// Reference server base URL (Elixir mydia), e.g. `http://127.0.0.1:4101`.
    #[arg(long)]
    left: String,
    /// Server under test base URL (mydia-rs).
    #[arg(long)]
    right: String,
    /// Request file.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/replay/v1.toml"))]
    requests: PathBuf,
    /// Directory GraphQL `document` paths are relative to (the repository root).
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/.."))]
    documents_root: PathBuf,
    /// Environment variable holding the API key sent as `x-api-key`.
    #[arg(long, default_value = "MYDIA_REPLAY_API_KEY")]
    api_key_env: String,
    /// `name=value` for `{name}` placeholders; repeatable.
    #[arg(long = "var", value_parser = parse_var)]
    vars: Vec<(String, String)>,
}

#[derive(Subcommand)]
enum Command {
    /// Extract every Elixir surface into `parity/inventory.json`.
    Inventory {
        /// Path to the mydia git repository (read through `git show`, never modified).
        #[arg(long)]
        mydia: PathBuf,
        /// Commit to read. Defaults to `tracked_mydia_commit` in the slice map.
        #[arg(long)]
        commit: Option<String>,
        /// Integration denylist and slice mapping.
        #[arg(long, default_value = SLICES)]
        slices: PathBuf,
        /// Baseline SQLite schema.
        #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/../", "crates/kernel/db/baseline/sqlite.sql"))]
        baseline: PathBuf,
        /// Output file.
        #[arg(long, default_value = INVENTORY)]
        out: PathBuf,
    },
    /// Assign every surface to a slice and update each `PARITY.toml`.
    Sync {
        #[command(flatten)]
        paths: Paths,
    },
    /// Fail on stale ledgers, unproven `verified` entries and unexplained drops.
    Check {
        #[command(flatten)]
        paths: Paths,
        /// `JUnit` report (nextest, Playwright); repeatable. When given, every evidence
        /// test must have passed in the merged reports.
        #[arg(long)]
        junit: Vec<PathBuf>,
    },
    /// Send the same requests to two servers and diff status and normalized JSON.
    /// Exits non-zero on any mismatch.
    Replay(ReplayArgs),
    /// Write the per-slice and per-kind summary to `docs/plan/parity.md`.
    Report {
        /// mydia-rs root holding `crates/` and `docs/`.
        #[arg(long, default_value = ROOT)]
        root: PathBuf,
    },
}

fn parse_var(s: &str) -> Result<(String, String), String> {
    s.split_once('=')
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .ok_or_else(|| format!("expected name=value, got {s:?}"))
}

fn replay(out: &mut impl Write, args: ReplayArgs) -> Result<()> {
    let requests = &args.requests;
    let cfg = &Replay {
        left: args.left,
        right: args.right,
        api_key: std::env::var(&args.api_key_env)
            .ok()
            .filter(|k| !k.is_empty()),
        vars: args.vars.into_iter().collect(),
        documents_root: args.documents_root,
    };
    let text = std::fs::read_to_string(requests)
        .with_context(|| format!("reading {}", requests.display()))?;
    let file =
        RequestFile::parse(&text).with_context(|| format!("parsing {}", requests.display()))?;
    let report = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(mydia_parity::replay::run(cfg, &file))?;
    for w in &report.warnings {
        writeln!(out, "warning: {w}")?;
    }
    let outcomes = report.outcomes;
    let mut failed = 0;
    for o in &outcomes {
        let verdict = if o.matched() { "ok" } else { "MISMATCH" };
        writeln!(
            out,
            "{verdict:>8}  {} {} [{}] (left {}, right {})",
            o.method, o.path, o.name, o.left.status, o.right.status
        )?;
        if let Some(diff) = &o.diff {
            failed += 1;
            write!(out, "{diff}")?;
        }
    }
    if failed > 0 {
        bail!("{failed} of {} requests differ", outcomes.len());
    }
    writeln!(out, "replay: {} requests, all match", outcomes.len())?;
    Ok(())
}

/// The relay ledger's checks that need `parity/relay/{routes.txt,
/// routes-rust-only.txt,COMMIT}`.
fn relay_problems(root: &Path, ledgers: &ledger::Ledgers) -> Result<Vec<String>> {
    let Some(relay) = ledgers.get(ledger::RELAY) else {
        return Ok(vec![
            "relay: ledger is missing (crates/relay/PARITY.toml)".to_owned(),
        ]);
    };
    let read = |name: &str| {
        let path = root.join("parity/relay").join(name);
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
    };
    Ok(check_relay(
        relay,
        &read("routes.txt")?,
        &read("routes-rust-only.txt")?,
        &read("COMMIT")?,
    ))
}

fn read_inventory(path: &Path) -> Result<Vec<Surface>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

fn main() -> Result<()> {
    let mut stdout = std::io::stdout().lock();
    match Cli::parse().command {
        Command::Inventory {
            mydia,
            commit,
            slices,
            baseline,
            out,
        } => {
            let slices = SliceMap::load(&slices)?;
            let commit = commit.unwrap_or_else(|| slices.tracked_mydia_commit.clone());
            let source = Source::open(&mydia, &commit)?;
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
        Command::Sync { paths } => {
            let map = SliceMap::load(&paths.slices)?;
            let inventory = read_inventory(&paths.inventory)?;
            let existing = load_all(&paths.root)?;
            let ledgers = sync(&map, &inventory, &existing)?;
            write_all(&paths.root, &ledgers)?;
            for (owner, l) in &ledgers {
                writeln!(
                    stdout,
                    "{:>5}  {}",
                    l.entries.len(),
                    ledger::ledger_path(Path::new(""), owner).display()
                )?;
            }
        }
        Command::Check { paths, junit } => {
            let map = SliceMap::load(&paths.slices)?;
            let inventory = read_inventory(&paths.inventory)?;
            let ledgers = load_all(&paths.root)?;
            let mut merged: Option<Junit> = None;
            for p in &junit {
                let xml = std::fs::read_to_string(p)
                    .with_context(|| format!("reading {}", p.display()))?;
                let report =
                    Junit::parse(&xml).with_context(|| format!("parsing {}", p.display()))?;
                match &mut merged {
                    Some(all) => all.merge(report),
                    None => merged = Some(report),
                }
            }
            let junit = merged;
            let mut problems = check(&map, &inventory, &ledgers, junit.as_ref());
            problems.extend(relay_problems(&paths.root, &ledgers)?);
            if !problems.is_empty() {
                bail!(
                    "parity check found {} problems:\n  {}",
                    problems.len(),
                    problems.join("\n  ")
                );
            }
            let entries: usize = ledgers.values().map(|l| l.entries.len()).sum();
            writeln!(
                stdout,
                "parity check: {} ledgers, {entries} entries, ok{}",
                ledgers.len(),
                if junit.is_some() {
                    " (evidence checked against JUnit)"
                } else {
                    ""
                }
            )?;
        }
        Command::Replay(args) => replay(&mut stdout, args)?,
        Command::Report { root } => {
            let ledgers = load_all(&root)?;
            let out = root.join("docs/plan/parity.md");
            if let Some(dir) = out.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&out, report::render(&ledgers))
                .with_context(|| format!("writing {}", out.display()))?;
            writeln!(stdout, "wrote {}", out.display())?;
        }
    }
    Ok(())
}
