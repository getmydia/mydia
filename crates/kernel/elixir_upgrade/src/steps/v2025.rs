//! The steps from 2025, which only databases from before 0.7 need.

use chrono::{Datelike as _, NaiveDate};
use mydia_db::{Backend, DbError};
use sea_orm::ConnectionTrait as _;
use serde_json::{Map, Value};

use super::StepCtx;
use super::json::Documents;
use crate::StepError;
use crate::rebuild::rebuild;

/// Fills in the air date of episodes from their metadata. Elixir stored any
/// text on SQLite, but the server cannot list episodes when one is no date.
pub(super) async fn populate_episode_air_dates_from_metadata(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let set = match ctx.backend {
        Backend::Sqlite => "air_date = $2",
        Backend::Postgres => "air_date = CAST($2 AS date)",
    };
    let mut episodes = Documents::new(ctx, "episodes", "metadata", "air_date IS NULL");
    while let Some(page) = episodes.next_page().await? {
        for episode in page {
            let date = episode.fields.get("air_date");
            let Some(date) = date.filter(|date| is_set(date) && *date != "") else {
                continue;
            };
            match date.as_str().and_then(iso_date) {
                Some(date) => episodes.update(&episode, set, [date]).await?,
                None => episodes.warn(&episode, "Left an episode without its air date"),
            }
        }
    }
    Ok(())
}

/// `text` as a date with a year of four digits. PostgreSQL has no year 0.
fn iso_date(text: &str) -> Option<String> {
    let date = NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()?;
    let written = date.format("%Y-%m-%d").to_string();
    (1..=9999).contains(&date.year()).then_some(written)
}

/// Whether Elixir takes `value` for true.
fn is_set(value: &Value) -> bool {
    !matches!(value, Value::Null | Value::Bool(false))
}

/// What Elixir writes to a text column for `value`. It raises on the rest.
fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) | Value::Bool(_) => Some(value.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// Turns the `rules` of quality profiles into `quality_standards`, where there
/// are none. The next migration drops `rules`.
pub(super) async fn convert_quality_profile_rules_to_standards(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    // Text on both backends, so `{}` counts as standards.
    ctx.txn
        .execute_unprepared(
            "UPDATE quality_profiles SET quality_standards = '{}' WHERE quality_standards IS NULL \
             AND (rules IS NULL OR trim(rules) = 'null')",
        )
        .await?;

    let mut profiles = Documents::new(
        ctx,
        "quality_profiles",
        "rules",
        "quality_standards IS NULL",
    );
    while let Some(page) = profiles.next_page().await? {
        for profile in page {
            let Some(standards) = standards(&profile.fields) else {
                continue;
            };
            let standards = Value::Object(standards).to_string();
            let description = profile.fields.get("description");
            match description.filter(|text| is_set(text)).map(scalar_text) {
                None => {
                    let set = "quality_standards = $2";
                    profiles.update(&profile, set, [standards]).await?;
                }
                Some(Some(description)) => {
                    let set = "quality_standards = $2, description = COALESCE(description, $3)";
                    let values = [standards, description];
                    profiles.update(&profile, set, values).await?;
                }
                // Elixir raises only if it has to store it.
                Some(None) => {
                    let set = "quality_standards = \
                               CASE WHEN description IS NULL THEN NULL ELSE $2 END";
                    profiles.update(&profile, set, [standards]).await?;
                }
            }
        }
    }

    // Whatever Elixir raises on.
    let sql = "SELECT CAST(id AS TEXT) FROM quality_profiles WHERE quality_standards IS NULL";
    for row in ctx.txn.query_all_raw(ctx.statement(sql, [])).await? {
        let id: String = row.try_get_by_index(0).map_err(DbError::Query)?;
        tracing::warn!(
            table = "quality_profiles",
            id,
            "Lost the rules of a quality profile: cannot read them"
        );
    }
    Ok(())
}

/// The standards that say what `rules` do. `None` where Elixir raises: it
/// halves whole numbers only.
fn standards(rules: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut standards = Map::new();
    for bound in ["min", "max"] {
        let size = rules.get(&format!("{bound}_size_mb"));
        let Some(size) = size.filter(|size| !size.is_null()) else {
            continue;
        };
        standards.insert(format!("movie_{bound}_size_mb"), size.clone());
        if size.is_number() {
            let half = size.as_i64()? / 2;
            standards.insert(format!("episode_{bound}_size_mb"), half.into());
        }
    }
    if let Some(Value::Array(sources)) = rules.get("preferred_sources")
        && !sources.is_empty()
    {
        standards.insert("preferred_sources".to_owned(), sources.clone().into());
    }
    Some(standards)
}

/// As the migration wrote it.
const REBUILD_LIBRARY_PATHS: &str = r"
CREATE TABLE library_paths_new (
  id TEXT PRIMARY KEY NOT NULL,
  path TEXT NOT NULL UNIQUE,
  type TEXT NOT NULL CHECK(type IN ('movies', 'series', 'mixed', 'music', 'books', 'adult')),
  monitored INTEGER DEFAULT 1 CHECK(monitored IN (0, 1)),
  scan_interval INTEGER DEFAULT 3600,
  last_scan_at TEXT,
  last_scan_status TEXT CHECK(last_scan_status IS NULL OR last_scan_status IN ('success', 'failed', 'in_progress')),
  last_scan_error TEXT,
  quality_profile_id TEXT REFERENCES quality_profiles(id) ON DELETE SET NULL,
  updated_by_id TEXT REFERENCES users(id) ON DELETE SET NULL,
  inserted_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
INSERT INTO library_paths_new
SELECT id, path, type, monitored, scan_interval, last_scan_at, last_scan_status,
       last_scan_error, quality_profile_id, updated_by_id, inserted_at, updated_at
FROM library_paths;
DROP TABLE library_paths;
ALTER TABLE library_paths_new RENAME TO library_paths;
CREATE INDEX library_paths_monitored_index ON library_paths (monitored);
CREATE INDEX library_paths_type_index ON library_paths (type);
CREATE INDEX library_paths_quality_profile_id_index ON library_paths (quality_profile_id);
";

const CHECK_LIBRARY_TYPES: &str = "
ALTER TABLE library_paths DROP CONSTRAINT IF EXISTS library_paths_type_check;
ALTER TABLE library_paths ADD CONSTRAINT library_paths_type_check
CHECK (type IN ('movies', 'series', 'mixed', 'music', 'books', 'adult'));
";

/// Allows libraries of music, books and adult videos.
pub(super) async fn add_specialized_library_types(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let ddl = match ctx.backend {
        Backend::Sqlite => REBUILD_LIBRARY_PATHS,
        Backend::Postgres => CHECK_LIBRARY_TYPES,
    };
    rebuild(ctx.txn, "library_paths", ddl).await
}

/// Assigns each file to the library whose path its own starts with, the
/// longest one, and stores the rest of its path. Compares text, as Elixir did:
/// `/movies` also matches `/movies-4k/a.mkv`.
///
/// Elixir first added the libraries of `movie_paths` and `tv_paths` in the
/// application's config. No release ever set those.
pub(super) async fn populate_media_file_relative_paths(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    ctx.txn
        .execute_unprepared(
            "UPDATE media_files SET library_path_id = found.library, \
             relative_path = COALESCE(relative_path, found.relative) \
             FROM (SELECT f.id AS file, l.id AS library, \
                     ltrim(substr(f.path, length(l.path) + 1), '/') AS relative, \
                     row_number() OVER (PARTITION BY f.id ORDER BY length(l.path) DESC) AS place \
                   FROM media_files AS f \
                   JOIN library_paths AS l ON substr(f.path, 1, length(l.path)) = l.path \
                   WHERE f.library_path_id IS NULL OR f.relative_path IS NULL) AS found \
             WHERE media_files.id = found.file AND found.place = 1",
        )
        .await?;

    let sql = "SELECT count(*) FROM media_files WHERE library_path_id IS NULL \
               OR relative_path IS NULL";
    if let Some(row) = ctx.txn.query_one_raw(ctx.statement(sql, [])).await? {
        let files: i64 = row.try_get_by_index(0).map_err(DbError::Query)?;
        if files > 0 {
            tracing::warn!(files, "Left files outside every library without one");
        }
    }
    Ok(())
}
