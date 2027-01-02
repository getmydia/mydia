//! This crate's integration tests, built as one test binary (`integration`)
//! instead of one binary per file, which kept a full copy of the linked
//! dependencies per file on disk.
//!
//! Every `tests/*.rs` file is a module here, loaded with `#[path]` so its
//! `include_str!` paths stay relative to `tests/`. Shared helpers (`common`,
//! `support`) are declared once below and used as `use crate::common;`. A new
//! test file must be added below: `integration_tests_are_one_binary`
//! (mydia-server) fails otherwise.

#[path = "acme.rs"]
mod acme;

#[path = "boot.rs"]
mod boot;

#[path = "calendar_api.rs"]
mod calendar_api;

#[path = "cli.rs"]
mod cli;

#[path = "collections_api.rs"]
mod collections_api;

#[path = "downloads_api.rs"]
mod downloads_api;

#[path = "duplicates_api.rs"]
mod duplicates_api;

#[path = "graphql.rs"]
mod graphql;

#[path = "import_api.rs"]
mod import_api;

#[path = "import_lists_api.rs"]
mod import_lists_api;

#[path = "indexers_api.rs"]
mod indexers_api;

#[path = "library_admin_api.rs"]
mod library_admin_api;

#[path = "library_api.rs"]
mod library_api;

#[path = "library_graphql.rs"]
mod library_graphql;

#[path = "library_paths_api.rs"]
mod library_paths_api;

#[path = "media_fix_match_api.rs"]
mod media_fix_match_api;

#[path = "media_match_api.rs"]
mod media_match_api;

#[path = "media_servers_api.rs"]
mod media_servers_api;

#[path = "old_databases.rs"]
mod old_databases;

#[path = "player_contract.rs"]
mod player_contract;

#[path = "plugin_media_servers_api.rs"]
mod plugin_media_servers_api;

#[path = "plugins_api.rs"]
mod plugins_api;

#[path = "quality_guide_api.rs"]
mod quality_guide_api;

#[path = "remote_access_api.rs"]
mod remote_access_api;

#[path = "settings_api.rs"]
mod settings_api;

#[path = "spa.rs"]
mod spa;

#[path = "system_api.rs"]
mod system_api;

#[path = "test_layout.rs"]
mod test_layout;

#[path = "wiring.rs"]
mod wiring;
