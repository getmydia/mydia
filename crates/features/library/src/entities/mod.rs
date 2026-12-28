//! Entities for the tables this slice owns, generated from the baseline schema.
#![allow(
    clippy::struct_excessive_bools,
    reason = "generated: one field per column"
)]

pub mod episodes;
pub mod import_candidates;
pub mod import_run_files;
pub mod import_runs;
pub mod media_file_episodes;
pub mod media_files;
pub mod media_items;
pub mod media_segments;
pub mod storage_backends;
