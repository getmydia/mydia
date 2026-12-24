//! Compares two dumps, allowing for the known differences in `exceptions.toml`.
#![allow(
    clippy::unwrap_used,
    reason = "test helpers: a setup failure must fail the test"
)]

use std::collections::BTreeSet;
use std::fmt;

use mydia_db::Backend;
use serde::Deserialize;
use serde_json::Value;

/// One value two dumps disagree on.
#[derive(Debug, PartialEq)]
pub struct Difference {
    /// The keys that lead to it in the dump, joined by `/`:
    /// `rows/users/<id>/username`, `schema/index/<name>`.
    pub path: String,
    /// `None` when only the other side has it.
    pub expected: Option<Value>,
    pub actual: Option<Value>,
}

/// Every difference, in the order of their paths. Objects are compared key by
/// key and everything else, arrays included, as a whole.
pub fn differences(expected: &Value, actual: &Value) -> Vec<Difference> {
    let mut found = Vec::new();
    collect(String::new(), Some(expected), Some(actual), &mut found);
    found
}

fn collect(
    path: String,
    expected: Option<&Value>,
    actual: Option<&Value>,
    found: &mut Vec<Difference>,
) {
    if expected == actual {
        return;
    }
    if let (Some(Value::Object(left)), Some(Value::Object(right))) = (expected, actual) {
        let keys: BTreeSet<&String> = left.keys().chain(right.keys()).collect();
        for key in keys {
            let path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}/{key}")
            };
            collect(path, left.get(key), right.get(key), found);
        }
        return;
    }
    found.push(Difference {
        path,
        expected: expected.cloned(),
        actual: actual.cloned(),
    });
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (expected, actual) = (text(self.expected.as_ref()), text(self.actual.as_ref()));
        // From shortly before they part: a table's definition is long.
        let same = expected
            .chars()
            .zip(actual.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let excerpt = |text: &str| -> String {
            let from = same.saturating_sub(60);
            let cut = if from > 0 { ".." } else { "" };
            format!(
                "{cut}{}",
                text.chars().skip(from).take(300).collect::<String>()
            )
        };
        write!(
            f,
            "{}\n    expected {}\n    actual   {}",
            self.path,
            excerpt(&expected),
            excerpt(&actual)
        )
    }
}

/// A side of a difference as JSON text.
fn text(side: Option<&Value>) -> String {
    side.map_or_else(|| "nothing".to_owned(), Value::to_string)
}

/// A difference that is meant to be there.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    /// The fixtures that have it: `0.14.0-sqlite`.
    pub fixtures: Vec<String>,
    /// The whole [`Difference::path`]. A key that is `*` stands for any one.
    pub path: String,
    /// Elixir's value as JSON text, or `nothing`.
    pub expected: String,
    /// The accepted value, likewise.
    pub actual: String,
    pub reason: String,
}

impl Exception {
    fn covers(&self, path: &str) -> bool {
        let (mut keys, mut patterns) = (path.split('/'), self.path.split('/'));
        loop {
            match (keys.next(), patterns.next()) {
                (None, None) => return true,
                (Some(key), Some(pattern)) if pattern == "*" || pattern == key => {}
                _ => return false,
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exceptions {
    #[serde(default)]
    exception: Vec<Exception>,
}

/// The entries of `exceptions.toml`.
pub fn exceptions() -> Vec<Exception> {
    let parsed: Exceptions = toml::from_str(include_str!("../exceptions.toml")).unwrap();
    for entry in &parsed.exception {
        assert!(!entry.reason.trim().is_empty(), "no reason: {entry:?}");
    }
    parsed.exception
}

pub fn exceptions_for(release: &str, backend: Backend) -> Vec<Exception> {
    let fixture = format!("{release}-{}", backend_name(backend));
    let mut entries = exceptions();
    entries.retain(|entry| entry.fixtures.contains(&fixture));
    entries
}

pub fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::Sqlite => "sqlite",
        Backend::Postgres => "postgres",
    }
}

/// What is wrong with `found`: every difference without an exception for its
/// path and both values, and every exception without a difference.
pub fn problems(mut found: Vec<Difference>, exceptions: &[Exception]) -> Vec<String> {
    let mut problems = Vec::new();
    for exception in exceptions {
        let before = found.len();
        found.retain(|difference| {
            let covered = exception.covers(&difference.path);
            let expected = text(difference.expected.as_ref());
            let actual = text(difference.actual.as_ref());
            if covered && (&expected, &actual) != (&exception.expected, &exception.actual) {
                // In full, to copy from.
                let path = &difference.path;
                problems.push(format!(
                    "{path}: {exception:?} accepts other values than\n\
                     expected = {expected}\nactual = {actual}"
                ));
            }
            !covered
        });
        if found.len() == before {
            problems.push(format!("this exception matches nothing: {exception:?}"));
        }
    }
    problems.extend(found.iter().map(Difference::to_string));
    problems
}
