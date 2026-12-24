//! Lets `users.role` hold every role on databases from before 0.4.
//!
//! Those releases created `users` on SQLite with a `CHECK` that does not know
//! `guest`. Elixir mydia added the role in 0.4 but its last release no longer
//! changes the old table, so a database that skipped the releases between
//! refuses every guest, among them each new account of a single sign-on.

use mydia_db::Migration;
use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement};
use sea_orm_migration::{MigrationName, MigrationTrait, SchemaManager};

pub fn migrations() -> Vec<Migration> {
    vec![Migration {
        name: "20261224030000_allow_guest_role".to_owned(),
        migration: Box::new(AllowGuestRole),
    }]
}

struct AllowGuestRole;

impl MigrationName for AllowGuestRole {
    fn name(&self) -> &'static str {
        "allow_guest_role"
    }
}

/// The `CHECK` as the old releases wrote it.
const REFUSES_GUESTS: &str = "SELECT 1 FROM sqlite_master \
     WHERE type = 'table' AND name = 'users' \
     AND sql LIKE '%CHECK(role IN (''admin'', ''user'', ''readonly''))%'";

/// Replaces the column and with it its `CHECK`. The table stays: dropping it
/// would delete every row that references a user.
const REPLACE_COLUMN: [&str; 4] = [
    "ALTER TABLE users ADD COLUMN new_role TEXT DEFAULT 'user' NOT NULL",
    "UPDATE users SET new_role = role",
    "ALTER TABLE users DROP COLUMN role",
    "ALTER TABLE users RENAME COLUMN new_role TO role",
];

#[async_trait::async_trait]
impl MigrationTrait for AllowGuestRole {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let conn = manager.get_connection();
        if conn.get_database_backend() != DbBackend::Sqlite {
            return Ok(());
        }
        let find = Statement::from_string(DbBackend::Sqlite, REFUSES_GUESTS);
        if conn.query_one_raw(find).await?.is_none() {
            return Ok(());
        }
        for statement in REPLACE_COLUMN {
            conn.execute_unprepared(statement).await?;
        }
        tracing::info!("Replaced users.role, which could not hold the guest role");
        Ok(())
    }
}
