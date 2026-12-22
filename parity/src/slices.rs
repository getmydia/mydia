//! `parity/slices.toml`: which slice owns each surface.
//!
//! A surface is assigned by the first rule that matches:
//!
//! 1. `[ids]`: its exact id.
//! 2. `[dropped]`: its exact id, an owner-hint module prefix, or its context. Dropped
//!    surfaces are written to the `kernel` ledger with status `dropped` and the
//!    reason as `notes`.
//! 3. Config keys only: `[config]`, by top-level section (`config:vpn.enabled` ->
//!    `vpn`). Config keys never fall through to the rules below, so a new section
//!    has to be mapped explicitly.
//! 4. `[modules]`: the longest entry that equals the owner hint or is a prefix of it
//!    ending at a `.`. Player GraphQL surfaces have a type name as owner hint
//!    (`Movie`), so their types are listed here too. Library GraphQL surfaces skip
//!    this rule: their type names overlap the player's, and the whole Library schema
//!    is the `library_api` context.
//! 5. `[contexts]`: the surface's context. For tables the owner hint already is the
//!    context; for `Mydia.Foo.Bar` hints it is `foo`; Library GraphQL surfaces are
//!    `library_api`.
//!
//! A surface no rule matches is unassigned, and `parity sync` refuses to run.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::{Surface, SurfaceKind};

/// The feature slices, in spec §3.3 order.
pub const SLICES: [&str; 18] = [
    "accounts",
    "settings",
    "library",
    "system",
    "streaming",
    "subtitles",
    "remote_access",
    "library_api",
    "metadata",
    "collections",
    "quality",
    "indexers",
    "downloads",
    "import_lists",
    "requests",
    "vpn",
    "plugins",
    "media_servers",
];

/// The pseudo-slice for surfaces the kernel crates own, and for dropped surfaces.
pub const KERNEL: &str = "kernel";

/// Every ledger owner: the slices, then `kernel`.
pub fn owners() -> impl Iterator<Item = &'static str> {
    SLICES.iter().copied().chain(std::iter::once(KERNEL))
}

/// Parsed `parity/slices.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SliceMap {
    /// The mydia commit the inventory and every ledger are generated from.
    pub tracked_mydia_commit: String,
    /// Elixir context -> slice.
    #[serde(default)]
    pub contexts: BTreeMap<String, String>,
    /// Owner-hint module (or module prefix, or player GraphQL type) -> slice.
    #[serde(default)]
    pub modules: BTreeMap<String, String>,
    /// Exact surface id -> slice.
    #[serde(default)]
    pub ids: BTreeMap<String, String>,
    /// Top-level config section -> slice.
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    /// Context, module prefix or exact id -> reason it is not ported.
    #[serde(default)]
    pub dropped: BTreeMap<String, String>,
    #[serde(default)]
    pub integrations: IntegrationConfig,
}

/// `[integrations]` table.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationConfig {
    /// Adapter names (see [`crate::surfaces::integrations::adapter_name`]) that
    /// are helpers, not adapters.
    #[serde(default)]
    pub deny: Vec<String>,
}

/// Where a surface goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assignment {
    /// Owned by this slice (or `kernel`).
    Slice(String),
    /// Not ported, for this reason.
    Dropped(String),
}

impl SliceMap {
    /// Load and validate a `slices.toml`.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Parse and validate `slices.toml` text.
    pub fn parse(text: &str) -> Result<Self> {
        let map: Self = toml::from_str(text)?;
        map.validate()?;
        Ok(map)
    }

    fn validate(&self) -> Result<()> {
        if self.tracked_mydia_commit.trim().is_empty() {
            bail!("tracked_mydia_commit is empty");
        }
        let tables = [
            ("contexts", &self.contexts),
            ("modules", &self.modules),
            ("ids", &self.ids),
            ("config", &self.config),
        ];
        let mut bad = Vec::new();
        for (table, entries) in tables {
            for (key, slice) in entries {
                if !owners().any(|o| o == slice) {
                    bad.push(format!("[{table}] {key:?} = {slice:?}"));
                }
            }
        }
        if !bad.is_empty() {
            bail!(
                "unknown slice (expected one of {} or {KERNEL}):\n  {}",
                SLICES.join(", "),
                bad.join("\n  ")
            );
        }
        let both: Vec<&str> = self
            .ids
            .keys()
            .filter(|id| self.dropped.contains_key(*id))
            .map(String::as_str)
            .collect();
        if !both.is_empty() {
            bail!("ids both mapped and dropped: {}", both.join(", "));
        }
        let empty: Vec<&str> = self
            .dropped
            .iter()
            .filter(|(_, reason)| reason.trim().is_empty())
            .map(|(k, _)| k.as_str())
            .collect();
        if !empty.is_empty() {
            bail!("[dropped] entries without a reason: {}", empty.join(", "));
        }
        Ok(())
    }

    /// Assign `surface` by the rules in the module docs, or `None`.
    pub fn assign(&self, surface: &Surface) -> Option<Assignment> {
        if let Some(slice) = self.ids.get(&surface.id) {
            return Some(Assignment::Slice(slice.clone()));
        }
        let context = context_of(surface);
        let dropped = self.dropped.get(&surface.id).or_else(|| {
            longest_prefix(&self.dropped, &surface.owner_hint)
                .or_else(|| context.as_deref().and_then(|c| self.dropped.get(c)))
        });
        if let Some(reason) = dropped {
            return Some(Assignment::Dropped(reason.clone()));
        }
        let slice = match surface.kind {
            SurfaceKind::Config => {
                let key = surface.id.strip_prefix("config:")?;
                let section = key.split('.').next()?;
                self.config.get(section)
            }
            SurfaceKind::LibGql => context.as_deref().and_then(|c| self.contexts.get(c)),
            _ => longest_prefix(&self.modules, &surface.owner_hint)
                .or_else(|| context.as_deref().and_then(|c| self.contexts.get(c))),
        };
        slice.map(|s| Assignment::Slice(s.clone()))
    }
}

/// The value of the longest key that equals `hint` or prefixes it at a `.`.
fn longest_prefix<'a>(table: &'a BTreeMap<String, String>, hint: &str) -> Option<&'a String> {
    if hint.is_empty() {
        return None;
    }
    table
        .iter()
        .filter(|(key, _)| {
            hint == key.as_str()
                || hint
                    .strip_prefix(key.as_str())
                    .is_some_and(|rest| rest.starts_with('.'))
        })
        .max_by_key(|(key, _)| key.len())
        .map(|(_, v)| v)
}

/// The Elixir context a surface belongs to, when it can be told from the surface.
pub fn context_of(surface: &Surface) -> Option<String> {
    match surface.kind {
        SurfaceKind::LibGql => Some("library_api".to_owned()),
        SurfaceKind::Table => Some(surface.owner_hint.clone()).filter(|h| !h.is_empty()),
        _ => {
            let rest = surface.owner_hint.strip_prefix("Mydia.")?;
            let name = rest.split('.').next()?;
            Some(snake_case(name))
        }
    }
}

/// `MediaServer` -> `media_server`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}
