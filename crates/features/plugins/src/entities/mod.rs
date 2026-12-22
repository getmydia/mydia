//! Entities for the tables this slice owns, generated from the baseline schema.
#![allow(
    clippy::struct_excessive_bools,
    reason = "generated: one field per column"
)]

pub mod plugin_account_links;
pub mod plugin_configs;
pub mod plugin_instances;
pub mod plugin_kv;
pub mod plugin_logs;
pub mod plugin_pending_writes;
pub mod plugin_shelf_dismissals;
pub mod plugin_shelf_items;
pub mod plugin_shelves;
pub mod plugin_sources;
pub mod plugin_write_grants;
pub mod plugin_write_journal;
pub mod user_integrations;
