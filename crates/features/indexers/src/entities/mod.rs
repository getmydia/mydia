//! Entities for the tables this slice owns, generated from the baseline schema.
#![allow(
    clippy::struct_excessive_bools,
    reason = "generated: one field per column"
)]

pub mod cardigann_definitions;
pub mod cardigann_search_sessions;
pub mod indexer_configs;
pub mod indexer_search_events;
pub mod search_backoffs;
pub mod tracker_rule_configs;
pub mod tracker_sightings;
