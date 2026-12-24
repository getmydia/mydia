//! The whole content of a database as one JSON value: how the results of the
//! Elixir and the Rust upgrade are compared.
//!
//! ```json
//! {"schema": {"table": {"users": "CREATE TABLE ..."}, "index": {..}, ..},
//!  "rows": {"users": {"<id>": {"username": "..", ..}}, ..}}
//! ```
//!
//! What differs between two runs of the same upgrade is replaced, and as
//! little else as possible:
//!
//! - A version 4 UUID the starting database does not hold becomes
//!   `<new table n>`, `n` being the rank of the row it identifies among the
//!   table's new rows, so a reference to the wrong new row shows. Rows with the
//!   same content share a rank, and `dump` fails if one is referenced. One that
//!   identifies no row is `<new>`. An `id` of 32 hexadecimal digits without
//!   hyphens, which one migration writes, is `<new table n, no hyphens>`;
//!   elsewhere such digits may be a hash and stay, unless they are such an id.
//! - A time from 2026-12-01 to a day from now that the starting database does
//!   not hold becomes `<now 0000-00-00T00:00:00>`, which keeps its format; what
//!   follows it, such as a `Z`, stays behind it. PostgreSQL drops the zeros a
//!   fraction ends in, so any fraction is `.0` there. It prints none for a time
//!   that happens to have zero microseconds: about once in a million upgrades
//!   per step the comparison fails for that reason, and passes when repeated.
//! - A date without a time is replaced even when the starting database holds
//!   it, because it holds the day it was made.
//! - `schema_migrations.inserted_at` is left out, and the time in
//!   `error_tracker_meta`, a count of seconds, is `<now>`.
//! - Text holding a JSON object or array is `{"json": ..}`, so that key order
//!   does not matter but JSON in a `jsonb` column that should be text does.
//! - SQLite blobs are `{"blob": ..}`, and a blob holding a UUID shows it.
//! - An `import_candidates.id` that is the 16 bytes of a UUID, stored as text,
//!   is shown as that UUID in what Elixir made, and as `{"bytes": ..}` in what
//!   Rust made. Elixir's `split_import_candidates_from_media_files` writes such
//!   ids on SQLite. A query can read the bytes, but nothing that expects the
//!   text of a UUID accepts them, so a Rust step must not repeat them.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{TimeDelta, Utc};
use mydia_db::{Backend, Db};
use regex::{Captures, Regex};
use serde_json::{Map, Value, json};

use super::column;

/// Nothing in the fixtures but the upgrade itself is this recent.
const RECENT: &str = "2026-12-01";

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap()
}

static UUID: LazyLock<Regex> = LazyLock::new(|| {
    regex(r"\b[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\b")
});
static BARE_ID: LazyLock<Regex> = LazyLock::new(|| regex(r"^[0-9a-f]{32}$"));
/// A UUID, or 32 digits that may be one.
static ANY_ID: LazyLock<Regex> =
    LazyLock::new(|| regex(&format!(r"{}|\b[0-9a-f]{{32}}\b", UUID.as_str())));
static BLOB: LazyLock<Regex> = LazyLock::new(|| regex(r"X'([0-9A-Fa-f]{32})'"));
static TIME: LazyLock<Regex> =
    LazyLock::new(|| regex(r"\b\d{4}-\d\d-\d\d(?:[T ]\d\d:\d\d:\d\d(?:\.\d+)?)?"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| regex(r"\s+"));
/// What spaces mean something in, comments (in which a quote means nothing),
/// and spaces.
static SQL_SPACES: LazyLock<Regex> = LazyLock::new(|| {
    regex(r#"(?s)(?P<quoted>'[^']*'|"[^"]*")|(?P<comment>--[^\n]*(?:\n\s*)?|/\*.*?\*/)|\s+"#)
});

/// The ids and times a database holds before the upgrade.
pub struct KnownIds {
    held: HashSet<String>,
    /// A later time than this is not the time of the upgrade.
    latest: String,
}

impl KnownIds {
    /// Those in `sql`, the text of the database.
    pub fn in_sql(sql: &str) -> Self {
        let ids = ANY_ID.find_iter(sql).map(|id| id.as_str().to_owned());
        let blobs = BLOB.captures_iter(sql).map(|hex| hyphenated(&hex[1]));
        let times = TIME.find_iter(sql).map(|time| comparable(time.as_str()));
        let latest = Utc::now() + TimeDelta::days(1);
        Self {
            held: ids.chain(blobs).chain(times).collect(),
            latest: latest.format("%Y-%m-%dT%H:%M:%S").to_string(),
        }
    }

    fn is_new_time(&self, time: &str) -> bool {
        let is_date = time.len() == RECENT.len();
        let time = comparable(time);
        time.as_str() >= RECENT && time <= self.latest && (is_date || !self.held.contains(&time))
    }
}

/// PostgreSQL separates date and time with a space in a dump and a `T` in JSON.
fn comparable(time: &str) -> String {
    time.replace(' ', "T")
}

fn hyphenated(hex: &str) -> String {
    let mut id = hex.to_ascii_lowercase();
    for at in [8, 13, 18, 23] {
        id.insert(at, '-');
    }
    id
}

/// The normalised schema and rows of `db`; `start` is what it held before, and
/// `by_elixir` whether Elixir upgraded it, whose raw ids are then accepted.
pub async fn dump(db: &Db, start: &KnownIds, by_elixir: bool) -> Value {
    let mut out = json!({"schema": schema(db).await, "rows": rows(db, start, by_elixir).await});
    out.sort_all_objects();
    out
}

/// `{kind: {name: definition}}`
async fn schema(db: &Db) -> Value {
    let queries = match db.backend() {
        Backend::Sqlite => SQLITE_SCHEMA,
        Backend::Postgres => POSTGRES_SCHEMA,
    };
    let mut kinds = Map::new();
    for (kind, sql) in queries {
        let mut objects = Map::new();
        for entry in column::<String>(db, sql).await {
            let (name, definition): (String, Option<String>) =
                serde_json::from_str(&entry).unwrap();
            let definition = definition.map(|sql| single_spaced(&sql));
            assert!(
                objects.insert(name.clone(), json!(definition)).is_none(),
                "two of {kind} {name}"
            );
        }
        kinds.insert((*kind).to_owned(), Value::Object(objects));
    }
    Value::Object(kinds)
}

/// `sql` with every run of spaces outside quotes as one space, or as the line
/// end that closes a comment.
fn single_spaced(sql: &str) -> String {
    let spaced = SQL_SPACES.replace_all(sql, |found: &Captures<'_>| {
        if let Some(quoted) = found.name("quoted") {
            quoted.as_str().to_owned()
        } else if let Some(comment) = found.name("comment") {
            let comment = comment.as_str();
            let spaced = SPACES.replace_all(comment, " ");
            // What follows the line is code and no part of the comment.
            if comment.starts_with("--") && comment.contains('\n') {
                format!("{}\n", spaced.trim_end())
            } else {
                spaced.into_owned()
            }
        } else {
            " ".to_owned()
        }
    });
    spaced.trim().to_owned()
}

/// Per kind of object, a query for JSON arrays `[name, definition]`.
type Queries = &'static [(&'static str, &'static str)];

const SQLITE_SCHEMA: Queries = &[
    (
        "table",
        "SELECT json_array(name, sql) FROM sqlite_master WHERE type = 'table'",
    ),
    (
        "index",
        "SELECT json_array(name, sql) FROM sqlite_master WHERE type = 'index'",
    ),
    (
        "trigger",
        "SELECT json_array(name, sql) FROM sqlite_master WHERE type = 'trigger'",
    ),
    (
        "view",
        "SELECT json_array(name, sql) FROM sqlite_master WHERE type = 'view'",
    ),
];

const POSTGRES_SCHEMA: Queries = &[
    // `r` is a table and `p` its persistence; Oban keeps its schema version in
    // the comment.
    (
        "table",
        "SELECT json_build_array(relname, concat_ws(' ', relkind, relpersistence, \
         obj_description(oid, 'pg_class')))::text FROM pg_class \
         WHERE relnamespace = current_schema()::regnamespace AND relkind NOT IN ('i', 'I', 'S', 'c')",
    ),
    (
        "columns",
        "SELECT json_build_array(relname, string_agg(attname, ', ' ORDER BY attnum))::text \
         FROM pg_class c JOIN pg_attribute ON attrelid = c.oid \
         WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('r', 'p') \
         AND attnum > 0 AND NOT attisdropped GROUP BY relname",
    ),
    (
        "column",
        "SELECT json_build_array(relname || '.' || attname, concat_ws(' ', \
         format_type(atttypid, atttypmod), CASE WHEN attnotnull THEN 'NOT NULL' END, \
         'DEFAULT ' || pg_get_expr(adbin, adrelid), nullif(attidentity, ''), \
         nullif(attgenerated, '')))::text \
         FROM pg_class c JOIN pg_attribute a ON attrelid = c.oid \
         LEFT JOIN pg_attrdef ON adrelid = c.oid AND adnum = attnum \
         WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('r', 'p') \
         AND attnum > 0 AND NOT attisdropped",
    ),
    (
        "constraint",
        "SELECT json_build_array(relname || '.' || conname, pg_get_constraintdef(o.oid))::text \
         FROM pg_constraint o JOIN pg_class c ON c.oid = conrelid \
         WHERE connamespace = current_schema()::regnamespace",
    ),
    (
        "index",
        "SELECT json_build_array(indexname, indexdef)::text FROM pg_indexes \
         WHERE schemaname = current_schema()",
    ),
    (
        "trigger",
        "SELECT json_build_array(relname || '.' || tgname, concat_ws(' ', tgenabled, \
         pg_get_triggerdef(t.oid)))::text FROM pg_trigger t JOIN pg_class c ON c.oid = tgrelid \
         WHERE relnamespace = current_schema()::regnamespace AND NOT tgisinternal",
    ),
    (
        "function",
        "SELECT json_build_array(p.oid::regprocedure::text, pg_get_functiondef(p.oid))::text \
         FROM pg_proc p WHERE pronamespace = current_schema()::regnamespace AND prokind <> 'a' \
         AND NOT EXISTS (SELECT FROM pg_depend WHERE objid = p.oid AND deptype = 'e')",
    ),
    (
        "view",
        "SELECT json_build_array(relname, pg_get_viewdef(oid))::text FROM pg_class \
         WHERE relnamespace = current_schema()::regnamespace AND relkind IN ('v', 'm')",
    ),
    (
        "enum",
        "SELECT json_build_array(typname, string_agg(enumlabel, ', ' ORDER BY enumsortorder))::text \
         FROM pg_type t JOIN pg_enum ON enumtypid = t.oid \
         WHERE typnamespace = current_schema()::regnamespace GROUP BY typname",
    ),
    (
        "sequence",
        "SELECT json_build_array(sequencename, concat_ws(' ', data_type, start_value, \
         increment_by, 'last', last_value))::text FROM pg_sequences \
         WHERE schemaname = current_schema()",
    ),
    (
        "extension",
        "SELECT json_build_array(extname, extversion)::text FROM pg_extension",
    ),
];

/// `{table: {key: {column: value}}}`
async fn rows(db: &Db, start: &KnownIds, by_elixir: bool) -> Value {
    let mut tables: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for table in table_names(db).await {
        let mut rows = raw_rows(db, &table).await;
        for row in &mut rows {
            normalise(row, &table, db.backend(), start, by_elixir);
        }
        tables.insert(table, rows);
    }
    let names = new_ids(&tables, start);
    let tables = tables.into_iter().map(|(table, rows)| {
        let rows = rows.into_iter().map(|row| renamed(&row, start, &names));
        (table, keyed(rows.collect()))
    });
    Value::Object(tables.collect())
}

async fn table_names(db: &Db) -> Vec<String> {
    let sql = match db.backend() {
        // `sqlite_sequence` holds the next ids, so it counts.
        Backend::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND (name NOT LIKE 'sqlite\\_%' ESCAPE '\\' OR name = 'sqlite_sequence')"
        }
        Backend::Postgres => {
            "SELECT tablename::text FROM pg_tables WHERE schemaname = current_schema()"
        }
    };
    column(db, sql).await
}

async fn raw_rows(db: &Db, table: &str) -> Vec<Value> {
    let sql = match db.backend() {
        Backend::Sqlite => {
            let columns = format!("SELECT name FROM pragma_table_info('{table}')");
            let values: Vec<String> = column::<String>(db, &columns)
                .await
                .iter()
                .map(|name| {
                    let bytes = if table == "import_candidates" && name == "id" {
                        "WHEN length(CAST(id AS BLOB)) = 16 THEN json_object('bytes', hex(id))"
                    } else {
                        ""
                    };
                    format!(
                        "'{name}', CASE WHEN typeof(\"{name}\") = 'blob' \
                         THEN json_object('blob', hex(\"{name}\")) {bytes} ELSE \"{name}\" END"
                    )
                })
                .collect();
            format!("SELECT json_object({}) FROM \"{table}\"", values.join(", "))
        }
        Backend::Postgres => format!("SELECT row_to_json(t)::text FROM \"{table}\" t"),
    };
    column::<String>(db, &sql)
        .await
        .iter()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect()
}

/// Everything but the ids, which need the other rows.
fn normalise(row: &mut Value, table: &str, backend: Backend, start: &KnownIds, by_elixir: bool) {
    let row = row.as_object_mut().unwrap();
    match table {
        // When each migration ran.
        "schema_migrations" => {
            row.remove("inserted_at");
        }
        // A count of seconds, which no pattern tells from another number.
        "error_tracker_meta" if row["key"] == "migration_timestamp" => {
            let seconds = row["value"].as_str().unwrap();
            assert!(seconds.parse::<u32>().is_ok(), "not a time: {seconds}");
            row["value"] = json!("<now>");
        }
        _ => {}
    }
    if by_elixir
        && let Some(hex) = row
            .get("id")
            .and_then(|id| id.get("bytes"))
            .and_then(Value::as_str)
    {
        let id = hyphenated(hex);
        row["id"] = json!(id);
    }
    for value in row.values_mut() {
        if let Some(text) = value.as_str()
            && text.starts_with(['{', '['])
            && let Ok(parsed) = serde_json::from_str::<Value>(text)
        {
            *value = json!({"json": parsed});
        }
        if let Some(hex) = value.get("blob").and_then(Value::as_str)
            && hex.len() == 32
        {
            let id = hyphenated(hex);
            if UUID.is_match(&id) {
                *value = json!({"blob": id});
            }
        }
        *value = map_text(value, &|text| without_new_times(text, backend, start));
    }
}

fn without_new_times(text: &str, backend: Backend, start: &KnownIds) -> String {
    TIME.replace_all(text, |found: &Captures<'_>| {
        let time = &found[0];
        if !start.is_new_time(time) {
            return time.to_owned();
        }
        let mut format = time.replace(|c: char| c.is_ascii_digit(), "0");
        if backend == Backend::Postgres
            && let Some(point) = format.find('.')
        {
            format.replace_range(point.., ".0");
        }
        format!("<now {format}>")
    })
    .into_owned()
}

/// `value` with `change` applied to every string in it, object keys included.
fn map_text(value: &Value, change: &impl Fn(&str) -> String) -> Value {
    match value {
        Value::String(text) => Value::String(change(text)),
        Value::Array(items) => items.iter().map(|v| map_text(v, change)).collect(),
        Value::Object(fields) => fields
            .iter()
            .map(|(key, v)| (change(key), map_text(v, change)))
            .collect(),
        other => other.clone(),
    }
}

/// The id of a row, when it is new.
fn new_id<'a>(row: &'a Value, start: &KnownIds) -> Option<&'a str> {
    let id = row["id"].as_str().or_else(|| row["id"]["blob"].as_str())?;
    let is_id = UUID.is_match(id) || BARE_ID.is_match(id);
    (is_id && !start.held.contains(id)).then_some(id)
}

/// What to call each new id that identifies a row: the table and the row's
/// rank by content, new ids aside. Rows with the same content share a name, so
/// nothing may reference one: a reference to another of them would not show.
fn new_ids(tables: &BTreeMap<String, Vec<Value>>, start: &KnownIds) -> HashMap<String, String> {
    let unnamed: HashMap<String, String> = tables
        .values()
        .flatten()
        .filter_map(|row| new_id(row, start))
        .map(|id| (id.to_owned(), "<new>".to_owned()))
        .collect();
    let referenced = referenced_ids(tables);
    let mut names = HashMap::new();
    for (table, rows) in tables {
        let mut contents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for row in rows {
            if let Some(id) = new_id(row, start) {
                let content = canonical(&renamed(row, start, &unnamed));
                contents.entry(content).or_default().push(id.to_owned());
            }
        }
        for (rank, (content, ids)) in (1..).zip(contents) {
            assert!(
                ids.len() == 1 || !ids.iter().any(|id| referenced.contains(id)),
                "{table} has new rows with the same content, and one is referenced, so the \
                 comparison cannot tell which: {content}"
            );
            for id in ids {
                let form = if BARE_ID.is_match(&id) {
                    ", no hyphens"
                } else {
                    ""
                };
                names.insert(id, format!("<new {table} {rank}{form}>"));
            }
        }
    }
    names
}

/// Every id in a row, except the one that identifies it.
fn referenced_ids(tables: &BTreeMap<String, Vec<Value>>) -> HashSet<String> {
    let found = RefCell::new(HashSet::new());
    for row in tables.values().flatten() {
        let mut row = row.clone();
        row.as_object_mut().unwrap().remove("id");
        map_text(&row, &|text| {
            let ids = ANY_ID.find_iter(text).map(|id| id.as_str().to_owned());
            found.borrow_mut().extend(ids);
            String::new()
        });
    }
    found.into_inner()
}

fn renamed(row: &Value, start: &KnownIds, names: &HashMap<String, String>) -> Value {
    map_text(row, &|text| {
        ANY_ID
            .replace_all(text, |found: &Captures<'_>| {
                let id = &found[0];
                if start.held.contains(id) {
                    return id.to_owned();
                }
                names.get(id).cloned().unwrap_or_else(|| {
                    // Digits that identify no row are not known to be an id.
                    let kept = if BARE_ID.is_match(id) { id } else { "<new>" };
                    kept.to_owned()
                })
            })
            .into_owned()
    })
}

/// Rows by their `id`, or by their content without one, so that a difference
/// names its row. Rows with the same key are numbered in order of content.
fn keyed(rows: Vec<Value>) -> Value {
    let mut by_key: BTreeMap<String, Vec<(String, Value)>> = BTreeMap::new();
    for row in rows {
        let content = canonical(&row);
        let key = match &row["id"] {
            Value::Null => content.clone(),
            Value::String(id) => id.clone(),
            other => canonical(other),
        };
        by_key.entry(key).or_default().push((content, row));
    }
    let mut out = Map::new();
    for (key, mut rows) in by_key {
        rows.sort_by(|a, b| a.0.cmp(&b.0));
        for (n, (_, row)) in (1..).zip(rows) {
            let key = if n == 1 {
                key.clone()
            } else {
                format!("{key} #{n}")
            };
            out.insert(key, row);
        }
    }
    Value::Object(out)
}

fn canonical(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}
