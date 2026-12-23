//! The steps from October 2026 on, the only ones in Rust that a database from
//! 0.16 or later needs.

use std::sync::LazyLock;

use mydia_db::types::{DbUuid, NaiveSeconds, UtcSeconds};
use mydia_db::{Backend, DbError};
use regex::Regex;
use sea_orm::sea_query::{Alias, OnConflict, Query};
use sea_orm::{ConnectionTrait, DbErr};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::StepCtx;
use super::json::{self, Documents};
use crate::StepError;
use crate::rebuild::rebuild;

/// Stamps every watch-sync mapping as new, so that the next sync lists each
/// user's whole library once.
pub(super) async fn refresh_watch_sync_mapping_inserted_at(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let update = Query::update()
        .table(Alias::new("remote_item_mappings"))
        .value(Alias::new("inserted_at"), UtcSeconds::new(ctx.now))
        .to_owned();
    ctx.txn.execute(&update).await?;
    Ok(())
}

static CATEGORY_CHECK: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "a constant pattern, which the tests compile"
    )]
    Regex::new(r"(?i)CHECK\s*\(\s*category\s+IN").expect("a valid pattern")
});

/// As Elixir's `recreate_table` sent it, constraint name included.
const REBUILD_CONFIG_SETTINGS: &str = r#"
CREATE TABLE "config_settings_new" ("id" TEXT NOT NULL PRIMARY KEY, "key" TEXT NOT NULL, "value" TEXT, "category" TEXT NOT NULL, "description" TEXT, "updated_by_id" TEXT CONSTRAINT "config_settings_new_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO config_settings_new (id, key, value, category, description, updated_by_id, inserted_at, updated_at) SELECT id, key, value, category, description, updated_by_id, inserted_at, updated_at FROM config_settings;
DROP TABLE "config_settings";
ALTER TABLE "config_settings_new" RENAME TO "config_settings";
CREATE UNIQUE INDEX "config_settings_key_index" ON "config_settings" ("key");
CREATE INDEX "config_settings_category_index" ON "config_settings" ("category");
"#;

/// Drops the list of categories that the first SQLite databases check, which
/// refuses every category added since.
pub(super) async fn drop_legacy_config_settings_category_check(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    if ctx.backend != Backend::Sqlite {
        return Ok(());
    }
    let sql = "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'config_settings'";
    let Some(row) = ctx.txn.query_one_raw(ctx.statement(sql, [])).await? else {
        return Ok(());
    };
    let definition: String = row.try_get_by_index(0).map_err(DbError::Query)?;
    if CATEGORY_CHECK.is_match(&definition) {
        rebuild(ctx.txn, "config_settings", REBUILD_CONFIG_SETTINGS).await?;
    }
    Ok(())
}

/// Relabels Dolby Digital Plus audio stored as `ac3`. `metadata` is text on
/// both backends and matched as such, not parsed.
pub(super) async fn backfill_eac3_audio_codec(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    ctx.txn
        .execute_unprepared(
            r#"UPDATE media_files SET audio_codec = 'eac3'
               WHERE audio_codec = 'ac3' AND metadata LIKE '%"audio_codec_raw":"DD+%'"#,
        )
        .await?;
    Ok(())
}

/// Removes the interface language `en`, a default nobody chose.
pub(super) async fn reset_default_interface_language(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    json::rewrite(ctx, "user_preferences", "preferences", |preferences| {
        let is_default = preferences
            .get("interface_language")
            .is_some_and(|language| language == "en");
        is_default && preferences.remove("interface_language").is_some()
    })
    .await
}

/// Makes the sources `BDRip` and `BRRip` of quality profiles `BluRay`.
pub(super) async fn fold_bdrip_into_bluray_in_quality_profiles(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    json::rewrite(ctx, "quality_profiles", "quality_standards", fold_sources).await
}

/// An excluded one is dropped instead: excluding `BluRay` would block far more
/// than was asked for.
fn fold_sources(standards: &mut Map<String, Value>) -> bool {
    let is_folded = |source: &Value| source == "BDRip" || source == "BRRip";
    let mut found = false;
    for key in ["preferred_sources", "excluded_sources"] {
        let sources = standards.get(key).and_then(Value::as_array);
        found |= sources.is_some_and(|sources| sources.iter().any(is_folded));
    }
    if !found {
        return false;
    }
    if let Some(Value::Array(preferred)) = standards.get_mut("preferred_sources") {
        let mut folded = Vec::with_capacity(preferred.len());
        for source in preferred.drain(..) {
            let source = if is_folded(&source) {
                Value::from("BluRay")
            } else {
                source
            };
            if !folded.contains(&source) {
                folded.push(source);
            }
        }
        *preferred = folded;
    }
    if let Some(Value::Array(excluded)) = standards.get_mut("excluded_sources") {
        excluded.retain(|source| !is_folded(source));
    }
    true
}

/// Clears the reason of files trashed as `missing` that were in fact moved to
/// the trash, which hides them there until they are purged.
pub(super) async fn unhide_missing_rows_with_trashed_bytes(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let missing = "trashed_at IS NOT NULL AND trashed_reason = 'missing'";
    let mut files = Documents::new(ctx, "media_files", "metadata", missing);
    while let Some(page) = files.next_page().await? {
        for file in page {
            let path = file.fields.get("trashed_path").and_then(Value::as_str);
            if path.is_some_and(|path| !path.is_empty()) {
                files.update(&file, "trashed_reason = NULL", None).await?;
            }
        }
    }
    Ok(())
}

/// Adds the column, and for an install that has movies the setting that keeps
/// automatic search as it was.
pub(super) async fn add_minimum_availability(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let column_type = match ctx.backend {
        Backend::Sqlite => "TEXT",
        Backend::Postgres => "text",
    };
    ctx.txn
        .execute_unprepared(&format!(
            r#"ALTER TABLE "media_items" ADD COLUMN "minimum_availability" {column_type}"#
        ))
        .await?;

    let movie = "SELECT 1 FROM media_items WHERE type = 'movie' LIMIT 1";
    let movie = ctx.txn.query_one_raw(ctx.statement(movie, [])).await?;
    if movie.is_none() {
        return Ok(());
    }
    // Without a zone, unlike the other rows of the table.
    let now = NaiveSeconds::new(ctx.now.naive_utc());
    let columns = [
        "id",
        "key",
        "value",
        "category",
        "inserted_at",
        "updated_at",
    ];
    let insert = Query::insert()
        .into_table(Alias::new("config_settings"))
        .columns(columns.map(Alias::new))
        .values([
            DbUuid(Uuid::new_v4()).into(),
            "media.minimum_availability".into(),
            "announced".into(),
            "media".into(),
            now.into(),
            now.into(),
        ])
        .map_err(|err| DbErr::Custom(err.to_string()))?
        .on_conflict(
            OnConflict::column(Alias::new("key"))
                .do_nothing()
                .to_owned(),
        )
        .to_owned();
    ctx.txn.execute(&insert).await?;
    Ok(())
}

/// Puts the `hero` widget first in every saved Home layout that lacks it. An
/// empty layout stays empty.
pub(super) async fn add_hero_to_saved_home_layouts(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    json::rewrite(
        ctx,
        "user_preferences",
        "preferences",
        |preferences| match preferences.get_mut("home_widgets") {
            Some(Value::Array(widgets))
                if !widgets.is_empty() && !widgets.iter().any(|widget| widget == "hero") =>
            {
                widgets.insert(0, "hero".into());
                true
            }
            _ => false,
        },
    )
    .await
}
