//! Lets the same subtitle belong to several files on databases from 0.5.
//!
//! 0.5.0 to 0.5.3 created `subtitles` on SQLite with `subtitle_hash` unique on
//! its own. Elixir mydia later made it unique per file by replacing an index,
//! which these tables do not have: the constraint is part of the table. Its
//! last release leaves them so, and refuses a subtitle that another file has.

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261224040000_scope_subtitle_hash_to_file".to_owned(),
        migration: Box::new(ScopeSubtitleHashToFile),
    }]
}

struct ScopeSubtitleHashToFile;

impl MigrationName for ScopeSubtitleHashToFile {
    fn name(&self) -> &'static str {
        "scope_subtitle_hash_to_file"
    }
}

/// The column as those releases wrote it, and without its constraint.
const UNIQUE_COLUMN: &str = "subtitle_hash TEXT NOT NULL UNIQUE";
const COLUMN: &str = "subtitle_hash TEXT NOT NULL";

const TABLE: &str = "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'subtitles'";
/// Without the indexes of constraints, which have no SQL.
const INDEXES_AND_TRIGGERS: &str = "SELECT sql FROM sqlite_master \
     WHERE tbl_name = 'subtitles' AND type IN ('index', 'trigger') AND sql IS NOT NULL \
     ORDER BY rowid";

#[async_trait::async_trait]
impl MigrationTrait for ScopeSubtitleHashToFile {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        if conn.get_database_backend() != DbBackend::Sqlite {
            return Ok(());
        }
        let table = texts(conn, TABLE).await?;
        let Some((_, columns)) = table
            .first()
            .filter(|sql| sql.contains(UNIQUE_COLUMN))
            .and_then(|sql| sql.split_once('('))
        else {
            return Ok(());
        };
        rebuild(conn, &columns.replacen(UNIQUE_COLUMN, COLUMN, 1)).await?;
        tracing::info!("Rebuilt the table subtitles, which refused one subtitle for two files");
        Ok(())
    }
}

/// Replaces the table by one with `columns`, the rest of its `CREATE TABLE`.
/// SQLite can drop neither the constraint nor a column that has one.
///
/// Dropping a table deletes or changes the rows that reference it. No table
/// references this one, in this schema or in any older one.
async fn rebuild(conn: &impl ConnectionTrait, columns: &str) -> Result<(), DbErr> {
    let indexes_and_triggers = texts(conn, INDEXES_AND_TRIGGERS).await?;
    // Until the commit, or a row without its media file could not be copied.
    // By then dropping the old table has settled it.
    conn.execute_unprepared("PRAGMA defer_foreign_keys = ON")
        .await?;
    conn.execute_unprepared(&format!("CREATE TABLE subtitles_new ({columns}"))
        .await?;
    for statement in [
        "INSERT INTO subtitles_new SELECT * FROM subtitles",
        "DROP TABLE subtitles",
        "ALTER TABLE subtitles_new RENAME TO subtitles",
    ] {
        conn.execute_unprepared(statement).await?;
    }
    for sql in indexes_and_triggers {
        conn.execute_unprepared(&sql).await?;
    }
    Ok(())
}

async fn texts(conn: &impl ConnectionTrait, sql: &str) -> Result<Vec<String>, DbErr> {
    let rows = conn
        .query_all_raw(Statement::from_string(DbBackend::Sqlite, sql))
        .await?;
    rows.iter().map(|row| row.try_get_by_index(0)).collect()
}
