//! Rewrites the ids of `import_candidates` that Elixir mydia stored raw.
//!
//! Its migration `20260830143721`, new in 0.14, moved the unmatched files of a
//! SQLite database to this table with the 16 bytes of each new id where every
//! other id is hyphenated text. Reading one fails, and with it the import page.
//! Nothing refers to a candidate by its id: there is no foreign key, and the
//! jobs name the library.

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbBackend, DbErr};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261224020000_rewrite_raw_import_candidate_ids".to_owned(),
        migration: Box::new(RewriteRawIds),
    }]
}

struct RewriteRawIds;

impl MigrationName for RewriteRawIds {
    fn name(&self) -> &'static str {
        "rewrite_raw_import_candidate_ids"
    }
}

/// The bytes are in a text, which may be no UTF-8 and may hold a zero, where
/// `length` and `substr` of a text end: only `hex` and blobs see all of them.
const REWRITE: &str = "
    UPDATE import_candidates SET id = lower(
        substr(hex(id), 1, 8) || '-' || substr(hex(id), 9, 4) || '-' ||
        substr(hex(id), 13, 4) || '-' || substr(hex(id), 17, 4) || '-' || substr(hex(id), 21))
    WHERE length(CAST(id AS BLOB)) = 16";

#[async_trait::async_trait]
impl MigrationTrait for RewriteRawIds {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        if conn.get_database_backend() != DbBackend::Sqlite {
            return Ok(());
        }
        let rewritten = conn.execute_unprepared(REWRITE).await?.rows_affected();
        if rewritten > 0 {
            tracing::warn!(rewritten, "Rewrote raw ids in import_candidates as text");
        }
        Ok(())
    }
}
