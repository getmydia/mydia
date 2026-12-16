//! `parity check`: the CI gate over the ledgers.

use std::collections::HashMap;

use anyhow::{Context, Result};

use crate::Surface;
use crate::ledger::{Entry, Ledger, Ledgers, RELAY, Status, sync};
use crate::slices::SliceMap;

/// What happened to one test in a `JUnit` report. Ordered so the worst wins when a
/// test appears more than once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Outcome {
    Passed,
    Skipped,
    Errored,
    Failed,
}

/// The test cases of `JUnit` reports (nextest or Playwright), keyed `"<classname>::<name>"`.
///
/// nextest writes one `<testcase name="…" classname="<binary id>">` per test that
/// ran, with a `<failure>` or `<error>` child when it did not pass. Ignored and
/// filtered-out tests are not written at all, so an ignored evidence test shows up
/// as missing. `<skipped>` is honoured for reports from other writers.
#[derive(Debug, Default)]
pub struct Junit {
    cases: HashMap<String, Outcome>,
}

impl Junit {
    pub fn parse(xml: &str) -> Result<Self> {
        let doc = roxmltree::Document::parse(xml).context("parsing JUnit XML")?;
        let mut cases: HashMap<String, Outcome> = HashMap::new();
        for case in doc.descendants().filter(|n| n.has_tag_name("testcase")) {
            let class = case.attribute("classname").unwrap_or_default();
            let name = case.attribute("name").unwrap_or_default();
            let outcome = case
                .children()
                .filter_map(|c| match c.tag_name().name() {
                    "failure" => Some(Outcome::Failed),
                    "error" => Some(Outcome::Errored),
                    "skipped" => Some(Outcome::Skipped),
                    _ => None,
                })
                .max()
                .unwrap_or(Outcome::Passed);
            let slot = cases
                .entry(format!("{class}::{name}"))
                .or_insert(Outcome::Passed);
            *slot = (*slot).max(outcome);
        }
        Ok(Self { cases })
    }

    /// Adds the cases of `other`, keeping the worst outcome of a test in both.
    pub fn merge(&mut self, other: Self) {
        for (case, outcome) in other.cases {
            let slot = self.cases.entry(case).or_insert(Outcome::Passed);
            *slot = (*slot).max(outcome);
        }
    }

    pub fn outcome(&self, evidence: &str) -> Option<Outcome> {
        self.cases.get(evidence).copied()
    }

    pub fn len(&self) -> usize {
        self.cases.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cases.is_empty()
    }
}

/// Every problem with `ledgers`, empty when they pass:
///
/// - a ledger differs from what `parity sync` would write (missing, extra or moved
///   entries, a dropped reason out of date, a missing ledger) or tracks a different
///   mydia commit than `slices.toml`;
/// - a `verified` entry names no evidence;
/// - with `junit`, a `verified` entry's evidence test is absent from the report, or
///   failed, errored or was skipped;
/// - a `dropped` entry has no reason in `notes`.
pub fn check(
    map: &SliceMap,
    inventory: &[Surface],
    ledgers: &Ledgers,
    junit: Option<&Junit>,
) -> Vec<String> {
    let mut problems = Vec::new();

    match sync(map, inventory, ledgers) {
        Err(e) => problems.push(format!("{e:#}")),
        Ok(expected) => {
            for (owner, want) in &expected {
                let Some(have) = ledgers.get(owner) else {
                    problems.push(format!("{owner}: ledger is missing; run `parity sync`"));
                    continue;
                };
                if have.tracked_mydia_commit != want.tracked_mydia_commit {
                    problems.push(format!(
                        "{owner}: ledger tracks mydia {} but slices.toml tracks {}; run `parity sync`",
                        have.tracked_mydia_commit, want.tracked_mydia_commit
                    ));
                }
                if have.entries != want.entries {
                    problems.push(format!(
                        "{owner}: ledger is stale ({}); run `parity sync`",
                        describe_diff(&have.entries, &want.entries)
                    ));
                }
            }
            for owner in ledgers
                .keys()
                .filter(|o| *o != RELAY && !expected.contains_key(*o))
            {
                problems.push(format!("{owner}: ledger for an unknown slice"));
            }
        }
    }

    for (owner, ledger) in ledgers {
        for e in &ledger.entries {
            match e.status {
                Status::Verified => {
                    if e.evidence.iter().all(|t| t.trim().is_empty()) {
                        problems.push(format!(
                            "{owner}: {} is verified but has no evidence test",
                            e.id
                        ));
                    }
                    let Some(junit) = junit else { continue };
                    for test in e.evidence.iter().filter(|t| !t.trim().is_empty()) {
                        let why = match junit.outcome(test) {
                            Some(Outcome::Passed) => continue,
                            None => "is not in the JUnit report (missing, ignored or filtered out)",
                            Some(Outcome::Failed) => "failed",
                            Some(Outcome::Errored) => "errored",
                            Some(Outcome::Skipped) => "was skipped",
                        };
                        problems.push(format!("{owner}: {} evidence `{test}` {why}", e.id));
                    }
                }
                Status::Dropped if e.notes.trim().is_empty() => {
                    problems.push(format!(
                        "{owner}: {} is dropped without a reason in notes",
                        e.id
                    ));
                }
                _ => {}
            }
        }
    }
    problems
}

fn describe_diff(have: &[Entry], want: &[Entry]) -> String {
    let have_ids: HashMap<&str, &Entry> = have.iter().map(|e| (e.id.as_str(), e)).collect();
    let want_ids: HashMap<&str, &Entry> = want.iter().map(|e| (e.id.as_str(), e)).collect();
    let missing: Vec<&str> = want
        .iter()
        .map(|e| e.id.as_str())
        .filter(|id| !have_ids.contains_key(id))
        .collect();
    let extra: Vec<&str> = have
        .iter()
        .map(|e| e.id.as_str())
        .filter(|id| !want_ids.contains_key(id))
        .collect();
    let changed = want
        .iter()
        .filter(|e| have_ids.get(e.id.as_str()).is_some_and(|h| *h != *e))
        .count();
    let mut parts = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("missing {}", sample(&missing)));
    }
    if !extra.is_empty() {
        parts.push(format!(
            "not in the inventory or owned elsewhere {}",
            sample(&extra)
        ));
    }
    if changed > 0 {
        parts.push(format!("{changed} entries differ"));
    }
    if parts.is_empty() {
        parts.push("entries out of order".to_owned());
    }
    parts.join("; ")
}

fn sample(ids: &[&str]) -> String {
    const SHOWN: usize = 5;
    let head = ids[..ids.len().min(SHOWN)].join(", ");
    if ids.len() > SHOWN {
        format!("{} ids: {head}, …", ids.len())
    } else {
        format!("[{head}]")
    }
}

/// Problems with the relay ledger (`crates/relay/PARITY.toml`) beyond what
/// [`check`] already applies to every ledger (evidence, dropped reasons):
///
/// - it tracks a commit other than the one in `parity/relay/COMMIT` (`pin`);
/// - a `route:<METHOD> <path>` entry is missing for a line of
///   `parity/relay/routes.txt` (`routes`, the Elixir relay's routes) or of
///   `parity/relay/routes-rust-only.txt` (`rust_only`, the routes only the
///   Rust relay has, such as the dashboards' POST actions), or names a route
///   in neither.
///
/// Entries other than `route:` ones (`job:<name>`) are free-form.
pub fn check_relay(ledger: &Ledger, routes: &str, rust_only: &str, pin: &str) -> Vec<String> {
    let mut problems = Vec::new();
    if ledger.tracked_mydia_commit != pin.trim() {
        problems.push(format!(
            "{RELAY}: ledger tracks mydia {} but parity/relay/COMMIT pins {}",
            ledger.tracked_mydia_commit,
            pin.trim()
        ));
    }
    let wanted: Vec<&str> = routes
        .lines()
        .chain(rust_only.lines())
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    for route in &wanted {
        let id = format!("route:{route}");
        if !ledger.entries.iter().any(|e| e.id == id) {
            problems.push(format!("{RELAY}: no entry for route `{route}` ({id})"));
        }
    }
    for e in &ledger.entries {
        if let Some(route) = e.id.strip_prefix("route:")
            && !wanted.contains(&route)
        {
            problems.push(format!(
                "{RELAY}: {} is not in parity/relay/routes.txt or routes-rust-only.txt",
                e.id
            ));
        }
    }
    problems
}
