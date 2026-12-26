//! Backend-specific SQL fragments. Slices never write backend-specific SQL;
//! they call these helpers with the [`Backend`] of their [`crate::Db`].

use sea_orm::sea_query::Alias;
use sea_orm::sea_query::{Expr, LockBehavior, LockType, SelectStatement, SimpleExpr};
use sea_orm::{ConnectionTrait, DbBackend, DbErr, EntityTrait, QueryOrder, Value};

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

/// Orders a query by the order its rows were stored in: what Elixir returns
/// where its query has no `ORDER BY` (Ecto preloads among them), and so the
/// tie order of its stable sorts.
pub trait ScanOrder: QueryOrder + Sized {
    /// Appends `entity`'s stored order.
    ///
    /// - SQLite: `rowid`. A table scan or an index lookup by one value yields
    ///   rows in this order, and `VACUUM` keeps it. The tables have a `TEXT`
    ///   primary key, so it is not the id order.
    /// - Postgres: `inserted_at`, then `id`. An unordered query there has no
    ///   fixed order; this is the nearest one that is.
    #[must_use]
    fn order_by_stored<E: EntityTrait>(
        self,
        backend: Backend,
        entity: E,
        inserted_at: E::Column,
        id: E::Column,
    ) -> Self {
        match backend {
            Backend::Sqlite => {
                self.order_by_asc(SimpleExpr::from(Expr::col((entity, Alias::new("rowid")))))
            }
            Backend::Postgres => self.order_by_asc(inserted_at).order_by_asc(id),
        }
    }
}

impl<Q: QueryOrder> ScanOrder for Q {}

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

/// Serializes callers that pass the same `key` for the rest of the current
/// transaction (the jobs kernel's unique insert: "look for a duplicate, then
/// insert" must not race). Call it inside [`crate::Db::write_txn`] or a
/// caller's transaction; outside one it protects nothing on Postgres.
///
/// - SQLite: nothing to do. `write_txn` opens with `BEGIN IMMEDIATE`, which
///   already holds the database write lock until commit.
/// - Postgres: `SELECT pg_advisory_xact_lock($1)`, which waits for another
///   holder of the same key to commit or roll back. (Oban's Basic engine
///   uses `pg_try_advisory_xact_lock` and reports a conflict when the lock is
///   taken; waiting is stricter and never reports a duplicate that a rolled
///   back transaction never committed.)
pub async fn advisory_xact_lock<C: ConnectionTrait>(conn: &C, key: i64) -> Result<(), DbErr> {
    match conn.get_database_backend() {
        DbBackend::Postgres => conn
            .execute_raw(sea_orm::Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pg_advisory_xact_lock($1)",
                [Value::BigInt(Some(key))],
            ))
            .await
            .map(|_| ()),
        _ => Ok(()),
    }
}

/// Makes a `SELECT` skip rows another transaction has locked and lock the
/// rows it returns, for a queue fetch (`FOR UPDATE SKIP LOCKED`).
///
/// - SQLite: nothing; there is one writer at a time (`BEGIN IMMEDIATE` in
///   [`crate::Db::write_txn`]), so no other transaction holds row locks.
/// - Postgres: `FOR UPDATE SKIP LOCKED`.
pub fn lock_skip_locked(backend: Backend, select: &mut SelectStatement) {
    if backend == Backend::Postgres {
        select.lock_with_behavior(LockType::Update, LockBehavior::SkipLocked);
    }
}

/// Locks the rows `select` returns until the transaction ends, waiting for
/// other writers (`FOR UPDATE`).
///
/// - SQLite: no change; the write transaction already excludes other writers.
/// - Postgres: `FOR UPDATE`.
pub fn lock_rows(backend: Backend, select: &mut SelectStatement) {
    if backend == Backend::Postgres {
        select.lock(LockType::Update);
    }
}

/// `expr` (a timestamp column or bound timestamp value) in a form that
/// compares chronologically on `backend`.
///
/// - SQLite: `julianday(expr)`. Timestamps are text there, and Elixir
///   writes both `2026-01-01T00:00:00Z` (column defaults, `utc_datetime`) and
///   `2026-01-01T00:00:00.123456Z` (`utc_datetime_usec`) into one column, which
///   do not sort as text (`Z` sorts after `.`). Resolution is about 10 µs.
/// - Postgres: `expr` unchanged (native `timestamp`).
pub fn comparable_timestamp(backend: Backend, expr: impl Into<SimpleExpr>) -> SimpleExpr {
    match backend {
        Backend::Sqlite => Expr::cust_with_exprs("julianday(?)", [expr.into()]),
        Backend::Postgres => expr.into(),
    }
}

/// Whether the JSON object in `column` contains every top-level key of
/// `object` with an equal value (`column @> object`), Oban's unique check on
/// `args` and `meta`. Combine with [`json_contained_by`] for equality.
///
/// - SQLite: Oban's Lite engine's `json_contains` fragment: no key of the
///   object differs in type or value (`json_each`, `json_type`,
///   `json_extract`). Nested values compare as JSON text.
/// - Postgres: `column @> $1::jsonb`.
pub fn json_contains(
    backend: Backend,
    column: impl Into<SimpleExpr>,
    object: &serde_json::Value,
) -> SimpleExpr {
    let value = Expr::val(crate::types::JsonMap(object.clone()));
    match backend {
        Backend::Sqlite => sqlite_json_contains(column.into(), value),
        Backend::Postgres => Expr::cust_with_exprs("$1 @> $2", [column.into(), value]),
    }
}

/// Whether every top-level key of the JSON object in `column` is in
/// `object` with an equal value (`column <@ object`). See [`json_contains`].
pub fn json_contained_by(
    backend: Backend,
    column: impl Into<SimpleExpr>,
    object: &serde_json::Value,
) -> SimpleExpr {
    let value = Expr::val(crate::types::JsonMap(object.clone()));
    match backend {
        Backend::Sqlite => sqlite_json_contains(value, column.into()),
        Backend::Postgres => Expr::cust_with_exprs("$1 <@ $2", [column.into(), value]),
    }
}

/// `container` holds every top-level key of `object` with the same type and
/// value (Oban Lite's `json_contains(column, object)`).
fn sqlite_json_contains(container: SimpleExpr, object: SimpleExpr) -> SimpleExpr {
    Expr::cust_with_exprs(
        "NOT EXISTS (SELECT 1 FROM json_each(?) t \
         WHERE json_type(?, '$.\"' || t.key || '\"') IS NOT t.type \
         OR json_extract(?, '$.\"' || t.key || '\"') IS NOT t.value)",
        [object, container.clone(), container],
    )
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
