//! `parity check`'s wiring rules: static checks over the port's own sources
//! that catch code which compiles and passes its tests but is not connected
//! to anything, and ledger entries that claim more than the code does.
//!
//! - A `SIMPLIFIED(<id>)` marker on a `verified` entry, or a `verified`
//!   entry whose notes contain `SIMPLIFIED:`, fails unless the entry gives an
//!   `unobservable` reason (root `AGENTS.md`, "Simplified code").
//! - A `SettingDef` const that no code reads fails unless it carries
//!   `.unconsumed(reason)`; a `verified` `config:<key>` entry for such a key
//!   fails too.
//! - A `WorkerDef` const that nothing enqueues (no `new_job`, no cron entry)
//!   fails unless it carries `.not_enqueued(reason)`; a `verified`
//!   `job:<name>` entry for such a worker fails too.
//! - A production implementation of a hook trait (a trait in
//!   `crates/features/<slice>/src/hooks.rs`) that does not override one of
//!   the trait's default methods fails unless `parity/wiring.toml` lists it
//!   under `[hook_defaults]` with a reason. Default bodies are no-ops, so a
//!   missing override silently does nothing.
//!
//! "Code" is every `.rs` file under `crates/` outside `tests/`, `benches/`
//! and `examples/` directories, cut at its first `#[cfg(test)]` line (test
//! modules sit at the end of a file). Comments and string literals are
//! blanked before matching code, so a name in a doc comment is not a read.
//! Whether a hook trait is provided at all is a runtime question; the
//! server's `wiring` test checks it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use regex::Regex;
use serde::Deserialize;

use crate::ledger::{Ledgers, Status};

/// Where the allowances live, relative to the mydia-rs root.
pub const WIRING_TOML: &str = "parity/wiring.toml";

/// `parity/wiring.toml`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Allowances {
    /// `"<Trait>::<method> for <Impl>"` → why the default (no-op) body is
    /// right, or which gap it stands for.
    #[serde(default)]
    pub hook_defaults: BTreeMap<String, String>,
}

impl Allowances {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(WIRING_TOML);
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// One source file of the port.
#[derive(Debug, Clone)]
pub struct SourceText {
    /// Relative to the root, with `/` separators.
    pub path: String,
    /// The whole file (markers are looked for here, tests included).
    pub text: String,
    /// Production code: the file cut at its first `#[cfg(test)]` line; empty
    /// for files under `tests/`, `benches/` and `examples/`.
    pub code: String,
    /// `code` with comments and string literals replaced by spaces (same
    /// length and line breaks).
    pub skeleton: String,
}

impl SourceText {
    pub fn new(path: &str, text: &str) -> Self {
        let test_only = path
            .split('/')
            .any(|c| matches!(c, "tests" | "benches" | "examples"));
        let code = if test_only
            || !Path::new(path)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rs"))
        {
            String::new()
        } else {
            cut_at_cfg_test(text).to_owned()
        };
        let skeleton = blank(&code);
        Self {
            path: path.to_owned(),
            text: text.to_owned(),
            code,
            skeleton,
        }
    }
}

/// Every `.rs` file under `crates/` and `.ts`/`.tsx` file under `web/src/`.
pub fn load_sources(root: &Path) -> Result<Vec<SourceText>> {
    let mut files = Vec::new();
    collect(root, &root.join("crates"), &["rs"], &mut files)?;
    collect(root, &root.join("web/src"), &["ts", "tsx"], &mut files)?;
    files.sort();
    files
        .into_iter()
        .map(|(rel, full)| {
            let text = std::fs::read_to_string(&full)
                .with_context(|| format!("reading {}", full.display()))?;
            Ok(SourceText::new(&rel, &text))
        })
        .collect()
}

fn collect(root: &Path, dir: &Path, exts: &[&str], out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if entry.file_type()?.is_dir() {
            if !matches!(name.as_ref(), "target" | "node_modules") && !name.starts_with('.') {
                collect(root, &path, exts, out)?;
            }
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.contains(&e))
        {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn cut_at_cfg_test(text: &str) -> &str {
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        if line.trim_start().starts_with("#[cfg(test)]") {
            return &text[..offset];
        }
        offset += line.len();
    }
    text
}

/// `code` with every comment and string or char literal replaced by spaces,
/// keeping byte offsets and line breaks.
pub fn blank(code: &str) -> String {
    let b = code.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let wipe = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = code[i..].find('\n').map_or(b.len(), |n| i + n);
                wipe(&mut out, i, end);
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                wipe(&mut out, i, j.min(b.len()));
                i = j;
            }
            b'r' if is_raw_string_start(b, i) => {
                let mut j = i + 1;
                let mut hashes = 0;
                while b.get(j) == Some(&b'#') {
                    hashes += 1;
                    j += 1;
                }
                j += 1; // the opening quote
                let close: Vec<u8> = std::iter::once(b'"')
                    .chain(std::iter::repeat_n(b'#', hashes))
                    .collect();
                let end = find_bytes(b, j, &close).map_or(b.len(), |n| n + close.len());
                wipe(&mut out, j, end.saturating_sub(close.len()).max(j));
                i = end;
            }
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    if b[j] == b'\\' {
                        j += 1;
                    }
                    j += 1;
                }
                wipe(&mut out, i + 1, j.min(b.len()));
                i = j + 1;
            }
            b'\'' => {
                // A char literal ('x', '\n', '\u{1F600}'), not a lifetime.
                let end = if b.get(i + 1) == Some(&b'\\') {
                    code[i + 2..].find('\'').map(|n| i + 2 + n)
                } else if b.get(i + 2) == Some(&b'\'') {
                    Some(i + 2)
                } else {
                    code[i + 1..]
                        .chars()
                        .next()
                        .filter(|c| c.len_utf8() > 1)
                        .and_then(|c| {
                            (b.get(i + 1 + c.len_utf8()) == Some(&b'\''))
                                .then(|| i + 1 + c.len_utf8())
                        })
                };
                match end {
                    Some(end) => {
                        wipe(&mut out, i + 1, end);
                        i = end + 1;
                    }
                    None => i += 1,
                }
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

fn is_raw_string_start(b: &[u8], i: usize) -> bool {
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
        return false;
    }
    let mut j = i + 1;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    b.get(j) == Some(&b'"')
}

fn find_bytes(hay: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    hay.get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

fn line_of(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count() + 1
}

/// The end (exclusive) of the item starting at `start`: just past the first
/// `;` at bracket depth 0 in `skeleton`.
fn item_end(skeleton: &str, start: usize) -> usize {
    let mut depth = 0i32;
    for (i, c) in skeleton[start..].char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ';' if depth <= 0 => return start + i + 1,
            _ => {}
        }
    }
    skeleton.len()
}

/// The body of the block whose `{` is at `open` in `skeleton` (exclusive of
/// both braces), as a range.
fn block(skeleton: &str, open: usize) -> std::ops::Range<usize> {
    let mut depth = 0i32;
    for (i, c) in skeleton[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return open + 1..open + i;
                }
            }
            _ => {}
        }
    }
    open + 1..skeleton.len()
}

/// The first string literal in `text[range]`, unescaped only for `\"`.
fn first_string(text: &str, range: std::ops::Range<usize>) -> Option<String> {
    Regex::new(r#""((?:[^"\\]|\\.)*)""#)
        .ok()?
        .captures(&text[range])
        .map(|c| c[1].replace("\\\"", "\""))
}

/// The string argument of `.<method>(` inside `text[range]`, when called.
fn builder_arg(
    text: &str,
    skeleton: &str,
    range: std::ops::Range<usize>,
    method: &str,
) -> Option<String> {
    let needle = format!(".{method}(");
    let at = skeleton[range.clone()].find(&needle)? + range.start;
    let open = at + needle.len() - 1;
    let mut depth = 0i32;
    let mut close = range.end;
    for (i, c) in skeleton[open..range.end].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = open + i;
                    break;
                }
            }
            _ => {}
        }
    }
    first_string(text, open..close).or_else(|| Some(String::new()))
}

/// A `const NAME: <Type> = ...;` item.
#[derive(Debug, Clone)]
pub struct ConstDef {
    pub path: String,
    pub line: usize,
    pub name: String,
    /// The first string literal: the setting key or the worker name.
    pub id: String,
    /// The reason given to the annotation (`.unconsumed`, `.not_enqueued`).
    pub annotation: Option<String>,
    span: std::ops::Range<usize>,
}

/// Every `const NAME: <ty> = ...;` in production code, with the string
/// argument of `.<annotation>(..)` when the definition calls it.
pub fn const_defs(sources: &[SourceText], ty: &str, annotation: &str) -> Result<Vec<ConstDef>> {
    let decl = Regex::new(&format!(r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*{ty}\s*="))?;
    let mut out = Vec::new();
    for src in sources {
        for m in decl.captures_iter(&src.skeleton) {
            let Some(whole) = m.get(0) else { continue };
            let end = item_end(&src.skeleton, whole.end());
            let span = whole.start()..end;
            let Some(id) = first_string(&src.code, whole.end()..end) else {
                continue;
            };
            out.push(ConstDef {
                path: src.path.clone(),
                line: line_of(&src.code, whole.start()),
                name: m[1].to_owned(),
                id,
                annotation: builder_arg(&src.code, &src.skeleton, whole.end()..end, annotation),
                span,
            });
        }
    }
    Ok(out)
}

/// Whether production code reads the setting `def`: `&NAME` or `NAME.<x>`
/// (possibly path-qualified) outside its definition, or its key as a string
/// literal outside its definition (a slice that cannot depend on the owner
/// reads the key by name).
pub fn setting_is_read(sources: &[SourceText], def: &ConstDef) -> Result<bool> {
    let name = regex::escape(&def.name);
    let by_name = Regex::new(&format!(r"&\s*(?:\w+::)*{name}\b|\b{name}\s*\.\s*\w"))?;
    let key = format!("\"{}\"", def.id);
    Ok(sources.iter().any(|src| {
        let outside = |at: usize| src.path != def.path || !def.span.contains(&at);
        by_name.find_iter(&src.skeleton).any(|m| outside(m.start()))
            || src.code.match_indices(&key).any(|(at, _)| outside(at))
    }))
}

/// Whether production code enqueues the worker `def`: any mention of its
/// const outside its definition, a re-export, or a line that is only
/// `&NAME` (the `Worker::def` body). That covers `NAME.new_job(..)`,
/// `CronEntry::new(.., NAME)` and a binding passed on.
pub fn worker_is_enqueued(sources: &[SourceText], def: &ConstDef) -> Result<bool> {
    let name = regex::escape(&def.name);
    let mention = Regex::new(&format!(r"\b{name}\b"))?;
    let def_body = Regex::new(&format!(r"^&\s*(?:\w+::)*{name}$"))?;
    Ok(sources.iter().any(|src| {
        mention.find_iter(&src.skeleton).any(|m| {
            if src.path == def.path && def.span.contains(&m.start()) {
                return false;
            }
            let line_start = src.skeleton[..m.start()].rfind('\n').map_or(0, |n| n + 1);
            let line_end = src.skeleton[m.start()..]
                .find('\n')
                .map_or(src.skeleton.len(), |n| m.start() + n);
            let line = src.skeleton[line_start..line_end].trim();
            !(def_body.is_match(line)
                || line.starts_with("use ")
                || line.starts_with("pub use ")
                || line.starts_with("pub(crate) use "))
        })
    }))
}

/// A hook trait's default method no production implementation overrides.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MissingOverride {
    pub trait_name: String,
    pub method: String,
    pub implementor: String,
    pub path: String,
    pub line: usize,
}

impl MissingOverride {
    /// The `[hook_defaults]` key that allows it.
    pub fn key(&self) -> String {
        format!(
            "{}::{} for {}",
            self.trait_name, self.method, self.implementor
        )
    }
}

/// The methods declared directly in a trait or impl body (`skeleton[body]`):
/// name → whether it has a body.
fn methods(fn_re: &Regex, skeleton: &str, body: std::ops::Range<usize>) -> BTreeMap<String, bool> {
    let text = &skeleton[body];
    let mut out = BTreeMap::new();
    let mut depth = 0i32;
    let mut last = 0;
    for m in fn_re.captures_iter(text) {
        let Some(whole) = m.get(0) else { continue };
        for c in text[last..whole.start()].chars() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        last = whole.start();
        if depth != 0 {
            continue;
        }
        let mut paren = 0i32;
        let mut has_body = false;
        for c in text[whole.end()..].chars() {
            match c {
                '(' | '[' => paren += 1,
                ')' | ']' => paren -= 1,
                ';' if paren <= 0 => break,
                '{' if paren <= 0 => {
                    has_body = true;
                    break;
                }
                _ => {}
            }
        }
        out.insert(m[1].to_owned(), has_body);
    }
    out
}

/// Production implementations of hook traits (traits defined in
/// `crates/features/<slice>/src/hooks.rs`) that leave a default method to
/// its default body.
pub fn missing_overrides(sources: &[SourceText]) -> Result<Vec<MissingOverride>> {
    let fn_re = Regex::new(r"\bfn\s+(\w+)")?;
    let trait_re = Regex::new(r"\bpub\s+trait\s+(\w+)[^{;]*\{")?;
    let impl_re = Regex::new(
        r"\bimpl(?:\s*<[^>{]*>)?\s+((?:\w+::)*(\w+))(?:\s*<[^>{]*>)?\s+for\s+((?:\w+::)*\w+)[^{;]*\{",
    )?;
    let hook_file = Regex::new(r"^crates/features/[^/]+/src/hooks\.rs$")?;
    let mut defaults: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for src in sources.iter().filter(|s| hook_file.is_match(&s.path)) {
        for m in trait_re.captures_iter(&src.skeleton) {
            let Some(whole) = m.get(0) else { continue };
            let body = block(&src.skeleton, whole.end() - 1);
            let with_body: BTreeSet<String> = methods(&fn_re, &src.skeleton, body)
                .into_iter()
                .filter_map(|(name, body)| body.then_some(name))
                .collect();
            if !with_body.is_empty() {
                defaults
                    .entry(m[1].to_owned())
                    .or_default()
                    .extend(with_body);
            }
        }
    }
    let mut out = Vec::new();
    for src in sources {
        for m in impl_re.captures_iter(&src.skeleton) {
            let trait_name = &m[2];
            let Some(defaulted) = defaults.get(trait_name) else {
                continue;
            };
            let Some(whole) = m.get(0) else { continue };
            let present = methods(&fn_re, &src.skeleton, block(&src.skeleton, whole.end() - 1));
            let implementor = m[3].rsplit("::").next().unwrap_or(&m[3]).to_owned();
            for method in defaulted.iter().filter(|d| !present.contains_key(*d)) {
                out.push(MissingOverride {
                    trait_name: trait_name.to_owned(),
                    method: method.clone(),
                    implementor: implementor.clone(),
                    path: src.path.clone(),
                    line: line_of(&src.skeleton, whole.start()),
                });
            }
        }
    }
    out.sort();
    Ok(out)
}

/// A `SIMPLIFIED(<ids>)` marker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub id: String,
    pub path: String,
    pub line: usize,
}

/// Every `SIMPLIFIED(<id>[, <id>...])` marker in `sources` (tests included).
pub fn markers(sources: &[SourceText]) -> Result<Vec<Marker>> {
    let marker = Regex::new(r"SIMPLIFIED\(([^)]*)\)")?;
    let mut out = Vec::new();
    for src in sources {
        for m in marker.captures_iter(&src.text) {
            let Some(whole) = m.get(0) else { continue };
            let line = line_of(&src.text, whole.start());
            for id in m[1].split(',').map(str::trim).filter(|s| !s.is_empty()) {
                out.push(Marker {
                    id: id.to_owned(),
                    path: src.path.clone(),
                    line,
                });
            }
        }
    }
    Ok(out)
}

/// Every ledger entry by id, with its owner.
type EntryIndex<'a> = BTreeMap<&'a str, (&'a str, &'a crate::ledger::Entry)>;

fn verified<'a>(entries: &EntryIndex<'a>, id: &str) -> Option<(&'a str, &'a crate::ledger::Entry)> {
    entries
        .get(id)
        .filter(|(_, e)| e.status == Status::Verified)
        .copied()
}

/// Every wiring problem, empty when the port passes.
pub fn check_wiring(
    sources: &[SourceText],
    ledgers: &Ledgers,
    allow: &Allowances,
) -> Result<Vec<String>> {
    let entries: EntryIndex = ledgers
        .iter()
        .flat_map(|(owner, l)| {
            l.entries
                .iter()
                .map(move |e| (e.id.as_str(), (owner.as_str(), e)))
        })
        .collect();
    let mut problems = simplified_problems(sources, &entries)?;
    problems.extend(annotated_problems(
        sources,
        &entries,
        &Annotated {
            ty: "SettingDef",
            annotation: "unconsumed",
            what: "setting",
            unused: "is registered but no code reads it; read it",
            used: "is read",
            ledger_prefix: "config:",
            is_used: setting_is_read,
        },
    )?);
    problems.extend(annotated_problems(
        sources,
        &entries,
        &Annotated {
            ty: "WorkerDef",
            annotation: "not_enqueued",
            what: "worker",
            unused: "is registered but nothing enqueues it (no `new_job`, no cron entry); enqueue it",
            used: "is enqueued",
            ledger_prefix: "job:",
            is_used: worker_is_enqueued,
        },
    )?);
    problems.extend(hook_default_problems(sources, allow)?);
    Ok(problems)
}

/// `SIMPLIFIED` markers and notes on `verified` entries without `unobservable`.
fn simplified_problems(sources: &[SourceText], entries: &EntryIndex) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    let mut flagged = BTreeSet::new();
    for m in markers(sources)? {
        if let Some((owner, e)) = verified(entries, &m.id)
            && e.unobservable.trim().is_empty()
            && flagged.insert(m.id.clone())
        {
            problems.push(format!(
                "{owner}: {} is verified but {}:{} marks it SIMPLIFIED; make it `ported` or give an `unobservable` reason",
                m.id, m.path, m.line
            ));
        }
    }
    for (id, (owner, e)) in entries {
        if e.status == Status::Verified
            && e.notes.contains("SIMPLIFIED:")
            && e.unobservable.trim().is_empty()
            && flagged.insert((*id).to_owned())
        {
            problems.push(format!(
                "{owner}: {id} is verified but its notes name a SIMPLIFIED gap; make it `ported` or give an `unobservable` reason"
            ));
        }
    }
    Ok(problems)
}

/// One kind of const whose use is checked, with the annotation that excuses
/// an unused one.
struct Annotated {
    ty: &'static str,
    annotation: &'static str,
    what: &'static str,
    unused: &'static str,
    used: &'static str,
    ledger_prefix: &'static str,
    is_used: fn(&[SourceText], &ConstDef) -> Result<bool>,
}

fn annotated_problems(
    sources: &[SourceText],
    entries: &EntryIndex,
    kind: &Annotated,
) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    for def in const_defs(sources, kind.ty, kind.annotation)? {
        let used = (kind.is_used)(sources, &def)?;
        let (what, annotation) = (kind.what, kind.annotation);
        match (&def.annotation, used) {
            (None, false) => problems.push(format!(
                "{}:{}: {what} `{}` ({}) {} or mark it `.{annotation}(\"<what is missing>\")`",
                def.path, def.line, def.id, def.name, kind.unused
            )),
            (Some(_), true) => problems.push(format!(
                "{}:{}: {what} `{}` ({}) {} but still marked `.{annotation}`; drop the marker",
                def.path, def.line, def.id, def.name, kind.used
            )),
            _ => {}
        }
        let id = format!("{}{}", kind.ledger_prefix, def.id);
        if def.annotation.is_some()
            && let Some((owner, _)) = verified(entries, &id)
        {
            problems.push(format!(
                "{owner}: {id} is verified but its {what} is marked `.{annotation}`; make it `ported`"
            ));
        }
    }
    Ok(problems)
}

/// Hook defaults left in place without an allowance, and stale allowances.
fn hook_default_problems(sources: &[SourceText], allow: &Allowances) -> Result<Vec<String>> {
    let mut problems = Vec::new();
    let missing = missing_overrides(sources)?;
    let keys: BTreeSet<String> = missing.iter().map(MissingOverride::key).collect();
    for m in &missing {
        if !allow.hook_defaults.contains_key(&m.key()) {
            problems.push(format!(
                "{}:{}: `{}` keeps the default (no-op) `{}::{}`; implement it or list `\"{}\"` under [hook_defaults] in {WIRING_TOML} with a reason",
                m.path, m.line, m.implementor, m.trait_name, m.method, m.key()
            ));
        }
    }
    for (key, reason) in &allow.hook_defaults {
        if !keys.contains(key) {
            problems.push(format!(
                "{WIRING_TOML}: [hook_defaults] \"{key}\" is stale (the method is implemented or gone)"
            ));
        } else if reason.trim().is_empty() {
            problems.push(format!(
                "{WIRING_TOML}: [hook_defaults] \"{key}\" has no reason"
            ));
        }
    }
    Ok(problems)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a failed scan must fail the test")]
mod tests {
    use super::*;

    fn src(path: &str, text: &str) -> SourceText {
        SourceText::new(path, text)
    }

    #[test]
    fn blank_hides_comments_strings_and_chars_but_keeps_offsets() {
        let code =
            "let a = \"{ x; }\"; // { y\nlet b = '{'; /* } */ let c = r#\"}\"#;\nfn f<'a>() {}\n";
        let s = blank(code);
        assert_eq!(s.len(), code.len());
        assert_eq!(s.matches('{').count(), 1, "{s}");
        assert_eq!(s.matches('}').count(), 1, "{s}");
        assert!(s.contains("fn f<'a>()"));
    }

    #[test]
    fn code_is_cut_at_cfg_test_and_tests_dirs_have_none() {
        let s = src(
            "crates/x/src/a.rs",
            "fn a() {}\n#[cfg(test)]\nmod tests { fn b() {} }\n",
        );
        assert_eq!(s.code, "fn a() {}\n");
        assert!(src("crates/x/tests/a.rs", "fn a() {}").code.is_empty());
    }

    #[test]
    fn unread_settings_are_found_and_reads_by_ref_field_or_key_count() {
        let sources = vec![
            src(
                "crates/f/src/settings.rs",
                "pub const A: SettingDef = SettingDef::new(\"f.a\", \"f\", \"A\", SettingKind::Bool);\n\
                 pub const B: SettingDef = SettingDef::new(\"f.b\", \"f\", \"B\", SettingKind::Bool).unconsumed(\"later\");\n\
                 pub const C: SettingDef = SettingDef::new(\"f.c\", \"f\", \"C\", SettingKind::Bool);\n\
                 pub const D: SettingDef = SettingDef::new(\"f.d\", \"f\", \"D\", SettingKind::Bool);\n\
                 pub fn defs() -> Vec<SettingDef> { vec![A, B, C, D] }\n",
            ),
            src(
                "crates/f/src/use.rs",
                "fn r(c: &Config) { c.typed(&settings::A); let _ = C.key; }\n// &D\n",
            ),
            src(
                "crates/g/src/read.rs",
                "fn r(c: &Config) { c.get(\"f.d\"); }\n",
            ),
        ];
        let defs = const_defs(&sources, "SettingDef", "unconsumed").unwrap();
        let read: Vec<(&str, bool, bool)> = defs
            .iter()
            .map(|d| {
                (
                    d.name.as_str(),
                    setting_is_read(&sources, d).unwrap(),
                    d.annotation.is_some(),
                )
            })
            .collect();
        assert_eq!(
            read,
            vec![
                ("A", true, false),
                ("B", false, true),
                ("C", true, false),
                ("D", true, false)
            ]
        );
    }

    #[test]
    fn workers_count_as_enqueued_by_new_job_cron_or_binding_not_by_def_or_use() {
        let sources = vec![
            src(
                "crates/f/src/jobs.rs",
                "pub const W: WorkerDef = WorkerDef::new(\"Mydia.Jobs.W\");\n\
                 pub const X: WorkerDef = WorkerDef::new(\"Mydia.Jobs.X\");\n\
                 pub const Y: WorkerDef = WorkerDef::new(\"Mydia.Jobs.Y\").not_enqueued(\"no caller\");\n\
                 impl Worker for YWorker { fn def(&self) -> &WorkerDef {\n        &Y\n    } }\n\
                 fn cron() -> Vec<CronEntry> { vec![CronEntry::new(\"* * * * *\", X)] }\n",
            ),
            src(
                "crates/f/src/lib.rs",
                "pub use jobs::{W, Y};\nfn go() { let def = crate::jobs::W; def.new_job(json!({})); }\n",
            ),
            src("crates/f/tests/t.rs", "fn t() { Y.new_job(json!({})); }\n"),
        ];
        let defs = const_defs(&sources, "WorkerDef", "not_enqueued").unwrap();
        let got: Vec<(&str, bool)> = defs
            .iter()
            .map(|d| (d.name.as_str(), worker_is_enqueued(&sources, d).unwrap()))
            .collect();
        assert_eq!(got, vec![("W", true), ("X", true), ("Y", false)]);
        assert_eq!(defs[2].annotation.as_deref(), Some("no caller"));
    }

    #[test]
    fn production_impls_that_keep_hook_defaults_are_found() {
        let sources = vec![
            src(
                "crates/features/lib/src/hooks.rs",
                "pub trait Paths: Send {\n    async fn roots(&self) -> Vec<String>;\n    async fn extra(&self, _id: &str) -> Result<Vec<String>, String> {\n        Ok(Vec::new())\n    }\n    fn other(&self) -> bool { false }\n}\n",
            ),
            src(
                "crates/features/set/src/dir.rs",
                "#[async_trait]\nimpl mydia_lib::hooks::Paths for Directory {\n    async fn roots(&self) -> Vec<String> { vec![] }\n    fn other(&self) -> bool { true }\n}\n",
            ),
            src(
                "crates/features/set/tests/fake.rs",
                "impl Paths for Fake { async fn roots(&self) -> Vec<String> { vec![] } }\n",
            ),
        ];
        let missing = missing_overrides(&sources).unwrap();
        assert_eq!(missing.len(), 1);
        assert_eq!(missing[0].key(), "Paths::extra for Directory");
        assert_eq!(missing[0].line, 2);
    }

    #[test]
    fn markers_split_ids() {
        let sources = vec![src("web/src/a.tsx", "// SIMPLIFIED(page:/a, job:B): x\n")];
        let ids: Vec<String> = markers(&sources)
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, vec!["page:/a", "job:B"]);
    }
}
