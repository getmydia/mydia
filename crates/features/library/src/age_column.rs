//! Puts back `media_items.content_rating_age` where Elixir mydia lost it.
//!
//! A SQLite database from before 24 November 2025 that Elixir upgraded to 0.21
//! without starting 0.15 has no such column: its migration `20260906003007`
//! rebuilt `media_items` without the column that `20260824141207`, released
//! after it, had just added. Every query of the library needs it.

use std::error::Error;

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbBackend, DbErr, QueryResult, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};
use serde_json::Value;
use uuid::Uuid;

use crate::match_media::min_age;

/// Items read at once: their metadata can be long.
const PAGE: usize = 500;

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261224010000_restore_content_rating_age".to_owned(),
        migration: Box::new(RestoreContentRatingAge),
    }]
}

struct RestoreContentRatingAge;

impl MigrationName for RestoreContentRatingAge {
    fn name(&self) -> &'static str {
        "restore_content_rating_age"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for RestoreContentRatingAge {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        if manager
            .has_column("media_items", "content_rating_age")
            .await?
        {
            return Ok(());
        }
        let conn = manager.get_connection();
        conn.execute_unprepared(
            r#"ALTER TABLE "media_items" ADD COLUMN "content_rating_age" INTEGER"#,
        )
        .await?;
        conn.execute_unprepared(
            r#"CREATE INDEX "media_items_content_rating_age_index" ON "media_items" ("content_rating_age")"#,
        )
        .await?;
        let filled = fill(conn).await?;
        tracing::warn!(
            filled,
            "Added the missing column media_items.content_rating_age"
        );
        Ok(())
    }
}

fn read_metadata(row: &QueryResult) -> Result<Value, Box<dyn Error>> {
    let text: String = row.try_get_by_index(1)?;
    Ok(serde_json::from_str(&text)?)
}

/// Sets the age of every item whose stored metadata has a known rating, and
/// returns how many. `updated_at` stays: the value is only derived.
async fn fill(conn: &impl ConnectionTrait) -> Result<usize, DbErr> {
    let backend = conn.get_database_backend();
    let id = match backend {
        DbBackend::Postgres => "CAST($1 AS uuid)",
        _ => "$1",
    };
    let page = format!(
        "SELECT CAST(id AS TEXT), metadata FROM media_items \
         WHERE id > {id} AND metadata IS NOT NULL ORDER BY id LIMIT {PAGE}"
    );
    let update = format!("UPDATE media_items SET content_rating_age = $2 WHERE id = {id}");
    let mut after = Uuid::nil().to_string();
    let mut filled = 0;
    loop {
        let read = Statement::from_sql_and_values(backend, &page, [after.as_str().into()]);
        let rows = conn.query_all_raw(read).await?;
        for row in &rows {
            after = row.try_get_by_index(0)?;
            let metadata = match read_metadata(row) {
                Ok(metadata) => metadata,
                Err(error) => {
                    let id = &after;
                    tracing::warn!(
                        table = "media_items",
                        id,
                        %error,
                        "Skipped the content rating of an item: cannot read its metadata"
                    );
                    continue;
                }
            };
            let rating = metadata.get("content_rating");
            if let Some(age) = min_age(rating.and_then(Value::as_str)) {
                let values = [after.as_str().into(), age.into()];
                conn.execute_raw(Statement::from_sql_and_values(backend, &update, values))
                    .await?;
                filled += 1;
            }
        }
        if rows.len() < PAGE {
            return Ok(filled);
        }
    }
}
