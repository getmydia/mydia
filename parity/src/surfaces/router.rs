//! `route:` and `page:` surfaces from a Phoenix `router.ex`.
//!
//! This is a line-based parser, not an Elixir parser. It tracks every `... do` /
//! `end` pair so that `scope` prefixes and aliases nest correctly, and joins a
//! route statement that continues over several lines (trailing `,`).
//!
//! Limitations: only `get|post|put|patch|delete|options|head`, `live`,
//! `forward` and `error_tracker_dashboard` are recognised. `live_dashboard`
//! (dev-only) and `resources`/`match` (unused in mydia) are not.

use super::{CodeLine, Surface, SurfaceKind, code_lines, first_string, leading_module};

const VERBS: [&str; 7] = ["get", "post", "put", "patch", "delete", "options", "head"];

struct Frame {
    prefix: String,
    alias: String,
}

/// Extract every route and `LiveView` page from the router at `path`.
pub fn extract(path: &str, text: &str) -> Vec<Surface> {
    let lines = code_lines(text);
    let mut stack: Vec<Frame> = Vec::new();
    let mut pending_scope: Option<Frame> = None;
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = &lines[i];
        let t = line.trimmed();
        i += 1;
        let current = stack.last();
        let (cur_prefix, cur_alias) =
            current.map_or(("", ""), |f| (f.prefix.as_str(), f.alias.as_str()));

        if t == "end" {
            stack.pop();
            continue;
        }
        if t.starts_with("scope ") || t.starts_with("scope(") {
            let rest = t[5..].trim_start_matches('(');
            let prefix = first_string(rest)
                .map_or_else(|| cur_prefix.to_owned(), |(p, _)| join_path(cur_prefix, p));
            let alias = scope_alias(rest)
                .map_or_else(|| cur_alias.to_owned(), |a| join_module(cur_alias, a));
            pending_scope = Some(Frame { prefix, alias });
        } else if let Some(statement) = route_statement(t) {
            let joined = join_continuation(line, &lines, &mut i);
            if let Some(surface) =
                route_surface(path, line.no, statement, &joined, cur_prefix, cur_alias)
            {
                out.push(surface);
            }
            continue;
        }
        if t.ends_with(" do") || t == "do" {
            stack.push(pending_scope.take().unwrap_or_else(|| Frame {
                prefix: cur_prefix.to_owned(),
                alias: cur_alias.to_owned(),
            }));
        }
    }
    out
}

/// Which route macro starts this line, if any.
fn route_statement(t: &str) -> Option<&str> {
    let word_end = t
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(t.len());
    let word = &t[..word_end];
    let rest = &t[word_end..];
    let is_call = rest.starts_with(' ') || rest.starts_with('(');
    (is_call
        && (VERBS.contains(&word)
            || matches!(word, "live" | "forward" | "error_tracker_dashboard")))
    .then_some(word)
}

/// The statement text, extended across following lines while it ends in `,`.
fn join_continuation(first: &CodeLine, lines: &[CodeLine], next: &mut usize) -> String {
    let mut joined = first.trimmed().to_owned();
    while joined.ends_with(',') && *next < lines.len() {
        joined.push(' ');
        joined.push_str(lines[*next].trimmed());
        *next += 1;
    }
    joined
}

fn route_surface(
    path: &str,
    line: usize,
    word: &str,
    statement: &str,
    prefix: &str,
    alias: &str,
) -> Option<Surface> {
    let (literal, after) = first_string(statement)?;
    let full = join_path(prefix, literal);
    let module = leading_module(after);
    Some(match word {
        "live" => Surface::new(
            SurfaceKind::Page,
            format!("page:{full}"),
            path,
            line,
            module.map_or_else(String::new, |m| join_module(alias, m)),
        ),
        "forward" => Surface::new(
            SurfaceKind::Route,
            format!("route:FORWARD {full}"),
            path,
            line,
            module.unwrap_or_default(),
        ),
        "error_tracker_dashboard" => Surface::new(
            SurfaceKind::Route,
            format!("route:FORWARD {full}"),
            path,
            line,
            "ErrorTracker.Web",
        ),
        verb => Surface::new(
            SurfaceKind::Route,
            format!("route:{} {full}", verb.to_ascii_uppercase()),
            path,
            line,
            module.map_or_else(String::new, |m| join_module(alias, m)),
        ),
    })
}

/// The module following a scope's path literal (`scope "/", MydiaWeb do`).
fn scope_alias(rest: &str) -> Option<&str> {
    let (_, after) = first_string(rest)?;
    leading_module(after)
}

fn join_module(alias: &str, module: &str) -> String {
    if alias.is_empty() {
        module.to_owned()
    } else {
        format!("{alias}.{module}")
    }
}

/// Join a scope prefix and a path the way Phoenix does: `/` + `/` is `/`, and a
/// trailing slash is dropped from anything longer.
fn join_path(prefix: &str, path: &str) -> String {
    let mut joined = String::new();
    for part in [prefix, path] {
        let part = part.trim_matches('/');
        if !part.is_empty() {
            joined.push('/');
            joined.push_str(part);
        }
    }
    // Keep a trailing glob or param verbatim; only slashes at the ends are trimmed.
    if joined.is_empty() {
        "/".to_owned()
    } else {
        joined
    }
}
