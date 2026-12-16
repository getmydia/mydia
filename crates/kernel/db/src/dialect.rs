//! Backend-specific SQL fragments. Slices never write backend-specific SQL;
//! they call these helpers with the [`Backend`] of their [`crate::Db`].

use sea_orm::sea_query::{Expr, SimpleExpr};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, Value};

use crate::Backend;

/// The text at `path` inside the JSON in `column`, or `NULL` when absent.
///
/// - SQLite: `json_extract(column, '$.a.b')` (JSON TEXT columns).
/// - Postgres: `(column::jsonb #>> '{a,b}')`. The cast accepts `text`,
///   `json` and `jsonb` columns alike: Elixir stores `map` fields such as
///   `media_items.metadata` as JSON text in a `text` column (its
///   `json_date_between/4` casts the same way). Text that is not JSON
///   makes the statement fail, as it does in Elixir.
///
/// The path is rendered as an escaped SQL literal, not bound, so an
/// expression index on the same call can be used by the planner. Keys that
/// are not plain identifiers are quoted (`$."c.d"`, `'{"c.d"}'`).
///
/// On SQLite a JSON number or boolean comes back as that type, not text;
/// compare against text only for string values.
pub fn json_text(backend: Backend, column: impl Into<SimpleExpr>, path: &[&str]) -> SimpleExpr {
    let (template, path) = match backend {
        Backend::Sqlite => ("json_extract(?, ?)", sqlite_path(path)),
        Backend::Postgres => ("($1::jsonb #>> $2)", postgres_path(path)),
    };
    Expr::cust_with_exprs(template, [column.into(), Expr::Constant(Value::from(path))])
}

/// The number at `path` inside the JSON in `column`, or `NULL` when absent
/// (Elixir's `json_extract_numeric`).
///
/// - SQLite: `json_extract(column, '$.a')`, which yields a JSON number as a
///   number (and a string as text, compared by SQLite's type rules).
/// - Postgres: `(column::jsonb #>> '{a}')::numeric`. A value that is not a
///   number makes the statement fail, as in Elixir.
pub fn json_number(backend: Backend, column: impl Into<SimpleExpr>, path: &[&str]) -> SimpleExpr {
    match backend {
        Backend::Sqlite => json_text(backend, column, path),
        Backend::Postgres => Expr::cust_with_exprs(
            "(($1::jsonb #>> $2)::numeric)",
            [
                column.into(),
                Expr::Constant(Value::from(postgres_path(path))),
            ],
        ),
    }
}

/// Serializes inserts into `table` with other callers of this function for
/// the rest of the current transaction, so a "count, then insert if none"
/// check cannot race. Call it first thing inside [`crate::Db::write_txn`].
///
/// - SQLite: nothing to do. `write_txn` opens with `BEGIN IMMEDIATE`, which
///   already holds the database write lock until commit.
/// - Postgres: `LOCK TABLE "table" IN SHARE ROW EXCLUSIVE MODE`. The mode
///   conflicts with itself and with every row write (`ROW EXCLUSIVE`), but not
///   with plain reads, so a second caller waits for the first to commit and
///   then sees its rows. A count inside the transaction alone would not
///   serialize two inserters under `READ COMMITTED`.
pub async fn lock_table_for_insert<C: ConnectionTrait>(conn: &C, table: &str) -> Result<(), DbErr> {
    match conn.get_database_backend() {
        DbBackend::Postgres => {
            let sql = format!(
                "LOCK TABLE \"{}\" IN SHARE ROW EXCLUSIVE MODE",
                table.replace('"', "\"\"")
            );
            conn.execute_unprepared(&sql).await.map(|_| ())
        }
        _ => Ok(()),
    }
}

/// The size in bytes of the database `db` is connected to.
///
/// - SQLite: the size of the main database file, found through
///   `pragma_database_list` (Elixir's status page stats the Repo's
///   `:database` path); 0 when the file is missing or in memory. The WAL
///   file is not counted.
/// - Postgres: `pg_database_size(current_database())`.
pub async fn database_size(db: &crate::Db) -> Result<u64, DbErr> {
    let conn = db.conn();
    let backend = conn.get_database_backend();
    match db.backend() {
        Backend::Sqlite => {
            let row = conn
                .query_one_raw(sea_orm::Statement::from_string(
                    backend,
                    "SELECT file FROM pragma_database_list WHERE name = 'main'",
                ))
                .await?;
            let file: Option<String> = match row {
                Some(row) => row.try_get_by_index(0)?,
                None => None,
            };
            let Some(file) = file.filter(|f| !f.is_empty()) else {
                return Ok(0);
            };
            Ok(tokio::fs::metadata(file).await.map_or(0, |m| m.len()))
        }
        Backend::Postgres => {
            let row = conn
                .query_one_raw(sea_orm::Statement::from_string(
                    backend,
                    "SELECT pg_database_size(current_database())",
                ))
                .await?
                .ok_or_else(|| DbErr::RecordNotFound("pg_database_size".to_owned()))?;
            let size: i64 = row.try_get_by_index(0)?;
            Ok(u64::try_from(size).unwrap_or(0))
        }
    }
}

fn is_plain(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `$.a.b`, with non-identifier keys as `."key"` (SQLite has no escape for
/// a `"` inside a quoted key; such keys are not supported).
fn sqlite_path(path: &[&str]) -> String {
    let mut out = String::from("$");
    for key in path {
        if is_plain(key) {
            out.push('.');
            out.push_str(key);
        } else {
            out.push_str(".\"");
            out.push_str(key);
            out.push('"');
        }
    }
    out
}

/// A Postgres `text[]` literal: `{a,b}`, non-identifier keys double-quoted
/// with `"` and `\` backslash-escaped.
fn postgres_path(path: &[&str]) -> String {
    let keys: Vec<String> = path
        .iter()
        .map(|key| {
            if is_plain(key) {
                (*key).to_owned()
            } else {
                format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
            }
        })
        .collect();
    format!("{{{}}}", keys.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_quote_non_identifier_keys() {
        assert_eq!(sqlite_path(&["a", "b_1"]), "$.a.b_1");
        assert_eq!(sqlite_path(&["it's", "c.d"]), r#"$."it's"."c.d""#);
        assert_eq!(postgres_path(&["a", "b_1"]), "{a,b_1}");
        assert_eq!(postgres_path(&["c,d", r#"q"\"#]), r#"{"c,d","q\"\\"}"#);
    }
}
