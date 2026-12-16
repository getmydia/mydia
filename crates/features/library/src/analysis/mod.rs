//! File analysis: ffprobe tech metadata for `media_files` (Elixir
//! `FileAnalyzer`, `Library.Analysis`), and the jobs that keep it filled:
//! `FileAnalysis`, `HdrBackfill` and `ExtraClassification`.

pub mod analyzer;
mod apply;
pub mod codec;
pub mod extra;
pub mod hdr;
mod jobs;
mod lazy;
pub mod stream_info;

use std::sync::Arc;

use mydia_http::AppState;
use mydia_jobs::{CronEntry, Worker};

pub use analyzer::{AnalysisError, FileAnalysisResult};
pub use apply::{ApplyOutcome, RepairOutcome};
pub use hdr::{Hdr, HdrBase};
pub use jobs::{
    BatchReport, EXTRA_CLASSIFICATION, ExtraClassification, FILE_ANALYSIS, FileAnalysis,
    HDR_BACKFILL, HdrBackfill, HdrBackfillReport, enqueue_hdr_backfill,
};

use crate::Library;

/// Elixir's `file_analysis_max_attempts` default.
pub const MAX_ATTEMPTS: i32 = 3;
/// Elixir's `file_analysis_batch_size`, `hdr_backfill_batch_size` and
/// `extra_classification_batch_size` defaults.
pub const BATCH_SIZE: u64 = 50;

pub(crate) fn workers(state: &AppState) -> Vec<Arc<dyn Worker>> {
    let lib = Library::from_state(state);
    let jobs = state.services.get::<mydia_jobs::Jobs>();
    vec![
        Arc::new(FileAnalysis::new(lib.clone())),
        Arc::new(HdrBackfill::new(lib.clone(), jobs)),
        Arc::new(ExtraClassification::new(lib)),
    ]
}

pub(crate) fn cron() -> Vec<CronEntry> {
    vec![
        CronEntry::new("* * * * *", FILE_ANALYSIS),
        CronEntry::new("*/5 * * * *", EXTRA_CLASSIFICATION),
    ]
}
