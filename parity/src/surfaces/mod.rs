//! One module per surface kind, plus the small Elixir lexing helpers they share.
//!
//! Every extractor is a pure function over file text so it can be tested against
//! fixtures; [`crate::source::Source`] is the only thing that touches git.

pub mod config;
pub mod graphql;
pub mod integrations;
pub mod jobs;
pub mod modules;
pub mod router;
pub mod tables;

use serde::{Deserialize, Serialize};

/// What kind of observable behaviour a [`Surface`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceKind {
    /// Field of the player GraphQL schema.
    Gql,
    /// Field of the library GraphQL schema.
    LibGql,
    /// HTTP route (controller, forward or plug mount).
    Route,
    /// `LiveView` page.
    Page,
    /// Database table.
    Table,
    /// Oban worker module.
    Job,
    /// Oban cron entry.
    Cron,
    /// Layered-config key.
    Config,
    /// Download client, indexer, metadata or subtitle adapter.
    Integration,
    /// Hand-listed shared module tracked as one surface.
    Module,
}

/// One Elixir surface users, the player or installs can observe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Surface {
    /// Stable ID, e.g. `route:GET /api/v1/indexers`.
    pub id: String,
    pub kind: SurfaceKind,
    /// `path:line` in the mydia repository.
    pub source: String,
    /// Elixir module or context used for slice mapping (may be empty).
    pub owner_hint: String,
}

impl Surface {
    pub(crate) fn new(
        kind: SurfaceKind,
        id: String,
        path: &str,
        line: usize,
        owner_hint: impl Into<String>,
    ) -> Self {
        Self {
            id,
            kind,
            source: format!("{path}:{line}"),
            owner_hint: owner_hint.into(),
        }
    }
}

/// A file read from the tracked mydia commit.
#[derive(Debug, Clone)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

/// A source line with comments removed, keeping its 1-based line number.
pub(crate) struct CodeLine {
    pub no: usize,
    /// Comment-stripped text, indentation preserved.
    pub text: String,
}

impl CodeLine {
    pub(crate) fn trimmed(&self) -> &str {
        self.text.trim()
    }

    pub(crate) fn indent(&self) -> usize {
        self.text.len() - self.text.trim_start().len()
    }
}

/// Lines of Elixir code: whole-line and trailing `#` comments are dropped, heredoc
/// bodies (`"""` docs) are skipped, and blank lines are omitted.
pub(crate) fn code_lines(text: &str) -> Vec<CodeLine> {
    let mut out = Vec::new();
    let mut in_heredoc = false;
    for (idx, raw) in text.lines().enumerate() {
        let delimiters = raw.matches("\"\"\"").count();
        if in_heredoc {
            if delimiters % 2 == 1 {
                in_heredoc = false;
            }
            continue;
        }
        if delimiters % 2 == 1 {
            in_heredoc = true;
            continue;
        }
        let stripped = strip_comment(raw);
        if stripped.trim().is_empty() {
            continue;
        }
        out.push(CodeLine {
            no: idx + 1,
            text: stripped.to_owned(),
        });
    }
    out
}

/// Cut a trailing `# comment`, ignoring `#` inside double-quoted strings.
fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '#' if !in_string => return &line[..i],
            _ => {}
        }
    }
    line
}

/// The first `"..."` literal in `s` and the text following it.
pub(crate) fn first_string(s: &str) -> Option<(&str, &str)> {
    let start = s.find('"')? + 1;
    let len = s[start..].find('"')?;
    Some((&s[start..start + len], &s[start + len + 1..]))
}

/// A leading Elixir module name (`Foo.Bar.Baz`) after optional separators.
pub(crate) fn leading_module(s: &str) -> Option<&str> {
    let s = s.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(s.len());
    let name = &s[..end];
    name.chars()
        .next()
        .filter(char::is_ascii_uppercase)
        .map(|_| name)
}

/// A leading atom name (`:foo_bar`) -> `foo_bar`, plus the rest of the text.
pub(crate) fn leading_atom(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start().strip_prefix(':')?;
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    (end > 0).then(|| (&s[..end], &s[end..]))
}

/// `(line, module)` of the first `defmodule X do` in the code lines.
pub(crate) fn first_defmodule(lines: &[CodeLine]) -> Option<(usize, String)> {
    lines
        .iter()
        .find_map(|l| defmodule_name(l).map(|m| (l.no, m)))
}

pub(crate) fn defmodule_name(line: &CodeLine) -> Option<String> {
    let rest = line.trimmed().strip_prefix("defmodule ")?;
    leading_module(rest).map(str::to_owned)
}
