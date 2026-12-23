//! Rebuilding a SQLite table without destroying the rows that reference it.

use std::collections::BTreeMap;

use mydia_db::DbError;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};

use crate::StepError;

/// Tables to the tables that reference them, without self-references.
type Children = BTreeMap<String, Vec<String>>;

/// Runs `ddl` with every table that references `table` emptied, then restored.
///
/// SQLite cannot change a column's type, nullability or constraints, so a
/// migration doing that creates a replacement, copies the rows, drops the
/// original and renames. With foreign keys on, which cannot change inside a
/// transaction, that `DROP TABLE` deletes the rows first and fires the
/// foreign key actions: `CASCADE` children lose their rows, `SET NULL`
/// children their reference, and any other child aborts it. Emptying the
/// children first covers all three.
///
/// On Postgres this only runs `ddl`, which never needs to drop the table.
///
/// The restore is `INSERT INTO child SELECT * FROM snapshot`, so it assumes
/// that, among the tables referencing `table` directly or not:
///
/// - `ddl` alters none, as the snapshots have the columns from before it;
/// - none has a `GENERATED` column, which cannot be inserted into;
/// - none references itself, as its rows go back in no particular order.
///
/// Each fails the step rather than losing data. The snapshots double those
/// tables on disk until the step commits, which can fill it (`SQLITE_FULL`).
pub async fn rebuild(txn: &DatabaseTransaction, table: &str, ddl: &str) -> Result<(), StepError> {
    if txn.get_database_backend() != DbBackend::Sqlite {
        txn.execute_unprepared(ddl).await?;
        return Ok(());
    }
    let children = children_deepest_first(txn, table).await?;

    for child in &children {
        execute(
            txn,
            format!(
                r#"CREATE TABLE "{}" AS SELECT * FROM "{child}""#,
                snapshot(child)
            ),
        )
        .await?;
    }
    for child in &children {
        execute(txn, format!(r#"DELETE FROM "{child}""#)).await?;
    }

    txn.execute_unprepared(ddl).await?;

    for child in children.iter().rev() {
        execute(
            txn,
            format!(
                r#"INSERT INTO "{child}" SELECT * FROM "{}""#,
                snapshot(child)
            ),
        )
        .await?;
    }
    check_foreign_keys(txn, table, &children).await?;
    for child in &children {
        execute(txn, format!(r#"DROP TABLE "{}""#, snapshot(child))).await?;
    }
    Ok(())
}

fn snapshot(child: &str) -> String {
    format!("__mydia_fk_snap_{child}")
}

async fn execute(txn: &DatabaseTransaction, sql: String) -> Result<(), StepError> {
    txn.execute_unprepared(&sql).await?;
    Ok(())
}

/// Checks only the tables the rebuild touched. The whole database may hold
/// older orphans elsewhere, which are not this rebuild's fault.
async fn check_foreign_keys(
    txn: &DatabaseTransaction,
    table: &str,
    children: &[String],
) -> Result<(), StepError> {
    let mut tables = Vec::new();
    for touched in std::iter::once(table).chain(children.iter().map(String::as_str)) {
        let sql = format!(r#"PRAGMA foreign_key_check("{touched}")"#);
        let violation = txn
            .query_one_raw(Statement::from_string(DbBackend::Sqlite, sql))
            .await?;
        if violation.is_some() {
            tables.push(touched.to_owned());
        }
    }
    if tables.is_empty() {
        Ok(())
    } else {
        Err(StepError::ForeignKeyViolations { tables })
    }
}

/// Every table that references `table`, directly or not, each before the
/// tables it references. Emptied in this order no action fires, and restored
/// in the reverse order every row finds its parent.
async fn children_deepest_first(
    txn: &DatabaseTransaction,
    table: &str,
) -> Result<Vec<String>, StepError> {
    let graph = direct_children(txn).await?;
    let mut ordered = Vec::new();
    collect(&graph, &mut vec![table.to_owned()], &mut ordered)?;
    Ok(ordered)
}

/// Appends the descendants of the last table in `path` to `ordered`.
fn collect(
    graph: &Children,
    path: &mut Vec<String>,
    ordered: &mut Vec<String>,
) -> Result<(), StepError> {
    let children = path.last().and_then(|table| graph.get(table));
    for child in children.into_iter().flatten() {
        let in_path = path.contains(child);
        if !in_path && ordered.contains(child) {
            continue;
        }
        path.push(child.clone());
        if in_path {
            return Err(StepError::ForeignKeyCycle { path: path.clone() });
        }
        collect(graph, path, ordered)?;
        path.pop();
        ordered.push(child.clone());
    }
    Ok(())
}

async fn direct_children(txn: &DatabaseTransaction) -> Result<Children, StepError> {
    let rows = txn
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT DISTINCT fk.\"table\", t.name FROM sqlite_master AS t \
             JOIN pragma_foreign_key_list(t.name) AS fk \
             WHERE t.type = 'table' AND t.name NOT LIKE 'sqlite_%' AND fk.\"table\" <> t.name",
        ))
        .await?;
    let mut graph = Children::new();
    for row in rows {
        let parent: String = row.try_get_by_index(0).map_err(DbError::Query)?;
        let child: String = row.try_get_by_index(1).map_err(DbError::Query)?;
        graph.entry(parent).or_default().push(child);
    }
    Ok(graph)
}
