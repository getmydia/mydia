//! Inventory of every Elixir mydia surface the Rust port has to match.
//!
//! `parity inventory` reads a pinned mydia commit through git and writes
//! `parity/inventory.json`: one [`Surface`] per GraphQL field, route, page,
//! table, job, cron entry, config key, integration adapter and tracked shared
//! module. `parity sync`
//! assigns each surface to a slice ([`slices`]) and writes the `PARITY.toml`
//! ledgers ([`ledger`]); `parity check` ([`check`]) is the CI gate over them and
//! `parity report` ([`report`]) summarizes them.
//!
//! `parity replay` ([`replay`]) diffs two running servers; for the metadata
//! relay, `parity relay-upstream` ([`relay_upstream`]) is the fake upstream
//! both relays use and `parity relay-state` ([`relay_state`]) compares what
//! they stored.

pub mod check;
pub mod keys;
pub mod ledger;
pub mod relay_state;
pub mod relay_upstream;
pub mod release_parser;
pub mod replay;
pub mod report;
pub mod slices;
pub mod source;
pub mod surfaces;
pub mod wiring;

use std::collections::BTreeMap;

use anyhow::{Result, bail};

pub use source::Source;
pub use surfaces::{SourceFile, Surface, SurfaceKind};

use surfaces::{config, graphql, integrations, jobs, modules, router, tables};

/// Where the baseline SQLite schema lives, relative to the mydia-rs root.
pub const BASELINE_SQL: &str = "crates/kernel/db/baseline/sqlite.sql";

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
    let config_modules = source.read_all("lib/mydia/config/schema", false)?;
    all.extend(config::extract(&schema_ex, &config_modules));

    let areas = integrations::AREAS
        .iter()
        .map(|(area, dir)| Ok((*area, *dir, source.read_all(dir, true)?)))
        .collect::<Result<Vec<_>>>()?;
    all.extend(integrations::extract_all(&areas, deny)?);

    let tracked_modules = modules::TRACKED
        .iter()
        .map(|path| {
            Ok(SourceFile {
                path: (*path).to_owned(),
                text: source.read(path)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    all.extend(modules::extract(&tracked_modules)?);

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
