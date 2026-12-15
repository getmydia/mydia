//! Inventory of every Elixir mydia surface the Rust port has to match.
//!
//! `parity inventory` reads a pinned mydia commit through git and writes
//! `parity/inventory.json`: one [`Surface`] per GraphQL field, route, page,
//! table, job, cron entry, config key and integration adapter.

pub mod source;
pub mod surfaces;

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub use source::Source;
pub use surfaces::{SourceFile, Surface, SurfaceKind};

use surfaces::{config, graphql, integrations, jobs, router, tables};

/// Where the baseline SQLite schema lives, relative to the mydia-rs root.
pub const BASELINE_SQL: &str = "crates/kernel/db/baseline/sqlite.sql";

/// The part of `parity/slices.toml` this crate reads. Unknown keys are ignored so
/// the slice mapping can live in the same file.
#[derive(Debug, Default, Deserialize)]
pub struct Slices {
    #[serde(default)]
    pub integrations: IntegrationConfig,
}

/// `[integrations]` table.
#[derive(Debug, Default, Deserialize)]
pub struct IntegrationConfig {
    /// File stems in the adapter directories that are not adapters.
    #[serde(default)]
    pub deny: Vec<String>,
}

impl Slices {
    /// Load and parse a `slices.toml`.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// Build the full inventory, sorted by ID. `baseline_sql` is the text of
/// [`BASELINE_SQL`].
pub fn build_inventory(
    source: &Source,
    baseline_sql: &str,
    deny: &[String],
) -> Result<Vec<Surface>> {
    let mut all = Vec::new();

    all.extend(graphql::extract(
        SurfaceKind::Gql,
        "priv/graphql/schema.graphql",
        &source.read("priv/graphql/schema.graphql")?,
    )?);
    all.extend(graphql::extract(
        SurfaceKind::LibGql,
        "priv/graphql/library.graphql",
        &source.read("priv/graphql/library.graphql")?,
    )?);

    let router_path = "lib/mydia_web/router.ex";
    all.extend(router::extract(router_path, &source.read(router_path)?));

    let schema_files = source.grep_files("schema \"", "lib/mydia")?;
    all.extend(tables::extract(BASELINE_SQL, baseline_sql, &schema_files));

    all.extend(jobs::extract_workers(
        &source.grep_files("use Oban.Worker", "lib")?,
    ));
    all.extend(jobs::extract_cron(
        "config/config.exs",
        &source.read("config/config.exs")?,
    )?);

    let schema_ex = SourceFile {
        path: "lib/mydia/config/schema.ex".to_owned(),
        text: source.read("lib/mydia/config/schema.ex")?,
    };
    let modules = source.read_all("lib/mydia/config/schema", false)?;
    all.extend(config::extract(&schema_ex, &modules));

    for (area, dir) in integrations::AREAS {
        let files = source.read_all(dir, false)?;
        all.extend(integrations::extract(area, dir, &files, deny));
    }

    finish(all)
}

/// Sort by ID and refuse duplicate IDs, which would make the inventory ambiguous.
pub fn finish(all: Vec<Surface>) -> Result<Vec<Surface>> {
    let mut by_id: BTreeMap<String, Vec<Surface>> = BTreeMap::new();
    for surface in all {
        by_id.entry(surface.id.clone()).or_default().push(surface);
    }
    let dupes: Vec<String> = by_id
        .iter()
        .filter(|(_, v)| v.len() > 1)
        .map(|(id, v)| {
            let at: Vec<&str> = v.iter().map(|s| s.source.as_str()).collect();
            format!("{id} ({})", at.join(", "))
        })
        .collect();
    if !dupes.is_empty() {
        bail!("duplicate surface ids:\n  {}", dupes.join("\n  "));
    }
    Ok(by_id.into_values().flatten().collect())
}
