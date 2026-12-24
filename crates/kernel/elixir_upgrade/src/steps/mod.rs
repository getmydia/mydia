//! The migrations written in Rust: those that read data, transform it, or
//! decide what to do from the schema they find.

mod archive;
mod dedupe;
mod import_split;
mod json;
mod plex;
mod v2025;
mod v2026_08_early;
mod v2026_08_late;
mod v2026_09;
mod v2026_10;

use std::path::PathBuf;
use std::sync::OnceLock;

use chrono::{DateTime, Utc};
use futures_core::future::BoxFuture;
use mydia_db::{Backend, DbError};
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, InsertStatement, Query};
use sea_orm::{
    ConnectionTrait as _, DatabaseTransaction, DbErr, QueryResult, Statement, TryGetable, Value,
};

use crate::{Dirs, StepError};

/// What a step gets to work with.
pub(crate) struct StepCtx<'a> {
    /// Also holds the step's `schema_migrations` row.
    pub txn: &'a DatabaseTransaction,
    pub backend: Backend,
    /// The time to write wherever the migration writes the current time.
    pub now: DateTime<Utc>,
    pub dirs: &'a Dirs,
    /// The folder of files the step has written, to remove if it fails.
    pub written: &'a OnceLock<PathBuf>,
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

    async fn has_column(&self, table: &str, column: &str) -> Result<bool, StepError> {
        let sql = match self.backend {
            Backend::Sqlite => "SELECT 1 FROM pragma_table_info($1) WHERE name = $2",
            Backend::Postgres => {
                "SELECT 1 FROM pg_attribute WHERE attrelid = CAST($1 AS regclass) \
                 AND attname = $2 AND NOT attisdropped"
            }
        };
        let column = self.statement(sql, [table.into(), column.into()]);
        Ok(self.txn.query_one_raw(column).await?.is_some())
    }

    /// SQL for a text column as bytes, which [`text`] reads: SQLite does not
    /// promise that text is UTF-8.
    fn bytes(&self, column: &str) -> String {
        match self.backend {
            Backend::Sqlite => format!("CAST({column} AS BLOB)"),
            Backend::Postgres => format!("convert_to({column}, 'UTF8')"),
        }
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

/// The text of a column selected with [`StepCtx::bytes`]. Other bytes than
/// UTF-8 are escaped behind a NUL, so that such a text equals only itself.
fn text(row: &QueryResult, index: usize) -> Result<Option<String>, StepError> {
    let bytes: Option<Vec<u8>> = row.try_get_by_index(index).map_err(DbError::Query)?;
    Ok(bytes.map(|bytes| {
        String::from_utf8(bytes)
            .unwrap_or_else(|err| format!("\0{}", err.as_bytes().escape_ascii()))
    }))
}

/// Any other column.
fn get<T: TryGetable>(row: &QueryResult, index: usize) -> Result<T, StepError> {
    Ok(row.try_get_by_index(index).map_err(DbError::Query)?)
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

/// One row per `rust` entry of the step files, in version order.
const STEPS: &[(i64, RustStep)] = &[
    (20_251_112_034_834, |ctx| {
        Box::pin(v2025::populate_episode_air_dates_from_metadata(ctx))
    }),
    (20_251_124_184_927, |ctx| {
        Box::pin(v2025::convert_quality_profile_rules_to_standards(ctx))
    }),
    (20_251_128_014_213, |ctx| {
        Box::pin(v2025::add_specialized_library_types(ctx))
    }),
    (20_251_129_041_018, |ctx| {
        Box::pin(v2025::populate_media_file_relative_paths(ctx))
    }),
    (20_260_322_000_000, |ctx| {
        Box::pin(v2026_08_early::fix_episode_cascade_deletes(ctx))
    }),
    (20_260_604_120_100, |ctx| {
        Box::pin(v2026_08_early::add_metadata_source_to_media_items(ctx))
    }),
    (20_260_628_000_000, |ctx| {
        Box::pin(v2026_08_early::unify_quality_profiles(ctx))
    }),
    (20_260_731_120_000, |ctx| {
        Box::pin(v2026_08_early::mark_existing_trashed_files_as_missing(ctx))
    }),
    (20_260_804_182_323, |ctx| {
        Box::pin(v2026_08_early::backfill_excluded_sources(ctx))
    }),
    (20_260_811_105_000, |ctx| {
        Box::pin(v2026_08_early::make_media_server_url_nullable(ctx))
    }),
    (20_260_811_173_217, |ctx| {
        Box::pin(v2026_08_early::backfill_default_library_flags(ctx))
    }),
    (20_260_812_170_000, |ctx| {
        Box::pin(v2026_08_late::backfill_plex_links_seeded_at(ctx))
    }),
    (20_260_813_215_500, |ctx| {
        Box::pin(v2026_08_late::widen_all_varchar_columns_to_text(ctx))
    }),
    (20_260_815_221_245, |ctx| {
        Box::pin(archive::archive_and_drop_mba_tables(ctx))
    }),
    (20_260_817_143_638, |ctx| {
        Box::pin(import_split::backfill_import_groups(ctx))
    }),
    (20_260_830_143_721, |ctx| {
        Box::pin(import_split::split_import_candidates_from_media_files(ctx))
    }),
    (20_260_901_234_336, |ctx| {
        Box::pin(dedupe::fold_duplicate_media_files(ctx))
    }),
    (20_260_902_200_320, |ctx| {
        Box::pin(dedupe::relink_existing_multi_episode_files(ctx))
    }),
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

#[cfg(test)]
pub(crate) fn implemented_versions() -> Vec<i64> {
    STEPS.iter().map(|(version, _)| *version).collect()
}
