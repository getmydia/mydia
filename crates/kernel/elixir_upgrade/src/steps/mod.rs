//! The migrations written in Rust: those that read data, transform it, or
//! decide what to do from the schema they find.

mod json;
mod v2026_10;

use chrono::{DateTime, Utc};
use futures_core::future::BoxFuture;
use mydia_db::Backend;
use sea_orm::{ConnectionTrait as _, DatabaseTransaction, Statement, Value};

use crate::{Dirs, StepError};

/// What a step gets to work with.
pub(crate) struct StepCtx<'a> {
    /// Also holds the step's `schema_migrations` row.
    pub txn: &'a DatabaseTransaction,
    pub backend: Backend,
    /// The time to write wherever the migration writes the current time.
    pub now: DateTime<Utc>,
    #[expect(dead_code, reason = "no step that writes files is registered yet")]
    pub dirs: &'a Dirs,
}

impl StepCtx<'_> {
    /// `sql` with `values` as its `$1`, `$2`, ..., on either backend.
    fn statement(&self, sql: &str, values: impl IntoIterator<Item = Value>) -> Statement {
        let backend = self.txn.get_database_backend();
        Statement::from_sql_and_values(backend, sql, values)
    }
}

pub(crate) type RustStep = for<'a> fn(&'a StepCtx<'a>) -> BoxFuture<'a, Result<(), StepError>>;

/// One row per `rust` entry of the step files that is implemented.
const STEPS: &[(i64, RustStep)] = &[
    (20_261_012_195_307, |ctx| {
        Box::pin(v2026_10::refresh_watch_sync_mapping_inserted_at(ctx))
    }),
    (20_261_013_015_421, |ctx| {
        Box::pin(v2026_10::drop_legacy_config_settings_category_check(ctx))
    }),
    (20_261_017_144_407, |ctx| {
        Box::pin(v2026_10::backfill_eac3_audio_codec(ctx))
    }),
    (20_261_024_164_324, |ctx| {
        Box::pin(v2026_10::reset_default_interface_language(ctx))
    }),
    (20_261_025_170_251, |ctx| {
        Box::pin(v2026_10::fold_bdrip_into_bluray_in_quality_profiles(ctx))
    }),
    (20_261_028_014_807, |ctx| {
        Box::pin(v2026_10::unhide_missing_rows_with_trashed_bytes(ctx))
    }),
    (20_261_123_155_008, |ctx| {
        Box::pin(v2026_10::add_minimum_availability(ctx))
    }),
    (20_261_210_172_735, |ctx| {
        Box::pin(v2026_10::add_hero_to_saved_home_layouts(ctx))
    }),
];

/// The implementation of `version`, if there is one.
pub(crate) fn rust_step(version: i64) -> Option<RustStep> {
    STEPS
        .iter()
        .find(|(v, _)| *v == version)
        .map(|(_, step)| *step)
}
