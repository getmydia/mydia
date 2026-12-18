//! Settings the `indexers` slice owns. Defaults and labels come from
//! Elixir's `Mydia.Config.Schema` sections and the admin Indexers page.
//!
//! `config:indexers.*` and `config:tracker_rules.*` are the indexed
//! `embeds_many` schemas (`indexer_configs` / `tracker_rule_configs` rows,
//! plus `INDEXER_<N>_*` / `TRACKER_RULE_<N>_*` environment declarations),
//! not flat `SettingDef` keys; they are handled by [`crate::configs`].

use mydia_config::{SettingDef, SettingKind};

/// `cardigann.engine`: which Cardigann engine serves `:cardigann`
/// (`Mydia.Config.Schema.Cardigann`). `CARDIGANN_ENGINE` pins it.
pub const CARDIGANN_ENGINE: SettingDef = SettingDef::new(
    "cardigann.engine",
    "cardigann",
    "Cardigann engine",
    SettingKind::Select(&["builtin", "prowlarr"]),
)
.env(&["CARDIGANN_ENGINE"])
.default("builtin");

/// `flaresolverr.enabled` (`Mydia.Config.Schema.FlareSolverr`).
pub const FLARESOLVERR_ENABLED: SettingDef = SettingDef::new(
    "flaresolverr.enabled",
    "general",
    "Enable FlareSolverr",
    SettingKind::Bool,
)
.env(&["FLARESOLVERR_ENABLED"])
.default("false");

/// `flaresolverr.url`.
pub const FLARESOLVERR_URL: SettingDef = SettingDef::new(
    "flaresolverr.url",
    "general",
    "FlareSolverr URL",
    SettingKind::String,
)
.env(&["FLARESOLVERR_URL"]);

/// `flaresolverr.timeout` (milliseconds).
pub const FLARESOLVERR_TIMEOUT: SettingDef = SettingDef::new(
    "flaresolverr.timeout",
    "general",
    "FlareSolverr timeout (ms)",
    SettingKind::Int,
)
.env(&["FLARESOLVERR_TIMEOUT"])
.default("60000")
.unconsumed("no FlareSolverr-solved requests yet: only the status probe and test use FlareSolverr, so its request timeouts and concurrency limit apply to nothing");

/// `flaresolverr.max_timeout` (milliseconds).
pub const FLARESOLVERR_MAX_TIMEOUT: SettingDef = SettingDef::new(
    "flaresolverr.max_timeout",
    "general",
    "FlareSolverr max timeout (ms)",
    SettingKind::Int,
)
.env(&["FLARESOLVERR_MAX_TIMEOUT"])
.default("120000")
.unconsumed("no FlareSolverr-solved requests yet: only the status probe and test use FlareSolverr, so its request timeouts and concurrency limit apply to nothing");

/// `flaresolverr.max_concurrent_requests`.
pub const FLARESOLVERR_MAX_CONCURRENT_REQUESTS: SettingDef = SettingDef::new(
    "flaresolverr.max_concurrent_requests",
    "general",
    "FlareSolverr max concurrent requests",
    SettingKind::Int,
)
.env(&["FLARESOLVERR_MAX_CONCURRENT_REQUESTS"])
.default("1")
.unconsumed("no FlareSolverr-solved requests yet: only the status probe and test use FlareSolverr, so its request timeouts and concurrency limit apply to nothing");

/// `upgrades.sweep_enabled` (`Mydia.Config.Schema` `upgrades` embed).
pub const UPGRADES_SWEEP_ENABLED: SettingDef = SettingDef::new(
    "upgrades.sweep_enabled",
    "general",
    "Enable Upgrade Sweep",
    SettingKind::Bool,
)
.env(&["UPGRADE_SWEEP_ENABLED"])
.default("true");

/// `upgrades.sweep_batch_size`.
pub const UPGRADES_SWEEP_BATCH_SIZE: SettingDef = SettingDef::new(
    "upgrades.sweep_batch_size",
    "general",
    "Upgrade Sweep Batch Size",
    SettingKind::Int,
)
.env(&["UPGRADE_SWEEP_BATCH_SIZE"])
.default("50");

/// The slice's setting definitions.
pub fn defs() -> Vec<SettingDef> {
    vec![
        CARDIGANN_ENGINE,
        FLARESOLVERR_ENABLED,
        FLARESOLVERR_URL,
        FLARESOLVERR_TIMEOUT,
        FLARESOLVERR_MAX_TIMEOUT,
        FLARESOLVERR_MAX_CONCURRENT_REQUESTS,
        UPGRADES_SWEEP_ENABLED,
        UPGRADES_SWEEP_BATCH_SIZE,
    ]
}
