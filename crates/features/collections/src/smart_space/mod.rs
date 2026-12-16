//! Smart Space: which watched TV seasons or episodes may be moved to the
//! trash. Port of `Mydia.SmartSpace.Evaluator` and its inputs; pure, with
//! the clock and the data passed in.

pub mod evaluator;
pub mod inputs;
pub mod jobs;
pub mod service;

pub use jobs::{SMART_SPACE_CLEANUP, SmartSpaceCleanupWorker};
pub use service::{
    DEFAULT_CAP, KeepView, OverrideAttrs, OverrideView, RunOutcome, RunSummary, SmartSpace,
    SmartSpaceConfig, Target,
};
