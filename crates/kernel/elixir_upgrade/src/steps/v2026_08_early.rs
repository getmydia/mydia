//! The steps from 2026 up to 11 August.

use mydia_db::Backend;
use sea_orm::ConnectionTrait as _;
use serde_json::{Value, json};

use super::StepCtx;
use super::json::{Documents, rewrite_in};
use crate::StepError;
use crate::rebuild::rebuild;

/// As Elixir's `recreate_table` sent it, constraint names included.
const REBUILD_MEDIA_FILES: &str = r#"
CREATE TABLE "media_files_new" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT CONSTRAINT "media_files_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "media_files_new_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE SET NULL, "path" TEXT, "size" INTEGER, "quality_profile_id" TEXT CONSTRAINT "media_files_new_quality_profile_id_fkey" REFERENCES "quality_profiles"("id"), "resolution" TEXT, "codec" TEXT, "hdr_format" TEXT, "audio_codec" TEXT, "bitrate" INTEGER, "verified_at" TEXT, "metadata" TEXT, "relative_path" TEXT, "library_path_id" TEXT CONSTRAINT "media_files_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE CASCADE, "cover_blob" TEXT, "sprite_blob" TEXT, "vtt_blob" TEXT, "preview_blob" TEXT, "phash" TEXT, "generated_at" TEXT, "trashed_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO media_files_new (id, media_item_id, episode_id, path, size, quality_profile_id, resolution, codec, hdr_format, audio_codec, bitrate, verified_at, metadata, relative_path, library_path_id, cover_blob, sprite_blob, vtt_blob, preview_blob, phash, generated_at, trashed_at, inserted_at, updated_at) SELECT id, media_item_id, episode_id, path, size, quality_profile_id, resolution, codec, hdr_format, audio_codec, bitrate, verified_at, metadata, relative_path, library_path_id, cover_blob, sprite_blob, vtt_blob, preview_blob, phash, generated_at, trashed_at, inserted_at, updated_at FROM media_files;
DROP TABLE "media_files";
ALTER TABLE "media_files_new" RENAME TO "media_files";
CREATE INDEX "media_files_media_item_id_index" ON "media_files" ("media_item_id");
CREATE INDEX "media_files_episode_id_index" ON "media_files" ("episode_id");
CREATE INDEX "media_files_library_path_id_index" ON "media_files" ("library_path_id");
CREATE INDEX "media_files_phash_index" ON "media_files" ("phash");
CREATE INDEX "media_files_trashed_at_index" ON "media_files" ("trashed_at");
"#;

const REBUILD_DOWNLOADS: &str = r#"
CREATE TABLE "downloads_new" ("id" TEXT PRIMARY KEY, "media_item_id" TEXT CONSTRAINT "downloads_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "downloads_new_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE SET NULL, "indexer" TEXT, "title" TEXT NOT NULL, "download_url" TEXT, "download_client" TEXT, "download_client_id" TEXT, "completed_at" TEXT, "error_message" TEXT, "metadata" TEXT, "import_retry_count" INTEGER DEFAULT 0, "import_last_error" TEXT, "import_next_retry_at" TEXT, "import_failed_at" TEXT, "library_path_id" TEXT CONSTRAINT "downloads_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "imported_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO downloads_new (id, media_item_id, episode_id, indexer, title, download_url, download_client, download_client_id, completed_at, error_message, metadata, import_retry_count, import_last_error, import_next_retry_at, import_failed_at, library_path_id, imported_at, inserted_at, updated_at) SELECT id, media_item_id, episode_id, indexer, title, download_url, download_client, download_client_id, completed_at, error_message, metadata, import_retry_count, import_last_error, import_next_retry_at, import_failed_at, library_path_id, imported_at, inserted_at, updated_at FROM downloads;
DROP TABLE "downloads";
ALTER TABLE "downloads_new" RENAME TO "downloads";
CREATE INDEX "downloads_media_item_id_index" ON "downloads" ("media_item_id");
CREATE INDEX "downloads_episode_id_index" ON "downloads" ("episode_id");
CREATE INDEX "downloads_inserted_at_index" ON "downloads" ("inserted_at");
CREATE INDEX "downloads_download_client_id_index" ON "downloads" ("download_client_id");
CREATE UNIQUE INDEX "downloads_download_client_download_client_id_index" ON "downloads" ("download_client", "download_client_id");
CREATE INDEX "downloads_import_next_retry_at_index" ON "downloads" ("import_next_retry_at");
CREATE INDEX "downloads_import_failed_at_index" ON "downloads" ("import_failed_at");
CREATE INDEX "downloads_library_path_id_index" ON "downloads" ("library_path_id");
CREATE INDEX "downloads_imported_at_index" ON "downloads" ("imported_at");
"#;

const REBUILD_PLAYBACK_PROGRESS: &str = r#"
CREATE TABLE "playback_progress_new" ("id" TEXT PRIMARY KEY, "user_id" TEXT NOT NULL CONSTRAINT "playback_progress_new_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "media_item_id" TEXT CONSTRAINT "playback_progress_new_media_item_id_fkey" REFERENCES "media_items"("id") ON DELETE CASCADE, "episode_id" TEXT CONSTRAINT "playback_progress_new_episode_id_fkey" REFERENCES "episodes"("id") ON DELETE SET NULL, "position_seconds" INTEGER NOT NULL, "duration_seconds" INTEGER NOT NULL, "completion_percentage" NUMERIC NOT NULL, "watched" INTEGER DEFAULT false, "last_watched_at" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO playback_progress_new (id, user_id, media_item_id, episode_id, position_seconds, duration_seconds, completion_percentage, watched, last_watched_at, inserted_at, updated_at) SELECT id, user_id, media_item_id, episode_id, position_seconds, duration_seconds, completion_percentage, watched, last_watched_at, inserted_at, updated_at FROM playback_progress;
DROP TABLE "playback_progress";
ALTER TABLE "playback_progress_new" RENAME TO "playback_progress";
CREATE UNIQUE INDEX "playback_progress_user_id_media_item_id_index" ON "playback_progress" ("user_id", "media_item_id") WHERE media_item_id IS NOT NULL;
CREATE UNIQUE INDEX "playback_progress_user_id_episode_id_index" ON "playback_progress" ("user_id", "episode_id") WHERE episode_id IS NOT NULL;
CREATE INDEX "playback_progress_user_id_index" ON "playback_progress" ("user_id");
CREATE INDEX "playback_progress_media_item_id_index" ON "playback_progress" ("media_item_id");
CREATE INDEX "playback_progress_episode_id_index" ON "playback_progress" ("episode_id");
CREATE INDEX "playback_progress_last_watched_at_index" ON "playback_progress" ("last_watched_at");
"#;

/// Makes deleting an episode clear its link in these tables, not their rows.
pub(super) async fn fix_episode_cascade_deletes(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    for (table, sqlite) in [
        ("media_files", REBUILD_MEDIA_FILES),
        ("downloads", REBUILD_DOWNLOADS),
        ("playback_progress", REBUILD_PLAYBACK_PROGRESS),
    ] {
        let postgres = format!(
            "ALTER TABLE {table} DROP CONSTRAINT {table}_episode_id_fkey; \
             ALTER TABLE {table} ADD CONSTRAINT {table}_episode_id_fkey \
             FOREIGN KEY (episode_id) REFERENCES episodes(id) ON DELETE SET NULL"
        );
        let ddl = match ctx.backend {
            Backend::Sqlite => sqlite,
            Backend::Postgres => &postgres,
        };
        rebuild(ctx.txn, table, ddl).await?;
    }
    Ok(())
}

/// Records which provider the metadata of each show came from: the one whose
/// id is the metadata's `provider_id`, or else the one there is an id for,
/// TVDB first. Elixir raises on a `provider_id` that is an object or an array;
/// here it counts as absent.
pub(super) async fn add_metadata_source_to_media_items(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let column_type = match ctx.backend {
        Backend::Sqlite => "TEXT",
        Backend::Postgres => "varchar(255)",
    };
    let add = format!(r#"ALTER TABLE "media_items" ADD COLUMN "metadata_source" {column_type}"#);
    ctx.txn.execute_unprepared(&add).await?;

    // Only with both ids can `provider_id` change anything.
    let both = "type = 'tv_show' AND tvdb_id IS NOT NULL AND tmdb_id IS NOT NULL";
    let mut shows = Documents::new(ctx, "media_items", "metadata", both);
    while let Some(page) = shows.next_page().await? {
        for show in page {
            let provider_id = match show.fields.get("provider_id") {
                Some(Value::String(id)) => id.clone(),
                Some(Value::Number(id)) => id.to_string(),
                _ => continue,
            };
            let is_id = |id: Option<Value>| {
                let id = id.and_then(|id| id.as_i64()).map(|id| id.to_string());
                id.as_ref() == Some(&provider_id)
            };
            if is_id(shows.sibling(&show, "tmdb_id").await?)
                && !is_id(shows.sibling(&show, "tvdb_id").await?)
            {
                shows.update(&show, "metadata_source = 'tmdb'", []).await?;
            }
        }
    }
    // Each show is written once, those from TMDB first: that decides the order
    // of the rows on PostgreSQL, by which a later step numbers them.
    ctx.txn
        .execute_unprepared(
            "UPDATE media_items SET metadata_source = 'tmdb'
               WHERE type = 'tv_show' AND tvdb_id IS NULL AND tmdb_id IS NOT NULL;
             UPDATE media_items SET metadata_source = 'tvdb'
               WHERE type = 'tv_show' AND tvdb_id IS NOT NULL AND metadata_source IS NULL;",
        )
        .await?;
    Ok(())
}

/// From the lowest to the highest.
const RESOLUTIONS: [&str; 7] = ["360p", "480p", "576p", "720p", "1080p", "2160p", "4320p"];
/// Those of a profile that names none.
const DEFAULT_RESOLUTIONS: [&str; 6] = ["360p", "480p", "576p", "720p", "1080p", "2160p"];

/// Moves the `qualities` of quality profiles into their standards, unless those
/// prefer some resolutions already, and drops the columns no longer used. A
/// database that has run this before has none of them.
pub(super) async fn unify_quality_profiles(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let table = "quality_profiles";
    if ctx.has_column(table, "qualities").await? {
        prefer_qualities(ctx).await?;
    }
    for column in ["qualities", "metadata_preferences", "customizations"] {
        if ctx.has_column(table, column).await? {
            let sql = format!(r#"ALTER TABLE {table} DROP COLUMN "{column}""#);
            ctx.txn.execute_unprepared(&sql).await?;
        }
    }
    Ok(())
}

async fn prefer_qualities(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let mut profiles =
        Documents::new(ctx, "quality_profiles", "quality_standards", "TRUE").or_empty();
    while let Some(page) = profiles.next_page().await? {
        for mut profile in page {
            let preferred = profile.fields.get("preferred_resolutions");
            if preferred.is_some_and(is_filled_list) {
                continue;
            }
            let qualities = profiles.sibling(&profile, "qualities").await?;
            let resolutions = qualities
                .filter(is_filled_list)
                .unwrap_or_else(|| json!(DEFAULT_RESOLUTIONS));
            let ranks = resolutions.as_array().into_iter().flatten();
            let ranks = ranks.filter_map(|r| RESOLUTIONS.iter().position(|known| r == known));
            let bounds = (ranks.clone().min(), ranks.max());
            if let (Some(min), Some(max)) = bounds {
                for (key, rank) in [("min_resolution", min), ("max_resolution", max)] {
                    let bound = profile.fields.entry(key);
                    bound.or_insert_with(|| RESOLUTIONS[rank].into());
                }
            }
            profile
                .fields
                .insert("preferred_resolutions".to_owned(), resolutions);
            let text = profile.render();
            profiles
                .update(&profile, "quality_standards = $2", [text])
                .await?;
        }
    }
    Ok(())
}

fn is_filled_list(value: &Value) -> bool {
    value.as_array().is_some_and(|list| !list.is_empty())
}

/// Marks every file in the trash as trashed while it was missing, so that
/// emptying the trash, which used to delete rows only, deletes none of them
/// from the library. One with a `trashed_path` was moved, so it is not missing.
///
/// A row the server finds neither in loses its file, so this also marks one
/// whose `trashed_path` is no path, which Elixir did not.
pub(super) async fn mark_existing_trashed_files_as_missing(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let trashed = Documents::new(ctx, "media_files", "metadata", "trashed_at IS NOT NULL");
    rewrite_in(trashed.or_empty(), |metadata| {
        let path = metadata.get("trashed_path").and_then(Value::as_str);
        let is_moved = path.is_some_and(|path| !path.is_empty());
        let marker = Value::Bool(true);
        !is_moved
            && metadata.insert("trashed_missing".to_owned(), marker) != Some(Value::Bool(true))
    })
    .await
}

/// Excludes recordings from a cinema in every quality profile that does not
/// say what it excludes.
pub(super) async fn backfill_excluded_sources(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let profiles = Documents::new(ctx, "quality_profiles", "quality_standards", "TRUE");
    rewrite_in(profiles.or_empty(), |standards| {
        if standards.contains_key("excluded_sources") {
            return false;
        }
        let sources = json!(["CAM", "Telesync", "Telecine", "Screener", "Workprint"]);
        standards.insert("excluded_sources".to_owned(), sources);
        true
    })
    .await
}

/// As Elixir's `recreate_table` sent it, constraint names included.
const REBUILD_MEDIA_SERVER_CONFIGS: &str = r#"
CREATE TABLE "media_server_configs_new" ("id" TEXT PRIMARY KEY, "name" TEXT NOT NULL, "type" TEXT NOT NULL, "enabled" INTEGER DEFAULT true, "url" TEXT, "token" TEXT, "connection_settings" TEXT, "machine_identifier" TEXT, "connections" TEXT, "server_access_token" TEXT, "last_auth_error" TEXT, "last_auth_error_at" TEXT, "updated_by_id" TEXT CONSTRAINT "media_server_configs_new_updated_by_id_fkey" REFERENCES "users"("id") ON DELETE SET NULL, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO media_server_configs_new (id, name, type, enabled, url, token, connection_settings, machine_identifier, connections, server_access_token, last_auth_error, last_auth_error_at, updated_by_id, inserted_at, updated_at) SELECT id, name, type, enabled, url, token, connection_settings, machine_identifier, connections, server_access_token, last_auth_error, last_auth_error_at, updated_by_id, inserted_at, updated_at FROM media_server_configs;
DROP TABLE "media_server_configs";
ALTER TABLE "media_server_configs_new" RENAME TO "media_server_configs";
CREATE UNIQUE INDEX "media_server_configs_name_index" ON "media_server_configs" ("name");
CREATE INDEX "media_server_configs_enabled_index" ON "media_server_configs" ("enabled");
CREATE INDEX "media_server_configs_type_index" ON "media_server_configs" ("type");
CREATE INDEX "media_server_configs_machine_identifier_index" ON "media_server_configs" ("machine_identifier");
"#;

/// Allows a media server without a URL.
pub(super) async fn make_media_server_url_nullable(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let ddl = match ctx.backend {
        Backend::Sqlite => REBUILD_MEDIA_SERVER_CONFIGS,
        Backend::Postgres => "ALTER TABLE media_server_configs ALTER COLUMN url DROP NOT NULL",
    };
    rebuild(ctx.txn, "media_server_configs", ddl).await
}

/// Makes the oldest monitored library of each kind its default, unless there
/// is one.
pub(super) async fn backfill_default_library_flags(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    for (flag, kind) in [
        ("default_for_movies", "movies"),
        ("default_for_series", "series"),
    ] {
        ctx.txn
            .execute_unprepared(&format!(
                "UPDATE library_paths SET {flag} = true WHERE id = (\
                   SELECT id FROM library_paths WHERE type IN ('{kind}', 'mixed') \
                   AND monitored = true AND (disabled = false OR disabled IS NULL) \
                   ORDER BY inserted_at, id LIMIT 1) \
                 AND NOT EXISTS (SELECT 1 FROM library_paths WHERE {flag} = true)"
            ))
            .await?;
    }
    Ok(())
}
