//! Helpers the test files share.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a setup failure must fail the test"
)]

pub mod dump;

use mydia_db::Db;
use sea_orm::{ConnectionTrait, Statement, TryGetable};

/// The first column of every row `sql` returns.
pub async fn column<T: TryGetable>(db: &Db, sql: &str) -> Vec<T> {
    let conn = db.conn();
    conn.query_all_raw(Statement::from_string(conn.get_database_backend(), sql))
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
        .iter()
        .map(|row| row.try_get_by_index(0).unwrap())
        .collect()
}
