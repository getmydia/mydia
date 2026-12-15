//! Helpers shared by the ledger and check tests.

#![allow(dead_code, reason = "each test binary uses a different subset")]
#![allow(clippy::unwrap_used, reason = "test code")]

use mydia_parity::ledger::{Ledgers, sync};
use mydia_parity::slices::SliceMap;
use mydia_parity::{Surface, SurfaceKind};

/// A slice map covering the fixtures below, tracking commit `abc1234`.
pub const SLICES_TOML: &str = r#"
tracked_mydia_commit = "abc1234"

[contexts]
indexers = "indexers"
accounts = "accounts"
perf = "kernel"

[modules]
"MydiaWeb.Api.IndexerController" = "indexers"

[ids]
"table:schema_migrations" = "kernel"

[dropped]
perf = "Developer-only diagnostics."

[integrations]
deny = []
"#;

pub fn map() -> SliceMap {
    SliceMap::parse(SLICES_TOML).unwrap()
}

pub fn surface(id: &str, kind: SurfaceKind, hint: &str) -> Surface {
    Surface {
        id: id.to_owned(),
        kind,
        source: "fixture:1".to_owned(),
        owner_hint: hint.to_owned(),
    }
}

pub fn inventory() -> Vec<Surface> {
    vec![
        surface(
            "route:GET /api/v1/indexers",
            SurfaceKind::Route,
            "MydiaWeb.Api.IndexerController",
        ),
        surface("table:indexer_configs", SurfaceKind::Table, "indexers"),
        surface("table:perf_rollups", SurfaceKind::Table, "perf"),
        surface("table:schema_migrations", SurfaceKind::Table, ""),
        surface("table:users", SurfaceKind::Table, "accounts"),
    ]
}

/// What `parity sync` produces for [`inventory`] from no ledgers at all.
pub fn fresh() -> Ledgers {
    sync(&map(), &inventory(), &Ledgers::new()).unwrap()
}
