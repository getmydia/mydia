//! `table:` surfaces from the baseline `CREATE TABLE` statements.

use std::collections::BTreeMap;

use super::{SourceFile, Surface, SurfaceKind, code_lines, first_string};

/// One surface per `CREATE TABLE` in `sql`. `schema_files` are the Elixir files
/// under `lib/mydia/` containing `schema "<table>"`; the first path segment below
/// `lib/mydia/` becomes the owner hint (a top-level `lib/mydia/foo.ex` gives `foo`).
pub fn extract(sql_path: &str, sql: &str, schema_files: &[SourceFile]) -> Vec<Surface> {
    let owners = schema_owners(schema_files);
    let mut out = Vec::new();
    for (idx, line) in sql.lines().enumerate() {
        let Some(rest) = line.trim_start().strip_prefix("CREATE TABLE ") else {
            continue;
        };
        let rest = rest.strip_prefix("IF NOT EXISTS ").unwrap_or(rest);
        let name = first_string(rest).map_or_else(
            || {
                rest.split(|c: char| c == '(' || c.is_whitespace())
                    .next()
                    .unwrap_or_default()
            },
            |(n, _)| n,
        );
        if name.is_empty() {
            continue;
        }
        out.push(Surface::new(
            SurfaceKind::Table,
            format!("table:{name}"),
            sql_path,
            idx + 1,
            owners.get(name).cloned().unwrap_or_default(),
        ));
    }
    out
}

/// Table name -> context, first file (by path order) wins.
fn schema_owners(files: &[SourceFile]) -> BTreeMap<String, String> {
    let mut sorted: Vec<&SourceFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut owners = BTreeMap::new();
    for file in sorted {
        let Some(context) = context_of(&file.path) else {
            continue;
        };
        for line in code_lines(&file.text) {
            let Some(rest) = line.trimmed().strip_prefix("schema ") else {
                continue;
            };
            if let Some((table, _)) = first_string(rest) {
                owners
                    .entry(table.to_owned())
                    .or_insert_with(|| context.clone());
            }
        }
    }
    owners
}

fn context_of(path: &str) -> Option<String> {
    let below = path.split_once("lib/mydia/")?.1;
    Some(match below.split_once('/') {
        Some((context, _)) => context.to_owned(),
        None => below.strip_suffix(".ex").unwrap_or(below).to_owned(),
    })
}
