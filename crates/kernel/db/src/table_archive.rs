//! Dumps database tables to NDJSON (`Mydia.Release.TableArchive`), so data can
//! be recovered after a destructive migration.
//!
//! One JSON object per line, keyed by column name. Empty tables are skipped
//! and write no file. Files are written durably (temp file, fsync, rename,
//! directory fsync) because the archive is the only copy left once a migration
//! drops the source tables.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use base64::Engine as _;
use sea_orm::sqlx::Row as _;
use sea_orm::sqlx::TypeInfo as _;
use sea_orm::sqlx::ValueRef as _;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde_json::{Map, Value, json};

/// Why archiving failed.
#[derive(Debug, thiserror::Error)]
pub enum TableArchiveError {
    #[error("cannot create archive directory: {0}")]
    Directory(String),
    #[error("{table}: {reason}")]
    Table { table: String, reason: String },
}

/// The NDJSON file a table is archived to.
pub fn table_path(dir: &Path, table: &str) -> PathBuf {
    dir.join(format!("{table}.ndjson"))
}

/// Archives each table in `tables` into `dir`, returning row counts per table
/// (`archive_tables/3`). Returns an error without writing further files if any
/// table fails; callers inside a migration must abort rather than drop.
///
/// `conn` may be a transaction, whose uncommitted rows are then archived.
pub async fn archive_tables<C: ConnectionTrait>(
    conn: &C,
    tables: &[&str],
    dir: &Path,
) -> Result<BTreeMap<String, u64>, TableArchiveError> {
    std::fs::create_dir_all(dir).map_err(|e| TableArchiveError::Directory(e.to_string()))?;
    let mut counts = BTreeMap::new();
    for table in tables {
        let count =
            archive_table(conn, table, dir)
                .await
                .map_err(|reason| TableArchiveError::Table {
                    table: (*table).to_owned(),
                    reason,
                })?;
        counts.insert((*table).to_owned(), count);
    }
    Ok(counts)
}

async fn archive_table<C: ConnectionTrait>(
    conn: &C,
    table: &str,
    dir: &Path,
) -> Result<u64, String> {
    let (columns, rows) = fetch_rows(conn, table).await?;
    if rows.is_empty() {
        tracing::info!("[TableArchive] {table}: empty, nothing archived");
        return Ok(0);
    }
    let mut lines = Vec::with_capacity(rows.len());
    for row in &rows {
        let mut object = Map::with_capacity(columns.len());
        for (column, value) in columns.iter().zip(row) {
            object.insert(column.clone(), value.clone());
        }
        lines.push(
            serde_json::to_string(&Value::Object(object))
                .map_err(|e| format!("cannot encode row: {e}"))?,
        );
    }
    let mut contents = lines.join("\n");
    contents.push('\n');
    let path = table_path(dir, table);
    write_durably(dir, &path, contents.as_bytes())
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let count = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    tracing::info!(
        "[TableArchive] {table}: archived {count} rows to {}",
        path.display()
    );
    Ok(count)
}

async fn fetch_rows<C: ConnectionTrait>(
    conn: &C,
    table: &str,
) -> Result<(Vec<String>, Vec<Vec<Value>>), String> {
    let backend = conn.get_database_backend();
    let sql = format!("SELECT * FROM \"{}\"", table.replace('"', "\"\""));
    let rows = conn
        .query_all_raw(Statement::from_string(backend, sql))
        .await
        .map_err(|e| e.to_string())?;
    let mut columns = Vec::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        match backend {
            DbBackend::Sqlite => {
                let row = row.try_as_sqlite_row().ok_or("not a SQLite row")?;
                columns = column_names(row.columns());
                out.push(
                    (0..columns.len())
                        .map(|index| sqlite_value(row, index))
                        .collect::<Result<_, _>>()?,
                );
            }
            DbBackend::Postgres => {
                let row = row.try_as_pg_row().ok_or("not a PostgreSQL row")?;
                columns = column_names(row.columns());
                out.push(
                    (0..columns.len())
                        .map(|index| postgres_value(row, index))
                        .collect::<Result<_, _>>()?,
                );
            }
            other => return Err(format!("unsupported database backend: {other:?}")),
        }
    }
    Ok((columns, out))
}

fn column_names<C: sea_orm::sqlx::Column>(columns: &[C]) -> Vec<String> {
    columns
        .iter()
        .map(|column| column.name().to_owned())
        .collect()
}

fn sqlite_value(row: &sea_orm::sqlx::sqlite::SqliteRow, index: usize) -> Result<Value, String> {
    let raw = row.try_get_raw(index).map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Ok(Value::Null);
    }
    let type_name = raw.type_info().name().to_ascii_uppercase();
    match type_name.as_str() {
        "INTEGER" | "INT" | "BIGINT" | "TINYINT" | "SMALLINT" => row
            .try_get::<i64, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "REAL" | "FLOAT" | "DOUBLE" => row
            .try_get::<f64, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        // Text need not be UTF-8.
        "TEXT" | "BLOB" => row
            .try_get::<Vec<u8>, _>(index)
            .map(|bytes| encodable_binary(&bytes))
            .map_err(|e| e.to_string()),
        _ => {
            // SQLite is dynamically typed: try the common representations.
            if let Ok(n) = row.try_get::<i64, _>(index) {
                return Ok(json!(n));
            }
            if let Ok(n) = row.try_get::<f64, _>(index) {
                return Ok(json!(n));
            }
            if let Ok(text) = row.try_get::<String, _>(index) {
                return Ok(Value::String(text));
            }
            row.try_get::<Vec<u8>, _>(index)
                .map(|bytes| encodable_binary(&bytes))
                .map_err(|e| e.to_string())
        }
    }
}

fn postgres_value(row: &sea_orm::sqlx::postgres::PgRow, index: usize) -> Result<Value, String> {
    let raw = row.try_get_raw(index).map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Ok(Value::Null);
    }
    let type_name = raw.type_info().name().to_ascii_uppercase();
    match type_name.as_str() {
        "BOOL" => row
            .try_get::<bool, _>(index)
            .map(|b| json!(b))
            .map_err(|e| e.to_string()),
        "INT2" => row
            .try_get::<i16, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "INT4" => row
            .try_get::<i32, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "INT8" => row
            .try_get::<i64, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "FLOAT8" => row
            .try_get::<f64, _>(index)
            .map(|n| json!(n))
            .map_err(|e| e.to_string()),
        "BYTEA" => row
            .try_get::<Vec<u8>, _>(index)
            .map(|bytes| encodable_binary(&bytes))
            .map_err(|e| e.to_string()),
        "TIMESTAMP" => row
            .try_get::<chrono::NaiveDateTime, _>(index)
            .map(|dt| Value::String(dt.format("%Y-%m-%dT%H:%M:%S%.f").to_string()))
            .map_err(|e| e.to_string()),
        "TIMESTAMPTZ" => row
            .try_get::<chrono::DateTime<chrono::Utc>, _>(index)
            .map(|dt| Value::String(dt.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)))
            .map_err(|e| e.to_string()),
        "DATE" => row
            .try_get::<chrono::NaiveDate, _>(index)
            .map(|date| Value::String(date.format("%Y-%m-%d").to_string()))
            .map_err(|e| e.to_string()),
        "TIME" => row
            .try_get::<chrono::NaiveTime, _>(index)
            .map(|time| Value::String(time.format("%H:%M:%S%.f").to_string()))
            .map_err(|e| e.to_string()),
        "JSON" | "JSONB" => row.try_get::<Value, _>(index).map_err(|e| e.to_string()),
        "UUID" => row
            .try_get::<uuid::Uuid, _>(index)
            .map(|id| Value::String(id.to_string()))
            .map_err(|e| e.to_string()),
        "TEXT[]" | "VARCHAR[]" => row
            .try_get::<Vec<Option<String>>, _>(index)
            .map(|items| json!(items))
            .map_err(|e| e.to_string()),
        // TEXT, VARCHAR and other textual types.
        _ => {
            if let Ok(text) = row.try_get::<String, _>(index) {
                return Ok(Value::String(text));
            }
            if let Ok(bytes) = row.try_get::<Vec<u8>, _>(index) {
                return Ok(encodable_binary(&bytes));
            }
            row.try_get::<i64, _>(index)
                .map(|n| json!(n))
                .map_err(|e| e.to_string())
        }
    }
}

/// `TableArchive.encodable/1` for binary values: valid UTF-8 stays text, a raw
/// 16-byte binary becomes a canonical UUID string, anything else Base64.
fn encodable_binary(bytes: &[u8]) -> Value {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Value::String(text.to_owned());
    }
    if bytes.len() == 16 {
        return Value::String(format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
            bytes[8],
            bytes[9],
            bytes[10],
            bytes[11],
            bytes[12],
            bytes[13],
            bytes[14],
            bytes[15]
        ));
    }
    Value::String(base64::engine::general_purpose::STANDARD.encode(bytes))
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn write_durably(dir: &Path, path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let file_name = path.file_name().map_or_else(
        || "table.ndjson".to_owned(),
        |n| n.to_string_lossy().into_owned(),
    );
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(".{file_name}.tmp-{}-{nonce}", std::process::id()));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(contents)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp_path, path)?;
        sync_dir(dir)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    result
}

/// Flushes `dir`'s entries. Windows cannot open a directory as a file
/// (`File::open` fails with access denied), and NTFS journals the rename
/// itself: there the flushed file is enough.
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)?.sync_all()
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use sea_orm::ConnectionTrait as _;

    use super::*;
    use crate::Backend;
    use crate::harness::{TestDb, backends};

    async fn setup() -> TestDb {
        let db = TestDb::empty(Backend::Sqlite).await;
        db.db()
            .conn()
            .execute_unprepared(
                "CREATE TABLE widgets (id TEXT PRIMARY KEY, name TEXT, qty INTEGER, \
                 price REAL, note TEXT, blob BLOB, nullable_col TEXT)",
            )
            .await
            .unwrap();
        db.db()
            .conn()
            .execute_unprepared(
                "INSERT INTO widgets VALUES \
                 ('1', 'Boards of Canada', 2, 9.5, NULL, X'00FF', NULL)",
            )
            .await
            .unwrap();
        db
    }

    #[tokio::test]
    async fn archives_rows_as_ndjson_and_skips_empty_tables() {
        let db = setup().await;
        db.db()
            .conn()
            .execute_unprepared("CREATE TABLE empty_one (id INTEGER)")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let counts = archive_tables(
            db.db().conn(),
            &["widgets", "empty_one", "missing_table"],
            dir.path(),
        )
        .await
        .err()
        .unwrap();
        // A missing table aborts with its name, after archiving the earlier ones.
        assert!(
            matches!(counts, TableArchiveError::Table { table, .. } if table == "missing_table")
        );
        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(files.contains(&"widgets.ndjson".to_owned()), "{files:?}");
        assert!(!files.contains(&"empty_one.ndjson".to_owned()), "{files:?}");
        let contents = std::fs::read_to_string(dir.path().join("widgets.ndjson")).unwrap();
        let line = contents.lines().next().unwrap();
        let row: Value = serde_json::from_str(line).unwrap();
        assert_eq!(row["id"], "1");
        assert_eq!(row["name"], "Boards of Canada");
        assert_eq!(row["qty"], 2);
        assert_eq!(row["price"], 9.5);
        assert!(row["note"].is_null());
        assert!(row["nullable_col"].is_null());
        // Invalid UTF-8 binary is Base64 encoded (Elixir's encodable rules).
        assert_eq!(row["blob"], "AP8=");

        // Archiving a single table succeeds and returns its row count.
        let dir = tempfile::tempdir().unwrap();
        let counts = archive_tables(db.db().conn(), &["widgets"], dir.path())
            .await
            .unwrap();
        assert_eq!(counts.get("widgets"), Some(&1));
        assert_eq!(
            std::fs::read_to_string(table_path(dir.path(), "widgets"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        // No temporary files are left behind.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[tokio::test]
    async fn archives_inside_a_transaction() {
        for backend in backends() {
            let db = TestDb::empty(backend).await;
            db.db()
                .conn()
                .execute_unprepared("CREATE TABLE widgets (id TEXT PRIMARY KEY, qty INTEGER)")
                .await
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let target = dir.path().to_path_buf();
            let counts = db
                .db()
                .write_txn(move |txn| {
                    Box::pin(async move {
                        txn.execute_unprepared("INSERT INTO widgets VALUES ('uncommitted', 3)")
                            .await?;
                        Ok(archive_tables(txn, &["widgets"], &target).await.unwrap())
                    })
                })
                .await
                .unwrap();
            assert_eq!(counts.get("widgets"), Some(&1), "{backend:?}");
            let contents = std::fs::read_to_string(table_path(dir.path(), "widgets")).unwrap();
            let row: Value = serde_json::from_str(contents.trim_end()).unwrap();
            assert_eq!(row, json!({"id": "uncommitted", "qty": 3}), "{backend:?}");
        }
    }

    /// The columns of the tables an old Elixir database has archived.
    #[tokio::test]
    async fn archives_the_types_elixir_uses() {
        let id = "0b9e8a52-3c1d-4f6a-8e7b-1d2c3b4a5968";
        for backend in backends() {
            let db = TestDb::empty(backend).await;
            let (types, genres) = match backend {
                Backend::Sqlite => (
                    "id TEXT, day TEXT, at TEXT, size INTEGER, place NUMERIC, seen INTEGER, \
                     genres TEXT, names TEXT",
                    r#"'["a","b, \"c\""]'"#,
                ),
                Backend::Postgres => (
                    "id uuid, day date, at timestamp(0), size bigint, place double precision, \
                     seen boolean, genres varchar(255)[], names text[]",
                    r#"ARRAY['a', 'b, "c"']"#,
                ),
            };
            for sql in [
                format!("CREATE TABLE widgets ({types})"),
                format!(
                    "INSERT INTO widgets VALUES ('{id}', '2025-06-01', '2025-06-01T12:00:00', \
                     5000000000, 1.5, true, {genres}, NULL)"
                ),
            ] {
                db.db().conn().execute_unprepared(&sql).await.unwrap();
            }
            let dir = tempfile::tempdir().unwrap();
            archive_tables(db.db().conn(), &["widgets"], dir.path())
                .await
                .unwrap();
            let contents = std::fs::read_to_string(table_path(dir.path(), "widgets")).unwrap();
            let row: Value = serde_json::from_str(contents.trim_end()).unwrap();
            let (seen, genres) = match backend {
                Backend::Sqlite => (json!(1), json!(r#"["a","b, \"c\""]"#)),
                Backend::Postgres => (json!(true), json!(["a", "b, \"c\""])),
            };
            assert_eq!(
                row,
                json!({
                    "id": id, "day": "2025-06-01", "at": "2025-06-01T12:00:00",
                    "size": 5_000_000_000_i64, "place": 1.5, "seen": seen, "genres": genres,
                    "names": null,
                }),
                "{backend:?}"
            );
        }
    }

    #[tokio::test]
    async fn text_that_is_not_utf_8_is_archived_as_base64() {
        let db = setup().await;
        db.db()
            .conn()
            .execute_unprepared("UPDATE widgets SET name = CAST(X'6C6FFF' AS TEXT)")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        archive_tables(db.db().conn(), &["widgets"], dir.path())
            .await
            .unwrap();
        let contents = std::fs::read_to_string(table_path(dir.path(), "widgets")).unwrap();
        let row: Value = serde_json::from_str(contents.trim_end()).unwrap();
        assert_eq!(row["name"], "bG//");
    }

    #[test]
    fn encodable_binary_matches_elixir_rules() {
        assert_eq!(encodable_binary(b"hello"), json!("hello"));
        assert_eq!(
            encodable_binary(&[
                0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0xff, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
                0x0e, 0x0f
            ]),
            json!("01020304-0506-0708-ff09-0a0b0c0d0e0f")
        );
        assert_eq!(encodable_binary(&[0xff, 0xfe]), json!("//4="));
    }
}
