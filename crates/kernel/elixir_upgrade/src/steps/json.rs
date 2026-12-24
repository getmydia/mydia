//! Columns that hold a JSON object, as text or as `jsonb`: read in pages, and
//! changed row by row.

use std::collections::BTreeMap;

use mydia_db::{Backend, DbError};
use sea_orm::{ConnectionTrait, DbErr, QueryResult, Statement};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

use super::StepCtx;
use crate::StepError;

const PAGE: usize = 500;

/// Applies `change` to the object in `column` of every row of `table`, and
/// writes back those for which it returns true. The other rows are not
/// written at all.
///
/// Rows are read as [`Documents`] does. Every value `change` leaves alone
/// keeps its text, so numbers no Rust type holds survive. The exception is an
/// array: one that changed is written anew, whole.
pub(super) async fn rewrite(
    ctx: &StepCtx<'_>,
    table: &str,
    column: &str,
    change: impl FnMut(&mut Map<String, Value>) -> bool + Send,
) -> Result<(), StepError> {
    rewrite_in(Documents::new(ctx, table, column, "TRUE"), change).await
}

/// [`rewrite`] for the rows of `documents`.
pub(super) async fn rewrite_in(
    mut documents: Documents<'_>,
    mut change: impl FnMut(&mut Map<String, Value>) -> bool + Send,
) -> Result<(), StepError> {
    let Documents {
        ctx, table, column, ..
    } = documents;
    let value = match ctx.backend {
        Backend::Sqlite => "$2".to_owned(),
        Backend::Postgres => format!("CAST($2 AS {})", column_type(ctx, table, column).await?),
    };
    let set = format!("{column} = {value}");
    while let Some(page) = documents.next_page().await? {
        for mut document in page {
            // A repaired one is written in any case, or it stays unreadable.
            if change(&mut document.fields) || document.repaired {
                let text = document.render();
                documents.update(&document, &set, Some(text)).await?;
            }
        }
    }
    Ok(())
}

async fn column_type(ctx: &StepCtx<'_>, table: &str, column: &str) -> Result<String, StepError> {
    let sql = "SELECT format_type(atttypid, NULL) FROM pg_attribute \
               WHERE attrelid = CAST($1 AS regclass) AND attname = $2";
    let row = ctx
        .txn
        .query_one_raw(ctx.statement(sql, [table.into(), column.into()]))
        .await?
        .ok_or_else(|| DbErr::RecordNotFound(format!("column {table}.{column}")))?;
    Ok(row.try_get_by_index(0).map_err(DbError::Query)?)
}

/// A row whose column holds a JSON object.
pub(super) struct Document {
    pub fields: Map<String, Value>,
    text: String,
    key: String,
    /// For the log.
    id: String,
    /// Whether `fields` lacks something the column holds.
    repaired: bool,
}

impl Document {
    /// `fields` as JSON. Values that did not change keep their text.
    pub fn render(&self) -> String {
        render(&self.fields, &self.text)
    }
}

/// The rows of a table whose column holds a JSON object, a page at a time.
///
/// As in Elixir, a `jsonb` string holding the text of an object counts as that
/// object, and a row with anything else is passed over. Text that is not JSON
/// is also logged, with the row's id. So is JSON that Elixir reads and
/// `serde_json` does not: nested deeper than 128 levels, or with a number
/// beyond the range of a double, such as an integer of 310 digits.
///
/// The table needs an `id`, a `uuid` on PostgreSQL.
pub(super) struct Documents<'a> {
    ctx: &'a StepCtx<'a>,
    table: &'a str,
    column: &'a str,
    filter: &'a str,
    or_empty: bool,
    /// The key of the last row read.
    after: Option<String>,
}

impl<'a> Documents<'a> {
    /// Of the rows that match `filter`, an SQL condition.
    pub fn new(ctx: &'a StepCtx<'a>, table: &'a str, column: &'a str, filter: &'a str) -> Self {
        Self {
            ctx,
            table,
            column,
            filter,
            or_empty: false,
            after: None,
        }
    }

    /// Every row, one without a JSON object as an empty one: a step that writes
    /// it back replaces what was there, as in Elixir. Of an object that only
    /// Elixir reads, the members with a value `serde_json` cannot read are
    /// missing, and all of them when it cannot read a key. Both are logged with
    /// the row's id, unless the row held nothing.
    pub fn or_empty(self) -> Self {
        Self {
            or_empty: true,
            ..self
        }
    }

    /// `None` after the last page. A page can be empty before that.
    pub async fn next_page(&mut self) -> Result<Option<Vec<Document>>, StepError> {
        let rows = self.ctx.txn.query_all_raw(self.page_query()).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        let mut page = Vec::with_capacity(rows.len());
        for row in rows {
            let (key, document) = self.read(&row).map_err(DbError::Query)?;
            page.extend(document);
            self.after = Some(key);
        }
        Ok(Some(page))
    }

    fn page_query(&self) -> Statement {
        let (table, column, filter) = (self.table, self.column, self.filter);
        let (key, key_type) = self.key();
        let name = match self.ctx.backend {
            Backend::Sqlite => "quote(id)",
            Backend::Postgres => "CAST(id AS TEXT)",
        };
        let bytes = self.bytes(column);
        let (start, values) = match &self.after {
            None => (String::new(), vec![]),
            Some(after) => (
                format!("AND {key} > CAST($1 AS {key_type})"),
                vec![after.into()],
            ),
        };
        // Qualified, or PostgreSQL orders by the output column `id`, a text whose
        // order the collation decides.
        let sql = format!(
            "SELECT CAST({key} AS TEXT), {name}, {bytes} FROM {table} \
             WHERE ({filter}) {start} ORDER BY {table}.{key} LIMIT {PAGE}"
        );
        self.ctx.statement(&sql, values)
    }

    /// As bytes, because SQLite does not promise that text is UTF-8.
    /// `#>> '{}'` is the content of a JSON string and the text of the rest.
    fn bytes(&self, column: &str) -> String {
        match self.ctx.backend {
            Backend::Sqlite => format!("CAST({column} AS BLOB)"),
            Backend::Postgres => format!("convert_to(to_jsonb({column}) #>> '{{}}', 'UTF8')"),
        }
    }

    /// The JSON in another column of the document's row, if it holds any.
    pub async fn sibling(
        &self,
        document: &Document,
        column: &str,
    ) -> Result<Option<Value>, StepError> {
        let (key, key_type) = self.key();
        let (table, bytes) = (self.table, self.bytes(column));
        let sql = format!("SELECT {bytes} FROM {table} WHERE {key} = CAST($1 AS {key_type})");
        let query = self.ctx.statement(&sql, [document.key.as_str().into()]);
        let Some(row) = self.ctx.txn.query_one_raw(query).await? else {
            return Ok(None);
        };
        let bytes: Option<Vec<u8>> = row.try_get_by_index(0).map_err(DbError::Query)?;
        Ok(bytes.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    /// The row's key, and its document if it has one.
    fn read(&self, row: &QueryResult) -> Result<(String, Option<Document>), DbErr> {
        let key: String = row.try_get_by_index(0)?;
        let id: String = row.try_get_by_index(1)?;
        let bytes: Option<Vec<u8>> = row.try_get_by_index(2)?;
        let Some(bytes) = bytes.filter(|bytes| !bytes.is_empty()) else {
            let empty = self.or_empty.then(|| Document {
                fields: Map::new(),
                text: "{}".to_owned(),
                key: key.clone(),
                id,
                repaired: false,
            });
            return Ok((key, empty));
        };
        let text = String::from_utf8(bytes).map_err(|err| err.to_string());
        let value = text
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|text| serde_json::from_str(text).map_err(|err| err.to_string()));
        let (table, column) = (self.table, self.column);
        let (fields, repaired) = match value {
            Ok(Value::Object(fields)) => (fields, false),
            value if self.or_empty => {
                let error = value.err().unwrap_or_else(|| "not an object".to_owned());
                let message = "Dropped what cannot be read from a row's JSON";
                tracing::warn!(table, column, id, error, "{message}");
                (text.as_deref().map(readable).unwrap_or_default(), true)
            }
            Ok(_) => return Ok((key, None)),
            Err(error) => {
                let message = "Left a row with unreadable JSON as it is";
                tracing::warn!(table, column, id, error, "{message}");
                return Ok((key, None));
            }
        };
        let document = Document {
            fields,
            text: text.unwrap_or_default(),
            key: key.clone(),
            id,
            repaired,
        };
        Ok((key, Some(document)))
    }

    /// Logs what a step did not do for the document's row.
    pub fn warn(&self, document: &Document, message: &str) {
        let (table, column, id) = (self.table, self.column, &document.id);
        tracing::warn!(table, column, id, "{message}");
    }

    /// Runs `set`, the assignments of an `UPDATE`, on the document's row.
    /// `values` are its `$2`, `$3`, ...
    pub async fn update(
        &self,
        document: &Document,
        set: &str,
        values: impl IntoIterator<Item = String>,
    ) -> Result<(), StepError> {
        let (key, key_type) = self.key();
        let sql = format!(
            "UPDATE {} SET {set} WHERE {key} = CAST($1 AS {key_type})",
            self.table
        );
        let values = [document.key.as_str().into()]
            .into_iter()
            .chain(values.into_iter().map(Into::into));
        self.ctx
            .txn
            .execute_raw(self.ctx.statement(&sql, values))
            .await?;
        Ok(())
    }

    /// What identifies and orders the rows, and its type. SQLite accepts a
    /// null or blob `id`, so not that.
    fn key(&self) -> (&'static str, &'static str) {
        match self.ctx.backend {
            Backend::Sqlite => ("rowid", "INTEGER"),
            Backend::Postgres => ("id", "uuid"),
        }
    }
}

/// `fields` as JSON, with the text from `original` for each value that is
/// still the same: a [`Value`] rounds integers beyond 64 bits.
fn render(fields: &Map<String, Value>, original: &str) -> String {
    let originals: BTreeMap<String, &RawValue> = serde_json::from_str(original).unwrap_or_default();
    let members: Vec<String> = fields
        .iter()
        .map(|(key, value)| {
            let text = match (originals.get(key), value) {
                (Some(raw), _) if is_text_of(raw, value) => raw.get().to_owned(),
                (Some(raw), Value::Object(fields)) => render(fields, raw.get()),
                _ => value.to_string(),
            };
            format!("{}:{text}", Value::from(key.as_str()))
        })
        .collect();
    format!("{{{}}}", members.join(","))
}

/// The members of the object in `text` whose value can be read on its own.
/// None when a key cannot be read.
fn readable(text: &str) -> Map<String, Value> {
    let members: BTreeMap<String, &RawValue> = serde_json::from_str(text).unwrap_or_default();
    let readable = members.into_iter().filter_map(|(key, raw)| {
        // Inside something, because the depth of the whole is limited.
        let [value] = serde_json::from_str::<[Value; 1]>(&format!("[{}]", raw.get())).ok()?;
        Some((key, value))
    });
    readable.collect()
}

fn is_text_of(raw: &RawValue, value: &Value) -> bool {
    serde_json::from_str::<Value>(raw.get()).is_ok_and(|original| original == *value)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::OnceLock;

    use mydia_db::harness::{TestDb, backends};
    use serde_json::json;

    use super::*;
    use crate::Dirs;

    /// Pages continue after the last key, so they must come in the order of the
    /// key itself. An index gives that order; a sort is by something else.
    #[tokio::test]
    async fn pages_follow_the_primary_key() {
        for backend in backends() {
            let db = TestDb::migrated(backend).await;
            let plans = db.db().write_txn_with(move |txn| {
                Box::pin(async move {
                    let dirs = Dirs {
                        configured: None,
                        volume: None,
                        fallback: PathBuf::from("unused"),
                    };
                    let ctx = StepCtx {
                        txn,
                        backend,
                        now: chrono::Utc::now(),
                        dirs: &dirs,
                        written: &OnceLock::new(),
                    };
                    let (explain, after) = match backend {
                        Backend::Sqlite => ("EXPLAIN QUERY PLAN", "7"),
                        Backend::Postgres => {
                            // The table is empty, so the planner would not bother.
                            txn.execute_unprepared(
                                "SET LOCAL enable_seqscan = off; SET LOCAL enable_bitmapscan = off",
                            )
                            .await?;
                            ("EXPLAIN", "5eed0000-0000-4000-8000-000000000001")
                        }
                    };
                    let mut documents = Documents::new(&ctx, "media_files", "metadata", "TRUE");
                    let mut plans = Vec::new();
                    for after in [None, Some(after.to_owned())] {
                        documents.after = after;
                        let mut query = documents.page_query();
                        query.sql = format!("{explain} {}", query.sql);
                        let column = if backend == Backend::Sqlite { 3 } else { 0 };
                        let mut plan = String::new();
                        for row in txn.query_all_raw(query).await? {
                            let line: String = row.try_get_by_index(column)?;
                            plan.push_str(&line);
                            plan.push('\n');
                        }
                        plans.push(plan);
                    }
                    Ok::<_, StepError>(plans)
                })
            });
            for plan in plans.await.unwrap() {
                let sorts = ["Sort", "TEMP B-TREE"]
                    .iter()
                    .any(|sort| plan.contains(sort));
                assert!(!plan.is_empty() && !sorts, "{backend:?}: {plan}");
            }
        }
    }

    #[test]
    fn values_left_alone_keep_their_text() {
        let original = r#"{"big": 123456789012345678901234567890, "long": 0.12345678901234567890,
            "nested": {"big": 98765432109876543210987, "old": 1}, "gone": 1, "list": [1],
            "caf\u00e9": "\u00fcber \ud83c\udfac", "twice": 1, "twice": 2}"#;
        let mut fields: Map<String, Value> = serde_json::from_str(original).unwrap();
        fields.remove("gone");
        fields["list"] = json!(["a\"b", 1.0]);
        fields["nested"]["old"] = json!({"new": null});

        assert_eq!(
            render(&fields, original),
            r#"{"big":123456789012345678901234567890,"café":"\u00fcber \ud83c\udfac","#.to_owned()
                + r#""list":["a\"b",1.0],"long":0.12345678901234567890,"#
                + r#""nested":{"big":98765432109876543210987,"old":{"new":null}},"twice":2}"#
        );
    }
}
