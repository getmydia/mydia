//! The migrations written in Rust: those that read data, transform it, or
//! decide what to do from the schema they find.

use chrono::{DateTime, Utc};
use futures_core::future::BoxFuture;
use mydia_db::Backend;
use sea_orm::DatabaseTransaction;

use crate::{Dirs, StepError};

/// What a step gets to work with.
#[expect(
    dead_code,
    reason = "read by the steps written in Rust, and none is registered yet"
)]
pub(crate) struct StepCtx<'a> {
    /// Also holds the step's `schema_migrations` row.
    pub txn: &'a DatabaseTransaction,
    pub backend: Backend,
    /// The time to write wherever the migration writes the current time.
    pub now: DateTime<Utc>,
    pub dirs: &'a Dirs,
}

pub(crate) type RustStep = for<'a> fn(&'a StepCtx<'a>) -> BoxFuture<'a, Result<(), StepError>>;

/// One row per `rust` entry of the step files that is implemented.
const STEPS: &[(i64, RustStep)] = &[];

/// The implementation of `version`, if there is one.
pub(crate) fn rust_step(version: i64) -> Option<RustStep> {
    STEPS
        .iter()
        .find(|(v, _)| *v == version)
        .map(|(_, step)| *step)
}
