//! `PARITY.toml` ledgers and `parity sync`.
//!
//! Each slice's ledger lives at `crates/features/<slice>/PARITY.toml`; the
//! kernel's at `crates/kernel/PARITY.toml`. The format is spec §7.2.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::Surface;
use crate::slices::{Assignment, KERNEL, SliceMap, owners};

/// Progress of one surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Todo,
    Wip,
    /// The code exists.
    Ported,
    /// At least one named test passes that shows parity.
    Verified,
    /// Not ported; `notes` gives the reason.
    Dropped,
}

impl Status {
    pub const ALL: [Self; 5] = [
        Self::Todo,
        Self::Wip,
        Self::Ported,
        Self::Verified,
        Self::Dropped,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Wip => "wip",
            Self::Ported => "ported",
            Self::Verified => "verified",
            Self::Dropped => "dropped",
        }
    }
}

/// One `[[entry]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub status: Status,
    /// `"<junit classname>::<junit testcase name>"`, as nextest writes them.
    #[serde(default)]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub notes: String,
    /// Why a `verified` entry's `SIMPLIFIED` gap cannot be observed by users
    /// (root `AGENTS.md`, "Simplified code"); empty otherwise.
    #[serde(default)]
    pub unobservable: String,
}

impl Entry {
    fn todo(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            status: Status::Todo,
            evidence: Vec::new(),
            notes: String::new(),
            unobservable: String::new(),
        }
    }
}

/// One `PARITY.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ledger {
    pub tracked_mydia_commit: String,
    /// Sorted by id.
    pub entries: Vec<Entry>,
}

/// Every ledger, by owner (slice name or `kernel`).
pub type Ledgers = BTreeMap<String, Ledger>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLedger {
    meta: Meta,
    #[serde(default)]
    entry: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Meta {
    tracked_mydia_commit: String,
}

impl Ledger {
    pub fn parse(text: &str) -> Result<Self> {
        let raw: RawLedger = toml::from_str(text)?;
        Ok(Self {
            tracked_mydia_commit: raw.meta.tracked_mydia_commit,
            entries: raw.entry,
        })
    }

    /// The canonical text: `evidence` and `notes` are written only when non-empty.
    pub fn render(&self) -> String {
        let mut out = String::from(
            "# Parity ledger (spec §7.2). `parity sync` adds and removes entries;\n\
             # edit status, evidence and notes by hand.\n\n",
        );
        let _ = writeln!(out, "[meta]");
        let _ = writeln!(
            out,
            "tracked_mydia_commit = {}",
            quote(&self.tracked_mydia_commit)
        );
        for e in &self.entries {
            let _ = writeln!(out, "\n[[entry]]");
            let _ = writeln!(out, "id = {}", quote(&e.id));
            let _ = writeln!(out, "status = {}", quote(e.status.as_str()));
            if !e.evidence.is_empty() {
                let items: Vec<String> = e.evidence.iter().map(|s| quote(s)).collect();
                let _ = writeln!(out, "evidence = [{}]", items.join(", "));
            }
            if !e.notes.is_empty() {
                let _ = writeln!(out, "notes = {}", quote(&e.notes));
            }
            if !e.unobservable.is_empty() {
                let _ = writeln!(out, "unobservable = {}", quote(&e.unobservable));
            }
        }
        out
    }
}

fn quote(s: &str) -> String {
    toml::Value::String(s.to_owned()).to_string()
}

/// The owner of the metadata relay's ledger. The relay is not in mydia's
/// inventory, so `parity sync` never touches `crates/relay/PARITY.toml`; `check`
/// validates it against `parity/relay/routes.txt` and `parity/relay/COMMIT`.
pub const RELAY: &str = "relay";

/// Where `owner`'s ledger lives below the mydia-rs root.
pub fn ledger_path(root: &Path, owner: &str) -> PathBuf {
    if owner == RELAY {
        root.join("crates/relay/PARITY.toml")
    } else if owner == KERNEL {
        root.join("crates/kernel/PARITY.toml")
    } else {
        root.join("crates/features").join(owner).join("PARITY.toml")
    }
}

/// Every ledger that exists on disk.
pub fn load_all(root: &Path) -> Result<Ledgers> {
    let mut out = Ledgers::new();
    for owner in owners().chain([RELAY]) {
        let path = ledger_path(root, owner);
        if !path.exists() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let ledger = Ledger::parse(&text).with_context(|| format!("parsing {}", path.display()))?;
        out.insert(owner.to_owned(), ledger);
    }
    Ok(out)
}

/// Write every ledger, creating directories as needed.
pub fn write_all(root: &Path, ledgers: &Ledgers) -> Result<()> {
    for (owner, ledger) in ledgers {
        let path = ledger_path(root, owner);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        std::fs::write(&path, ledger.render())
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(())
}

/// The ledgers `parity sync` writes: every inventory surface in its slice's
/// ledger, sorted by id. Entries already in `existing` (in any ledger) keep their
/// status, evidence and notes; new ones are `todo`; ids not in the inventory are
/// gone. Surfaces matched by `[dropped]` are `dropped` in the kernel ledger with
/// the configured reason. Fails listing every surface no rule assigns, and every
/// `[ids]` key that names no surface.
pub fn sync(map: &SliceMap, inventory: &[Surface], existing: &Ledgers) -> Result<Ledgers> {
    let stale_ids: Vec<&str> = map
        .ids
        .keys()
        .filter(|id| !inventory.iter().any(|s| &s.id == *id))
        .map(String::as_str)
        .collect();
    if !stale_ids.is_empty() {
        bail!(
            "[ids] keys name no inventory surface:\n  {}",
            stale_ids.join("\n  ")
        );
    }

    let previous: HashMap<&str, &Entry> = existing
        .iter()
        .filter(|(owner, _)| *owner != RELAY)
        .flat_map(|(_, l)| &l.entries)
        .map(|e| (e.id.as_str(), e))
        .collect();

    let mut out: Ledgers = owners()
        .map(|o| {
            (
                o.to_owned(),
                Ledger {
                    tracked_mydia_commit: map.tracked_mydia_commit.clone(),
                    entries: Vec::new(),
                },
            )
        })
        .collect();
    let mut unassigned = Vec::new();
    for surface in inventory {
        let (owner, entry) = match map.assign(surface) {
            None => {
                unassigned.push(format!(
                    "{} (owner hint {:?}, {})",
                    surface.id, surface.owner_hint, surface.source
                ));
                continue;
            }
            Some(Assignment::Dropped(reason)) => (
                KERNEL.to_owned(),
                Entry {
                    id: surface.id.clone(),
                    status: Status::Dropped,
                    evidence: Vec::new(),
                    notes: reason,
                    unobservable: String::new(),
                },
            ),
            Some(Assignment::Slice(slice)) => {
                let entry = previous
                    .get(surface.id.as_str())
                    .map_or_else(|| Entry::todo(&surface.id), |e| (*e).clone());
                (slice, entry)
            }
        };
        if let Some(ledger) = out.get_mut(&owner) {
            ledger.entries.push(entry);
        }
    }
    if !unassigned.is_empty() {
        bail!(
            "{} surfaces are not assigned to a slice; map them in parity/slices.toml:\n  {}",
            unassigned.len(),
            unassigned.join("\n  ")
        );
    }
    for ledger in out.values_mut() {
        ledger.entries.sort_by(|a, b| a.id.cmp(&b.id));
    }
    Ok(out)
}
