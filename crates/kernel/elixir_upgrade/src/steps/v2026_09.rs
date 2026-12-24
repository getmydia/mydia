//! The steps from September 2026 that a database from 0.14 or 0.15 needs,
//! except the one that moves Plex (`plex.rs`).

use std::sync::LazyLock;

use mydia_db::types::{DbUuid, NaiveSeconds, UtcSeconds};
use mydia_db::{Backend, DbError};
use regex::Regex;
use sea_orm::sea_query::{Alias, Expr, ExprTrait as _, OnConflict, Query};
use sea_orm::{ConnectionTrait as _, QueryResult, TransactionTrait as _};
use uuid::Uuid;

use super::v2026_10::drop_legacy_config_settings_category_check;
use super::{StepCtx, insert};
use crate::StepError;
use crate::rebuild::rebuild;

/// Names the accounts that single sign-on created without a username. One that
/// cannot be named stays as it is: this step must not stop the start.
pub(super) async fn backfill_usernames(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = "SELECT CAST(id AS TEXT), email, oidc_sub FROM users \
               WHERE username IS NULL OR trim(username) = ''";
    let (mut named, mut skipped) = (0, 0);
    for user in ctx.txn.query_all_raw(ctx.statement(sql, [])).await? {
        let id: String = user.try_get_by_index(0).map_err(DbError::Query)?;
        // On PostgreSQL a failed statement would otherwise end the whole step.
        let savepoint = ctx.txn.begin().await?;
        let user_ctx = StepCtx {
            txn: &savepoint,
            ..*ctx
        };
        match name_user(&user_ctx, &id, &user).await {
            Ok(true) => {
                savepoint.commit().await?;
                named += 1;
            }
            Ok(false) => {
                savepoint.rollback().await?;
                skipped += 1;
                tracing::warn!(table = "users", id, "Left a user without a usable name");
            }
            Err(error) => {
                savepoint.rollback().await?;
                skipped += 1;
                tracing::warn!(table = "users", id, %error, "Left a user without a name");
            }
        }
    }
    if named > 0 || skipped > 0 {
        tracing::info!(named, skipped, "Named the users without a username");
    }
    Ok(())
}

/// Elixir's `Accounts.claim_username/2`: false when there is no name to take.
async fn name_user(ctx: &StepCtx<'_>, id: &str, user: &QueryResult) -> Result<bool, StepError> {
    let email: Option<String> = user.try_get_by_index(1).map_err(DbError::Query)?;
    let subject: Option<String> = user.try_get_by_index(2).map_err(DbError::Query)?;
    let Some((source, slug)) = derive_username(email.as_deref(), subject.as_deref()) else {
        return Ok(false);
    };
    let taken = format!(
        "SELECT 1 FROM users WHERE id <> {} AND lower(username) = lower($2) LIMIT 1",
        ctx.id_parameter("$1")
    );
    for attempt in 1..=USERNAME_ATTEMPTS {
        let candidate = suffixed(&slug, attempt);
        let query = ctx.statement(&taken, [id.into(), candidate.as_str().into()]);
        if ctx.txn.query_one_raw(query).await?.is_some() {
            continue;
        }
        let update = Query::update()
            .table(Alias::new("users"))
            .value(Alias::new("username"), candidate)
            .value(Alias::new("username_source"), source)
            .value(Alias::new("updated_at"), UtcSeconds::new(ctx.now))
            .and_where(Expr::col(Alias::new("id")).eq(ctx.id(id)))
            .to_owned();
        ctx.txn.execute(&update).await?;
        return Ok(true);
    }
    Ok(false)
}

const USERNAME_ATTEMPTS: usize = 50;
const USERNAME_MIN: usize = 3;
const USERNAME_MAX: usize = 50;

/// Where a name comes from, and the name: the local part of the email, else
/// the start of the OIDC subject (which is ASCII by its specification).
fn derive_username(email: Option<&str>, subject: Option<&str>) -> Option<(&'static str, String)> {
    let local = email.and_then(|email| email.split('@').next());
    if let Some(slug) = local.and_then(slugify) {
        return Some(("email", slug));
    }
    let start: String = subject?.chars().take(8).collect();
    slugify(&format!("oidc-{start}")).map(|slug| ("sub", slug))
}

#[expect(
    clippy::expect_used,
    reason = "constant patterns, which the tests compile"
)]
fn pattern(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

static OTHER_CHARACTERS: LazyLock<Regex> = LazyLock::new(|| pattern("[^a-z0-9._-]+"));
static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| pattern("[-._]{2,}"));

fn slugify(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    let dashed = OTHER_CHARACTERS.replace_all(&lower, "-");
    let single = SEPARATORS.replace_all(&dashed, "-");
    // ASCII from here on.
    let mut slug = single.trim_matches(['-', '.', '_']).to_owned();
    slug.truncate(USERNAME_MAX);
    let slug = slug.trim_end_matches(['-', '.', '_']);
    (slug.len() >= USERNAME_MIN).then(|| slug.to_owned())
}

/// The name to try: the slug, then `slug-2`, `slug-3`, cut to fit.
fn suffixed(slug: &str, attempt: usize) -> String {
    if attempt == 1 {
        return slug.to_owned();
    }
    let suffix = format!("-{attempt}");
    let kept: String = slug.chars().take(USERNAME_MAX - suffix.len()).collect();
    kept + &suffix
}

/// As Elixir's `recreate_table` sent it, constraint names included.
const REBUILD_MEDIA_ITEMS: &str = r#"
CREATE TABLE "media_items_new" ("id" TEXT NOT NULL PRIMARY KEY, "type" TEXT NOT NULL, "title" TEXT NOT NULL, "original_title" TEXT, "year" INTEGER, "tmdb_id" INTEGER, "imdb_id" TEXT, "metadata" TEXT, "monitored" INTEGER DEFAULT true, "quality_profile_id" TEXT CONSTRAINT "media_items_new_quality_profile_id_fkey" REFERENCES "quality_profiles"("id") ON DELETE SET NULL, "category" TEXT, "category_override" INTEGER DEFAULT false NOT NULL, "seasons_refreshed_at" TEXT, "tvdb_id" INTEGER, "metadata_source" TEXT, "last_upgrade_check_at" TEXT, "library_path_id" TEXT CONSTRAINT "media_items_new_library_path_id_fkey" REFERENCES "library_paths"("id") ON DELETE SET NULL, "monitor_new_seasons" TEXT DEFAULT 'all', "season_order" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
INSERT INTO media_items_new (id, type, title, original_title, year, tmdb_id, imdb_id, metadata, monitored, quality_profile_id, category, category_override, seasons_refreshed_at, tvdb_id, metadata_source, last_upgrade_check_at, library_path_id, monitor_new_seasons, season_order, inserted_at, updated_at) SELECT id, type, title, original_title, year, tmdb_id, imdb_id, metadata, monitored, quality_profile_id, category, category_override, seasons_refreshed_at, tvdb_id, metadata_source, last_upgrade_check_at, library_path_id, monitor_new_seasons, season_order, inserted_at, updated_at FROM media_items;
DROP TABLE "media_items";
ALTER TABLE "media_items_new" RENAME TO "media_items";
CREATE INDEX "media_items_imdb_id_index" ON "media_items" ("imdb_id");
CREATE INDEX "media_items_title_index" ON "media_items" ("title");
CREATE INDEX "media_items_type_index" ON "media_items" ("type");
CREATE INDEX "media_items_quality_profile_id_index" ON "media_items" ("quality_profile_id");
CREATE INDEX "media_items_category_index" ON "media_items" ("category");
CREATE INDEX "media_items_last_upgrade_check_at_index" ON "media_items" ("last_upgrade_check_at");
CREATE INDEX "media_items_library_path_id_index" ON "media_items" ("library_path_id");
CREATE UNIQUE INDEX "media_items_type_tmdb_id_index" ON "media_items" ("type", "tmdb_id") WHERE tmdb_id IS NOT NULL;
CREATE UNIQUE INDEX "media_items_type_tvdb_id_index" ON "media_items" ("type", "tvdb_id") WHERE tvdb_id IS NOT NULL;
"#;

/// A column older than the rebuild, but in no release before it: databases that
/// skip a release have it by now, and Elixir's rebuild lost it for them, which
/// left every query of the library failing. No row has a value yet.
const KEEP_CONTENT_RATING_AGE: &str = r#"
ALTER TABLE "media_items" ADD COLUMN "content_rating_age" INTEGER;
CREATE INDEX "media_items_content_rating_age_index" ON "media_items" ("content_rating_age");
"#;

/// Drops the `UNIQUE` that the first SQLite databases declare on `tmdb_id`,
/// under which a movie and a show cannot have the same id.
pub(super) async fn drop_legacy_media_items_tmdb_inline_unique(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    if ctx.backend != Backend::Sqlite {
        return Ok(());
    }
    // Origin `u`: the index of a constraint, which has no name to drop.
    let sql = "SELECT 1 FROM pragma_index_list('media_items') AS i WHERE i.origin = 'u' \
               AND (SELECT group_concat(name) FROM pragma_index_info(i.name)) = 'tmdb_id'";
    let inline = ctx.txn.query_one_raw(ctx.statement(sql, [])).await?;
    if inline.is_none() {
        return Ok(());
    }
    let sql = "SELECT 1 FROM pragma_table_info('media_items') WHERE name = 'content_rating_age'";
    let rated = ctx.txn.query_one_raw(ctx.statement(sql, [])).await?;
    let mut script = REBUILD_MEDIA_ITEMS.to_owned();
    if rated.is_some() {
        script.push_str(KEEP_CONTENT_RATING_AGE);
    }
    rebuild(ctx.txn, "media_items", &script).await?;
    Ok(())
}

/// Moves the switch that turns remote access off to a setting. On is the
/// default and leaves none, so a value that is neither, which only SQLite can
/// hold, counts as off.
pub(super) async fn move_remote_access_enabled_to_config_settings(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let (off, unreadable) = match ctx.backend {
        Backend::Sqlite => ("enabled <> 1", "enabled NOT IN (0, 1)"),
        Backend::Postgres => ("NOT enabled", "false"),
    };
    // The oldest row is the one in use.
    let sql = format!(
        "SELECT CAST(id AS TEXT), {unreadable} FROM (SELECT id, enabled FROM remote_access_config \
         ORDER BY inserted_at ASC, id ASC LIMIT 1) AS config WHERE {off}"
    );
    if let Some(config) = ctx.txn.query_one_raw(ctx.statement(&sql, [])).await? {
        if config.try_get_by_index(1).map_err(DbError::Query)? {
            let id: String = config.try_get_by_index(0).map_err(DbError::Query)?;
            tracing::warn!(
                table = "remote_access_config",
                id,
                "Turned remote access off: cannot read whether it was on"
            );
        }
        // The oldest databases refuse this category until a later step. Elixir
        // failed on them.
        drop_legacy_config_settings_category_check(ctx).await?;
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
        let row = [
            DbUuid(Uuid::new_v4()).into(),
            "remote_access.enabled".into(),
            "false".into(),
            "remote_access".into(),
            now.into(),
            now.into(),
        ];
        let mut insert = insert("config_settings", columns, [row])?;
        insert.on_conflict(
            OnConflict::column(Alias::new("key"))
                .do_nothing()
                .to_owned(),
        );
        ctx.txn.execute(&insert).await?;
    }
    ctx.txn
        .execute_unprepared(r#"ALTER TABLE "remote_access_config" DROP COLUMN "enabled""#)
        .await?;
    Ok(())
}

/// Moves the list of subtitle languages to fetch to its new key, unless that
/// is set: the old key now means the language that plays.
pub(super) async fn move_subtitle_language_to_downloads(
    ctx: &StepCtx<'_>,
) -> Result<(), StepError> {
    let sql = "SELECT 1 FROM config_settings WHERE key = 'downloads.subtitle_language'";
    let destination = ctx.txn.query_one_raw(ctx.statement(sql, [])).await?;
    let change = if destination.is_some() {
        "DELETE FROM config_settings WHERE key = 'streaming.subtitle_language'"
    } else {
        "UPDATE config_settings SET key = 'downloads.subtitle_language', category = 'downloads' \
         WHERE key = 'streaming.subtitle_language'"
    };
    ctx.txn.execute_unprepared(change).await?;
    Ok(())
}

/// Adds the torrent's hash to the banned releases, known for those whose guid
/// is one.
pub(super) async fn add_info_hash_to_release_blacklist(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let (column_type, is_hash) = match ctx.backend {
        Backend::Sqlite => (
            "TEXT",
            "length(guid) = 40 AND guid NOT GLOB '*[^0-9a-fA-F]*'",
        ),
        Backend::Postgres => ("text", "guid ~ '^[0-9a-fA-F]{40}$'"),
    };
    ctx.txn
        .execute_unprepared(&format!(
            r#"ALTER TABLE "release_blacklist" ADD COLUMN "info_hash" {column_type};
               CREATE INDEX "release_blacklist_info_hash_index" ON "release_blacklist" ("info_hash");
               UPDATE release_blacklist SET info_hash = lower(guid) WHERE {is_hash};"#
        ))
        .await?;
    Ok(())
}

const SQLITE_PLUGIN_TABLES: &str = r#"
CREATE TABLE "plugin_instances" ("id" TEXT PRIMARY KEY, "plugin_config_id" TEXT CONSTRAINT "plugin_instances_plugin_config_id_fkey" REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" TEXT NOT NULL, "name" TEXT NOT NULL, "enabled" INTEGER DEFAULT true NOT NULL, "settings" TEXT, "approved_endpoints" TEXT, "remote_accounts" TEXT, "last_scheduled_at" TEXT, "schedule_failures" INTEGER DEFAULT 0 NOT NULL, "runtime_key" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
CREATE TABLE "plugin_account_links" ("id" TEXT PRIMARY KEY, "instance_id" TEXT NOT NULL CONSTRAINT "plugin_account_links_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE, "plugin_slug" TEXT NOT NULL, "user_id" TEXT CONSTRAINT "plugin_account_links_user_id_fkey" REFERENCES "users"("id") ON DELETE CASCADE, "role" TEXT DEFAULT 'user' NOT NULL, "source" TEXT DEFAULT 'user_flow' NOT NULL, "status" TEXT DEFAULT 'active' NOT NULL, "access_token" TEXT, "external_user_id" TEXT, "external_username" TEXT, "last_error" TEXT, "meta" TEXT, "inserted_at" TEXT NOT NULL, "updated_at" TEXT NOT NULL);
ALTER TABLE "plugin_kv" ADD COLUMN "instance_id" TEXT CONSTRAINT "plugin_kv_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE;
ALTER TABLE "plugin_logs" ADD COLUMN "instance_id" TEXT CONSTRAINT "plugin_logs_instance_id_fkey" REFERENCES "plugin_instances"("id") ON DELETE CASCADE;
"#;

const POSTGRES_PLUGIN_TABLES: &str = r#"
CREATE TABLE "plugin_instances" ("id" uuid, "plugin_config_id" uuid, CONSTRAINT "plugin_instances_plugin_config_id_fkey" FOREIGN KEY ("plugin_config_id") REFERENCES "plugin_configs"("id") ON DELETE CASCADE, "plugin_slug" text NOT NULL, "name" text NOT NULL, "enabled" boolean DEFAULT true NOT NULL, "settings" text, "approved_endpoints" text, "remote_accounts" text, "last_scheduled_at" timestamp, "schedule_failures" integer DEFAULT 0 NOT NULL, "runtime_key" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
CREATE TABLE "plugin_account_links" ("id" uuid, "instance_id" uuid NOT NULL, CONSTRAINT "plugin_account_links_instance_id_fkey" FOREIGN KEY ("instance_id") REFERENCES "plugin_instances"("id") ON DELETE CASCADE, "plugin_slug" text NOT NULL, "user_id" uuid, CONSTRAINT "plugin_account_links_user_id_fkey" FOREIGN KEY ("user_id") REFERENCES "users"("id") ON DELETE CASCADE, "role" text DEFAULT 'user' NOT NULL, "source" text DEFAULT 'user_flow' NOT NULL, "status" text DEFAULT 'active' NOT NULL, "access_token" text, "external_user_id" text, "external_username" text, "last_error" text, "meta" text, "inserted_at" timestamp NOT NULL, "updated_at" timestamp NOT NULL, PRIMARY KEY ("id"));
ALTER TABLE "plugin_kv" ADD COLUMN "instance_id" uuid, ADD CONSTRAINT "plugin_kv_instance_id_fkey" FOREIGN KEY ("instance_id") REFERENCES "plugin_instances"("id") ON DELETE CASCADE;
ALTER TABLE "plugin_logs" ADD COLUMN "instance_id" uuid, ADD CONSTRAINT "plugin_logs_instance_id_fkey" FOREIGN KEY ("instance_id") REFERENCES "plugin_instances"("id") ON DELETE CASCADE;
"#;

const PLUGIN_TABLE_INDEXES: &str = r#"
CREATE INDEX "plugin_instances_plugin_slug_index" ON "plugin_instances" ("plugin_slug");
CREATE INDEX "plugin_instances_plugin_config_id_index" ON "plugin_instances" ("plugin_config_id");
CREATE UNIQUE INDEX "plugin_instances_plugin_slug_runtime_key_index" ON "plugin_instances" ("plugin_slug", "runtime_key");
CREATE UNIQUE INDEX "plugin_account_links_instance_user_index" ON "plugin_account_links" ("instance_id", "user_id") WHERE user_id IS NOT NULL;
CREATE UNIQUE INDEX "plugin_account_links_instance_external_index" ON "plugin_account_links" ("instance_id", "external_user_id") WHERE role = 'user' AND external_user_id IS NOT NULL;
CREATE UNIQUE INDEX "plugin_account_links_instance_credential_index" ON "plugin_account_links" ("instance_id", "role") WHERE role IN ('owner', 'endpoint');
CREATE INDEX "plugin_account_links_plugin_slug_index" ON "plugin_account_links" ("plugin_slug");
CREATE INDEX "plugin_account_links_user_id_index" ON "plugin_account_links" ("user_id");
"#;

/// The instance of each stored entry and log line, then the user connections
/// as links. An external account that two users connected stays with the
/// first of them: a link's external id is unique.
const FILL_PLUGIN_TABLES: &str = "
UPDATE plugin_kv SET instance_id = (
  SELECT i.id FROM plugin_instances i WHERE i.plugin_config_id = plugin_kv.plugin_config_id
);
UPDATE plugin_logs SET instance_id = (
  SELECT i.id FROM plugin_instances i WHERE i.plugin_slug = plugin_logs.slug
);
INSERT INTO plugin_account_links
  (id, instance_id, plugin_slug, user_id, role, source, status, access_token,
   external_user_id, external_username, last_error, meta, inserted_at, updated_at)
SELECT c.id, i.id, c.plugin_slug, c.user_id, 'user', 'user_flow',
       CASE c.status WHEN 'connected' THEN 'active' ELSE c.status END,
       c.access_token,
       CASE WHEN c.external_user_id IS NOT NULL AND EXISTS (
              SELECT 1 FROM plugin_user_connections d
              WHERE d.plugin_config_id = c.plugin_config_id
                AND d.external_user_id = c.external_user_id
                AND (d.inserted_at < c.inserted_at
                     OR (d.inserted_at = c.inserted_at AND d.id < c.id))
            )
            THEN NULL ELSE c.external_user_id END,
       c.external_username, NULL, c.meta, c.inserted_at, c.updated_at
FROM plugin_user_connections c
JOIN plugin_instances i ON i.plugin_config_id = c.plugin_config_id;
";

const FINISH_PLUGIN_TABLES: &str = r#"
DROP INDEX IF EXISTS "plugin_kv_plugin_slug_key_index";
CREATE UNIQUE INDEX "plugin_kv_instance_id_key_index" ON "plugin_kv" ("instance_id", "key");
CREATE INDEX "plugin_logs_instance_id_inserted_at_index" ON "plugin_logs" ("instance_id", "inserted_at");
DROP TABLE IF EXISTS "plugin_user_connections";
"#;

/// Gives each plugin an instance, which its store, logs and account links
/// belong to from now on.
pub(super) async fn plugin_contract_1_5(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let tables = match ctx.backend {
        Backend::Sqlite => SQLITE_PLUGIN_TABLES,
        Backend::Postgres => POSTGRES_PLUGIN_TABLES,
    };
    ctx.txn.execute_unprepared(tables).await?;
    ctx.txn.execute_unprepared(PLUGIN_TABLE_INDEXES).await?;
    create_default_instances(ctx).await?;
    ctx.txn.execute_unprepared(FILL_PLUGIN_TABLES).await?;
    ctx.txn.execute_unprepared(FINISH_PLUGIN_TABLES).await?;
    Ok(())
}

async fn create_default_instances(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let columns = "plugin_config_id, plugin_slug, name, settings, last_scheduled_at, \
                   schedule_failures";
    let (id, now) = match ctx.backend {
        Backend::Sqlite => ("$2", "$3"),
        Backend::Postgres => ("CAST($2 AS uuid)", "CAST($3 AS timestamp)"),
    };
    // Copied in the database, so that `last_scheduled_at` keeps its text.
    let sql = format!(
        "INSERT INTO plugin_instances (id, {columns}, approved_endpoints, remote_accounts, \
         inserted_at, updated_at) \
         SELECT {id}, id, slug, name, settings, last_scheduled_at, \
         consecutive_schedule_failures, '[]', '[]', {now}, {now} \
         FROM plugin_configs WHERE slug = $1"
    );
    let now = ctx.micros();
    let slugs = "SELECT slug FROM plugin_configs";
    for plugin in ctx.txn.query_all_raw(ctx.statement(slugs, [])).await? {
        let slug: String = plugin.try_get_by_index(0).map_err(DbError::Query)?;
        let id = Uuid::new_v4().to_string();
        ctx.execute(&sql, [slug.into(), id.into(), now.as_str().into()])
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cut_to_fit_their_suffix() {
        let slug = "x".repeat(USERNAME_MAX);
        assert_eq!(suffixed(&slug, 1), slug);
        assert_eq!(suffixed(&slug, 50), format!("{}-50", "x".repeat(47)));
    }

    #[test]
    fn a_slug_has_no_separator_at_its_ends() {
        let cases = [
            ("_Ada.-_Finch-", Some("ada-finch")),
            ("Ünïcode name", Some("n-code-name")),
            ("a.b", Some("a.b")),
            ("a+", None),
            ("", None),
        ];
        for (text, slug) in cases {
            assert_eq!(slugify(text).as_deref(), slug, "{text}");
        }
        let cut = format!("{}.tail", "x".repeat(USERNAME_MAX - 1));
        assert_eq!(slugify(&cut), Some("x".repeat(USERNAME_MAX - 1)));
    }
}
