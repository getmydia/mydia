//! The step list: one entry per Elixir migration, in `steps/<backend>.sql`.
//!
//! `scripts/elixir-upgrade/capture.py` writes the files. An entry starts with
//! `-- step <version> <name> <sql|rust>`; the statements Elixir sent follow a
//! `sql` one, and a `rust` one is implemented in [`crate::steps`].

use mydia_db::Backend;

const SQLITE: &str = include_str!("../steps/sqlite.sql");
const POSTGRES: &str = include_str!("../steps/postgres.sql");
const HEADER: &str = "-- step ";

pub(crate) struct Entry {
    pub version: i64,
    pub name: &'static str,
    pub body: Body,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Body {
    /// Everything up to the next header, to run as one script. Never split it
    /// on semicolons: triggers and functions contain them.
    Sql(&'static str),
    Rust,
}

/// The entries for `backend`, in file order, which is version order.
///
/// A malformed header yields no entry; a unit test keeps the files complete.
pub(crate) fn entries(backend: Backend) -> impl Iterator<Item = Entry> {
    let text = match backend {
        Backend::Sqlite => SQLITE,
        Backend::Postgres => POSTGRES,
    };
    text.strip_prefix(HEADER)
        .into_iter()
        .flat_map(|text| text.split("\n-- step "))
        .filter_map(parse)
}

fn parse(entry: &'static str) -> Option<Entry> {
    let (header, sql) = entry.split_once('\n').unwrap_or((entry, ""));
    let mut words = header.split_whitespace();
    let version = words.next()?.parse().ok()?;
    let name = words.next()?;
    let body = match words.next()? {
        "sql" => Body::Sql(sql),
        "rust" => Body::Rust,
        _ => return None,
    };
    Some(Entry {
        version,
        name,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::implemented_versions;

    fn rust_versions(backend: Backend) -> Vec<i64> {
        entries(backend)
            .filter(|entry| entry.body == Body::Rust)
            .map(|entry| entry.version)
            .collect()
    }

    #[test]
    fn step_files_match_the_baseline() {
        // A `BTreeSet`, so this also checks that the files ascend.
        let baseline: Vec<i64> = mydia_db::migrate::baseline_versions().into_iter().collect();
        for backend in [Backend::Sqlite, Backend::Postgres] {
            let versions: Vec<i64> = entries(backend).map(|entry| entry.version).collect();
            assert_eq!(versions, baseline, "{backend:?}");
        }
        let rust = rust_versions(Backend::Sqlite);
        assert_eq!(rust, rust_versions(Backend::Postgres));
        assert!(!rust.is_empty());
    }

    #[test]
    fn every_rust_step_is_implemented() {
        for backend in [Backend::Sqlite, Backend::Postgres] {
            assert_eq!(rust_versions(backend), implemented_versions());
        }
    }

    #[test]
    fn no_header_ends_up_inside_a_script() {
        for (backend, text) in [(Backend::Sqlite, SQLITE), (Backend::Postgres, POSTGRES)] {
            assert_eq!(
                text.matches(HEADER).count(),
                entries(backend).count(),
                "{backend:?}"
            );
        }
    }
}
