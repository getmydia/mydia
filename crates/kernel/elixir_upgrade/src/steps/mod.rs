//! The migrations written in Rust: those that read data, transform it, or
//! decide what to do from the schema they find.

mod json;
mod plex;
mod v2026_09;
mod v2026_10;

use chrono::{DateTime, Utc};
use futures_core::future::BoxFuture;
use mydia_db::Backend;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, InsertStatement, Query};
use sea_orm::{ConnectionTrait as _, DatabaseTransaction, DbErr, Statement, Value};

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

    /// Runs `sql` as [`StepCtx::statement`] builds it.
    async fn execute(
        &self,
        sql: &str,
        values: impl IntoIterator<Item = Value>,
    ) -> Result<(), StepError> {
        self.txn.execute_raw(self.statement(sql, values)).await?;
        Ok(())
    }

    /// `parameter`, such as `$1`, bound to the text of an id.
    fn id_parameter(&self, parameter: &str) -> String {
        match self.backend {
            Backend::Sqlite => parameter.to_owned(),
            Backend::Postgres => format!("CAST({parameter} AS uuid)"),
        }
    }

    /// An id to insert. It is not parsed, so that one read from the database is
    /// written the same.
    fn id(&self, id: &str) -> Expr {
        self.typed(id, "uuid")
    }

    /// The current time as a schemaless Elixir insert writes it to SQLite:
    /// microseconds and no `Z`.
    fn micros(&self) -> String {
        self.now.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
    }

    /// [`StepCtx::micros`] to insert.
    fn now_micros(&self) -> Expr {
        self.typed(&self.micros(), "timestamp")
    }

    fn typed(&self, text: &str, postgres_type: &'static str) -> Expr {
        match self.backend {
            Backend::Sqlite => Expr::val(text),
            Backend::Postgres => Expr::val(text).cast_as(Alias::new(postgres_type)),
        }
    }
}

/// An `INSERT` of `rows`.
fn insert<const N: usize>(
    table: &str,
    columns: [&str; N],
    rows: impl IntoIterator<Item = [Expr; N]>,
) -> Result<InsertStatement, DbErr> {
    let mut insert = Query::insert();
    insert
        .into_table(Alias::new(table))
        .columns(columns.map(Alias::new));
    for row in rows {
        insert
            .values(row)
            .map_err(|err| DbErr::Custom(err.to_string()))?;
    }
    Ok(insert)
}

pub(crate) type RustStep = for<'a> fn(&'a StepCtx<'a>) -> BoxFuture<'a, Result<(), StepError>>;

/// One row per `rust` entry of the step files that is implemented.
const STEPS: &[(i64, RustStep)] = &[
    (20_260_905_143_001, |ctx| {
        Box::pin(v2026_09::backfill_usernames(ctx))
    }),
    (20_260_906_003_007, |ctx| {
        Box::pin(v2026_09::drop_legacy_media_items_tmdb_inline_unique(ctx))
    }),
    (20_260_911_131_949, |ctx| {
        Box::pin(v2026_09::move_remote_access_enabled_to_config_settings(ctx))
    }),
    (20_260_920_043_401, |ctx| {
        Box::pin(v2026_09::move_subtitle_language_to_downloads(ctx))
    }),
    (20_260_922_084_004, |ctx| {
        Box::pin(v2026_09::add_info_hash_to_release_blacklist(ctx))
    }),
    (20_260_929_141_207, |ctx| {
        Box::pin(v2026_09::plugin_contract_1_5(ctx))
    }),
    (20_260_929_141_855, |ctx| {
        Box::pin(plex::migrate_plex_to_plugin(ctx))
    }),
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
