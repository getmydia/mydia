//! Backend-specific SQL fragments. Slices never write backend-specific SQL;
//! they call these helpers with the [`Backend`] of their [`crate::Db`].

use sea_orm::Value;
use sea_orm::sea_query::{Expr, SimpleExpr};

use crate::Backend;

/// The text at `path` inside the JSON in `column`, or `NULL` when absent.
///
/// - SQLite: `json_extract(column, '$.a.b')` (JSON TEXT columns).
/// - Postgres: `(column #>> '{a,b}')` (`json`/`jsonb` columns).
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
        Backend::Postgres => ("($1 #>> $2)", postgres_path(path)),
    };
    Expr::cust_with_exprs(template, [column.into(), Expr::Constant(Value::from(path))])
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
