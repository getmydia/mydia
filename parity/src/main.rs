//! `parity` command line.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use mydia_parity::check::{Junit, check, check_relay};
use mydia_parity::ledger::{self, load_all, sync, write_all};
use mydia_parity::relay_state::{StateConfig, compare, fetch_counts};
use mydia_parity::relay_upstream::{Options, serve_until_signal};
use mydia_parity::release_parser::{self, Exceptions};
use mydia_parity::replay::{Replay, RequestFile};
use mydia_parity::slices::SliceMap;
use mydia_parity::{BASELINE_SQL, Source, Surface, build_inventory, report, wiring};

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
    /// `user:pass` sent as `Authorization: Basic` on `basic_auth` requests.
    #[arg(long)]
    basic_auth: Option<String>,
    /// Directory of the Ed25519 keys `sign` names (`<name>.key`, 64 hex digits).
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/relay/keys"))]
    keys_dir: PathBuf,
}

/// `parity relay-upstream` arguments.
#[derive(clap::Args)]
struct RelayUpstreamArgs {
    /// Recorded responses.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/relay/upstream"))]
    dir: PathBuf,
    /// The left side's port; the right side's is the next one.
    #[arg(long)]
    port: u16,
    /// `<upstream>=<real base URL>`: record that upstream's misses; repeatable.
    #[arg(long = "record", value_parser = parse_var)]
    record: Vec<(String, String)>,
    /// Query parameter left out of file names and counts; repeatable.
    /// Defaults to `api_key` and `apikey`.
    #[arg(long = "redact-param")]
    redact: Vec<String>,
    /// Write the request counts here (JSON) on shutdown.
    #[arg(long)]
    counts_file: Option<PathBuf>,
}

/// `parity relay-state` arguments.
#[derive(clap::Args)]
struct RelayStateArgs {
    /// The Elixir relay's data directory.
    left: PathBuf,
    /// `mydia-relay`'s data directory.
    right: PathBuf,
    /// The fake upstream's URL (either port), for its request counts.
    #[arg(long)]
    upstream: Option<String>,
    /// What is compared and what is not, with reasons.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/relay/state.toml"))]
    config: PathBuf,
}

/// `parity release-parse` arguments.
#[derive(clap::Args)]
struct ReleaseParseArgs {
    /// JSON array of release-name strings.
    inputs: PathBuf,
    /// Write the normalized dump here instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

/// `parity release-diff` arguments.
#[derive(clap::Args)]
struct ReleaseDiffArgs {
    /// Elixir parser dump (parity/elixir/release-parser-dump.exs).
    #[arg(long)]
    left: PathBuf,
    /// Rust parser dump (`parity release-parse`).
    #[arg(long)]
    right: PathBuf,
    /// Documented differences, each with a reason.
    #[arg(long, default_value = concat!(env!("CARGO_MANIFEST_DIR"), "/release-parser/exceptions.toml"))]
    exceptions: PathBuf,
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
    /// Fail on stale ledgers, unproven `verified` entries, unexplained drops and
    /// unwired code (see `mydia_parity::wiring`).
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
    /// Fake upstream for the relay replay: serves recorded responses on two
    /// ports (left, right) and counts each side's requests.
    RelayUpstream(RelayUpstreamArgs),
    /// Compare two relays' tables, file trees and upstream request counts
    /// after a replay. Exits non-zero on any difference.
    RelayState(RelayStateArgs),
    /// Parse release names with the Rust parser and write the normalized dump
    /// `release-diff` compares.
    ReleaseParse(ReleaseParseArgs),
    /// Compare the Elixir and Rust release-parser dumps. Exits non-zero on any
    /// difference not listed in the exceptions file.
    ReleaseDiff(ReleaseDiffArgs),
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
        basic_auth: args.basic_auth,
        keys_dir: args.keys_dir,
    };
    let text = std::fs::read_to_string(requests)
        .with_context(|| format!("reading {}", requests.display()))?;
    let file =
        RequestFile::parse(&text).with_context(|| format!("parsing {}", requests.display()))?;
    let report = runtime()?.block_on(mydia_parity::replay::run(cfg, &file))?;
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

fn runtime() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn relay_upstream(args: RelayUpstreamArgs) -> Result<()> {
    let mut opts = Options::new(args.dir);
    opts.record = args.record.into_iter().collect();
    if !args.redact.is_empty() {
        opts.redact = args.redact;
    }
    runtime()?.block_on(serve_until_signal(
        opts,
        args.port,
        args.counts_file.as_deref(),
    ))
}

fn relay_state(out: &mut impl Write, args: &RelayStateArgs) -> Result<()> {
    let text = std::fs::read_to_string(&args.config)
        .with_context(|| format!("reading {}", args.config.display()))?;
    let cfg =
        StateConfig::parse(&text).with_context(|| format!("parsing {}", args.config.display()))?;
    let report = runtime()?.block_on(async {
        let counts = match &args.upstream {
            Some(url) => Some(fetch_counts(url).await?),
            None => None,
        };
        compare(&args.left, &args.right, &cfg, counts.as_ref()).await
    })?;
    for w in &report.warnings {
        writeln!(out, "warning: {w}")?;
    }
    for s in &report.sections {
        let verdict = if s.diff.is_some() { "MISMATCH" } else { "ok" };
        writeln!(out, "{verdict:>8}  {} ({})", s.name, s.summary)?;
        if let Some(diff) = &s.diff {
            write!(out, "{diff}")?;
        }
    }
    let differ = report.differences().len();
    if differ > 0 {
        bail!("{differ} of {} parts differ", report.sections.len());
    }
    writeln!(
        out,
        "relay-state: {} parts, all match",
        report.sections.len()
    )?;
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

/// The `JUnit` reports at `paths`, merged (worst outcome wins); `None` for none.
fn merged_junit(paths: &[PathBuf]) -> Result<Option<Junit>> {
    let mut merged: Option<Junit> = None;
    for p in paths {
        let xml = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
        let report = Junit::parse(&xml).with_context(|| format!("parsing {}", p.display()))?;
        match &mut merged {
            Some(all) => all.merge(report),
            None => merged = Some(report),
        }
    }
    Ok(merged)
}

/// `parity check`'s wiring rules over the sources under `root`.
fn wiring_problems(root: &Path, ledgers: &ledger::Ledgers) -> Result<Vec<String>> {
    let sources = wiring::load_sources(root)?;
    let allow = wiring::Allowances::load(root)?;
    wiring::check_wiring(&sources, ledgers, &allow)
}

fn release_parse(out: &mut impl Write, args: &ReleaseParseArgs) -> Result<()> {
    let text = std::fs::read_to_string(&args.inputs)
        .with_context(|| format!("reading {}", args.inputs.display()))?;
    let inputs = release_parser::parse_inputs(&text)
        .with_context(|| format!("reading release names from {}", args.inputs.display()))?;
    let dump = release_parser::dump(&inputs)?;
    match &args.out {
        Some(path) => {
            std::fs::write(path, dump).with_context(|| format!("writing {}", path.display()))?;
            writeln!(
                out,
                "release-parse: {} inputs -> {}",
                inputs.len(),
                path.display()
            )?;
        }
        None => out.write_all(dump.as_bytes())?,
    }
    Ok(())
}

fn format_side(value: Option<&serde_json::Value>) -> String {
    value.map_or_else(|| "<missing>".to_owned(), serde_json::Value::to_string)
}

fn release_diff(out: &mut impl Write, args: &ReleaseDiffArgs) -> Result<()> {
    let read = |side: &str, path: &Path| {
        std::fs::read_to_string(path)
            .with_context(|| format!("reading the {side} dump {}", path.display()))
    };
    let left = read("Elixir", &args.left)?;
    let right = read("Rust", &args.right)?;
    let exceptions_text = std::fs::read_to_string(&args.exceptions)
        .with_context(|| format!("reading {}", args.exceptions.display()))?;
    let exceptions = Exceptions::parse(&exceptions_text)
        .with_context(|| format!("parsing {}", args.exceptions.display()))?;
    let comparison = release_parser::compare(&left, &right, &exceptions)?;

    for exception in &comparison.stale {
        writeln!(
            out,
            "warning: stale exception for {:?} ({})",
            exception.input, exception.reason
        )?;
    }
    for excepted in &comparison.excepted {
        let difference = &excepted.difference;
        writeln!(
            out,
            "excepted  {}  {} (elixir {}, rust {}): {}",
            difference.input,
            difference.path,
            format_side(difference.left.as_ref()),
            format_side(difference.right.as_ref()),
            excepted.reason
        )?;
    }
    for difference in &comparison.differences {
        writeln!(
            out,
            "MISMATCH  {}  {}\n  elixir: {}\n  rust:   {}",
            difference.input,
            difference.path,
            format_side(difference.left.as_ref()),
            format_side(difference.right.as_ref())
        )?;
    }

    let mismatched = comparison.mismatched_inputs().len();
    let stale = comparison.stale.len();
    if mismatched > 0 || stale > 0 {
        bail!(
            "{mismatched} of {} inputs differ ({} differences), {stale} stale exception(s)",
            comparison.inputs,
            comparison.differences.len()
        );
    }
    let excepted_inputs = comparison
        .excepted
        .iter()
        .map(|excepted| excepted.difference.input.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    if excepted_inputs == 0 {
        writeln!(
            out,
            "release-parser-diff: {} inputs, all match",
            comparison.inputs
        )?;
    } else {
        writeln!(
            out,
            "release-parser-diff: {} inputs, all match apart from {} documented difference(s) in {excepted_inputs} input(s)",
            comparison.inputs,
            comparison.excepted.len()
        )?;
    }
    Ok(())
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
            let junit = merged_junit(&junit)?;
            let mut problems = check(&map, &inventory, &ledgers, junit.as_ref());
            problems.extend(relay_problems(&paths.root, &ledgers)?);
            problems.extend(wiring_problems(&paths.root, &ledgers)?);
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
        Command::RelayUpstream(args) => relay_upstream(args)?,
        Command::RelayState(args) => relay_state(&mut stdout, &args)?,
        Command::ReleaseParse(args) => release_parse(&mut stdout, &args)?,
        Command::ReleaseDiff(args) => release_diff(&mut stdout, &args)?,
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
