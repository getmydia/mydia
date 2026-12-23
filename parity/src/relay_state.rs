//! `parity relay-state`: what the two relays left behind after a replay.
//!
//! Each side's data directory holds its SQLite file and its file trees
//! (player logs, backup slots). The comparison covers:
//!
//! - every table's rows, as a multiset, without the columns the state
//!   config ignores (each with its reason). Text that is a JSON object or
//!   array is compared as parsed JSON (key order aside), after the config's
//!   `json_ignore` paths are dropped;
//! - every file in the trees, by path and content: a `.gz` file by its
//!   decompressed content, a text file of JSON lines line by line as parsed
//!   JSON;
//! - the fake upstream's per-route request counts, left against right.
//!
//! The config's `normalise` rules (regex, replacement, reason) rewrite
//! random parts of every text value and file path before comparing (the
//! random suffix of a player log file name, a backup slot generation, a
//! report code).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use regex::Regex;
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, Statement};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::relay_upstream::Counts;
use crate::replay::{normalize, unified_diff};

/// `parity/relay/state.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateConfig {
    /// The SQLite file's name inside each data directory.
    #[serde(default = "default_db")]
    pub db: String,
    /// File trees compared, relative to each data directory.
    #[serde(default)]
    pub trees: Vec<String>,
    /// Rewrites applied to every text value and every file path.
    #[serde(default)]
    pub normalise: Vec<Normalise>,
    /// Per-table rules; a table not listed is compared whole.
    #[serde(default)]
    pub table: BTreeMap<String, TableRule>,
}

fn default_db() -> String {
    "relay.db".to_owned()
}

/// A rewrite of random parts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Normalise {
    /// A regex (`regex` crate syntax).
    pub pattern: String,
    /// Its replacement (`$1` refers to a group).
    pub replace: String,
    pub reason: String,
}

/// What a table's comparison leaves out.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableRule {
    /// Column to the reason it is not compared.
    #[serde(default)]
    pub ignore: BTreeMap<String, String>,
    /// JSON column to its ignored paths (replay path syntax), each with its
    /// reason.
    #[serde(default)]
    pub json_ignore: BTreeMap<String, BTreeMap<String, String>>,
    /// Rows left out of the comparison: those whose `column` (as text)
    /// matches `pattern`, each with its reason.
    #[serde(default)]
    pub exclude_rows: Vec<ExcludeRows>,
}

/// One [`TableRule::exclude_rows`] entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExcludeRows {
    pub column: String,
    pub pattern: String,
    pub reason: String,
}

impl StateConfig {
    /// Parses and checks a config: every reason given, every regex and
    /// path valid.
    pub fn parse(text: &str) -> Result<StateConfig> {
        let cfg: StateConfig = toml::from_str(text)?;
        for n in &cfg.normalise {
            Regex::new(&n.pattern).with_context(|| format!("normalise {:?}", n.pattern))?;
            if n.reason.trim().is_empty() {
                bail!("normalise {:?} has no reason", n.pattern);
            }
        }
        for (table, rule) in &cfg.table {
            for (col, reason) in &rule.ignore {
                if reason.trim().is_empty() {
                    bail!("table {table}: ignore {col} has no reason");
                }
            }
            for ex in &rule.exclude_rows {
                Regex::new(&ex.pattern)
                    .with_context(|| format!("table {table}: exclude_rows {:?}", ex.pattern))?;
                if ex.reason.trim().is_empty() {
                    bail!("table {table}: exclude_rows on {} has no reason", ex.column);
                }
            }
            for (col, paths) in &rule.json_ignore {
                for (path, reason) in paths {
                    crate::replay::parse_path(path)
                        .with_context(|| format!("table {table}: json_ignore {col}"))?;
                    if reason.trim().is_empty() {
                        bail!("table {table}: json_ignore {col} {path} has no reason");
                    }
                }
            }
        }
        Ok(cfg)
    }

    fn rewrites(&self) -> Result<Vec<(Regex, &str)>> {
        self.normalise
            .iter()
            .map(|n| Ok((Regex::new(&n.pattern)?, n.replace.as_str())))
            .collect()
    }
}

/// One compared part: a table, a tree or the upstream counts.
#[derive(Debug)]
pub struct Section {
    pub name: String,
    /// What was compared, e.g. `12 rows`.
    pub summary: String,
    /// A unified diff (left, right) when the two sides differ.
    pub diff: Option<String>,
}

/// Everything `relay-state` found.
#[derive(Debug, Default)]
pub struct StateReport {
    pub sections: Vec<Section>,
    /// Worth a look, not a failure (requests the fake upstream had no
    /// recording for).
    pub warnings: Vec<String>,
}

impl StateReport {
    /// The sections that differ.
    pub fn differences(&self) -> Vec<&Section> {
        self.sections.iter().filter(|s| s.diff.is_some()).collect()
    }
}

/// Compares the data directories `left` and `right` (and the upstream
/// counts, when given).
pub async fn compare(
    left: &Path,
    right: &Path,
    cfg: &StateConfig,
    counts: Option<&Counts>,
) -> Result<StateReport> {
    let rewrites = cfg.rewrites()?;
    let mut report = StateReport::default();
    compare_tables(left, right, cfg, &rewrites, &mut report).await?;
    for tree in &cfg.trees {
        let l = tree_lines(&left.join(tree), &rewrites)?;
        let r = tree_lines(&right.join(tree), &rewrites)?;
        report
            .sections
            .push(section(format!("files {tree}/"), "files", &l, &r));
    }
    if let Some(c) = counts {
        let lines = |m: &BTreeMap<String, u64>| -> Vec<String> {
            m.iter().map(|(k, n)| format!("{n:>4}  {k}")).collect()
        };
        report.sections.push(section(
            "upstream requests".to_owned(),
            "routes",
            &lines(&c.left),
            &lines(&c.right),
        ));
        for k in &c.missed {
            report
                .warnings
                .push(format!("fake upstream had no recording for {k}"));
        }
    }
    Ok(report)
}

/// A section from two sorted line lists.
fn section(name: String, unit: &str, left: &[String], right: &[String]) -> Section {
    let text = |lines: &[String]| {
        let mut t = lines.join("\n");
        t.push('\n');
        t
    };
    let diff = (left != right).then(|| unified_diff(&text(left), &text(right)));
    let summary = if left.len() == right.len() {
        format!("{} {unit}", left.len())
    } else {
        format!("{} {unit} left, {} right", left.len(), right.len())
    };
    Section {
        name,
        summary,
        diff,
    }
}

async fn open(dir: &Path, cfg: &StateConfig) -> Result<DatabaseConnection> {
    let path = dir.join(&cfg.db);
    if !path.is_file() {
        bail!("no database at {}", path.display());
    }
    // `sqlite:<path>`, not `sqlite://<path>`: a URL parser reads a Windows
    // drive (`C:`) after `//` as a host and port.
    Database::connect(format!("sqlite:{}?mode=ro", path.display()))
        .await
        .with_context(|| format!("opening {}", path.display()))
}

async fn strings(
    db: &DatabaseConnection,
    sql: &str,
    width: usize,
) -> Result<Vec<Vec<Option<String>>>> {
    let rows = db
        .query_all_raw(Statement::from_string(db.get_database_backend(), sql))
        .await
        .with_context(|| format!("running {sql}"))?;
    rows.iter()
        .map(|row| {
            (0..width)
                .map(|i| Ok(row.try_get_by_index::<Option<String>>(i)?))
                .collect()
        })
        .collect()
}

async fn tables(db: &DatabaseConnection) -> Result<BTreeSet<String>> {
    Ok(strings(
        db,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        1,
    )
    .await?
    .into_iter()
    .filter_map(|mut r| r.pop().flatten())
    .collect())
}

async fn columns(db: &DatabaseConnection, table: &str) -> Result<Vec<String>> {
    Ok(strings(
        db,
        &format!(
            "SELECT name FROM pragma_table_info('{}') ORDER BY cid",
            table.replace('\'', "''")
        ),
        1,
    )
    .await?
    .into_iter()
    .filter_map(|mut r| r.pop().flatten())
    .collect())
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

async fn compare_tables(
    left: &Path,
    right: &Path,
    cfg: &StateConfig,
    rewrites: &[(Regex, &str)],
    report: &mut StateReport,
) -> Result<()> {
    let (ldb, rdb) = (open(left, cfg).await?, open(right, cfg).await?);
    let (lt, rt) = (tables(&ldb).await?, tables(&rdb).await?);
    for name in cfg.table.keys() {
        if !lt.contains(name) && !rt.contains(name) {
            bail!("state config names table {name}, which neither database has");
        }
    }
    for table in lt.union(&rt) {
        let none = TableRule::default();
        let rule = cfg.table.get(table).unwrap_or(&none);
        if !lt.contains(table) || !rt.contains(table) {
            report.sections.push(Section {
                name: format!("table {table}"),
                summary: "missing on one side".to_owned(),
                diff: Some(format!(
                    "--- left\n+++ right\n{}table {table}\n",
                    if lt.contains(table) { "-" } else { "+" }
                )),
            });
            continue;
        }
        let (lc, rc) = (columns(&ldb, table).await?, columns(&rdb, table).await?);
        for col in rule
            .ignore
            .keys()
            .chain(rule.json_ignore.keys())
            .chain(rule.exclude_rows.iter().map(|e| &e.column))
        {
            if !lc.contains(col) && !rc.contains(col) {
                bail!("state config: table {table} has no column {col}");
            }
        }
        if lc != rc {
            report
                .sections
                .push(section(format!("columns of {table}"), "columns", &lc, &rc));
            continue;
        }
        let kept: Vec<&String> = lc
            .iter()
            .filter(|c| !rule.ignore.contains_key(*c))
            .collect();
        let l = rows(&ldb, table, &kept, rule, rewrites).await?;
        let r = rows(&rdb, table, &kept, rule, rewrites).await?;
        report
            .sections
            .push(section(format!("table {table}"), "rows", &l, &r));
    }
    Ok(())
}

/// Each row as canonical JSON text, sorted.
async fn rows(
    db: &DatabaseConnection,
    table: &str,
    kept: &[&String],
    rule: &TableRule,
    rewrites: &[(Regex, &str)],
) -> Result<Vec<String>> {
    let select = if kept.is_empty() {
        "1".to_owned()
    } else {
        kept.iter()
            .map(|c| {
                let c = quote_ident(c);
                format!(
                    "typeof({c}), CASE typeof({c}) WHEN 'blob' THEN hex({c}) ELSE CAST({c} AS TEXT) END"
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let row_filters = rule
        .exclude_rows
        .iter()
        .map(|e| Ok((Regex::new(&e.pattern)?, quote_ident(&e.column))))
        .collect::<Result<Vec<_>>>()?;
    let width = kept.len() * 2;
    let mut columns: Vec<String> = if kept.is_empty() && !row_filters.is_empty() {
        Vec::new()
    } else {
        vec![select]
    };
    columns.extend(
        row_filters
            .iter()
            .map(|(_, col)| format!("CAST({col} AS TEXT)")),
    );
    let sql = format!("SELECT {} FROM {}", columns.join(", "), quote_ident(table));
    let raw = strings(db, &sql, width + row_filters.len()).await?;
    let mut out = Vec::with_capacity(raw.len());
    for row in raw {
        let excluded = row_filters.iter().enumerate().any(|(i, (re, _))| {
            row[width + i]
                .as_deref()
                .is_some_and(|text| re.is_match(text))
        });
        if excluded {
            continue;
        }
        let mut obj = Map::new();
        for (i, col) in kept.iter().enumerate() {
            let kind = row[2 * i].as_deref().unwrap_or("null");
            let text = row[2 * i + 1].clone();
            let ignore: Vec<String> = rule
                .json_ignore
                .get(*col)
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            obj.insert((*col).clone(), cell(kind, text, &ignore, rewrites)?);
        }
        let row = normalize(Value::Object(obj), &[], &BTreeMap::new())?;
        out.push(serde_json::to_string(&row)?);
    }
    out.sort();
    Ok(out)
}

fn rewrite(text: &str, rewrites: &[(Regex, &str)]) -> String {
    rewrites.iter().fold(text.to_owned(), |t, (re, with)| {
        re.replace_all(&t, *with).into_owned()
    })
}

/// One value: `null`, an integer, `real:<text>`, `blob:<hex>`, parsed JSON
/// for a JSON object or array, else the (normalised) text.
fn cell(
    kind: &str,
    text: Option<String>,
    json_ignore: &[String],
    rewrites: &[(Regex, &str)],
) -> Result<Value> {
    let Some(text) = text else {
        return Ok(Value::Null);
    };
    Ok(match kind {
        "integer" => text
            .parse::<i64>()
            .map_or_else(|_| Value::String(text.clone()), Value::from),
        "real" => Value::String(format!("real:{text}")),
        "blob" => Value::String(format!("blob:{text}")),
        _ => {
            let text = rewrite(&text, rewrites);
            match serde_json::from_str::<Value>(&text) {
                Ok(v @ (Value::Object(_) | Value::Array(_))) => {
                    normalize(v, json_ignore, &BTreeMap::new())?
                }
                _ => Value::String(text),
            }
        }
    })
}

/// One line per file under `root`: normalised path and a content digest.
fn tree_lines(root: &Path, rewrites: &[(Regex, &str)]) -> Result<Vec<String>> {
    let mut files = Vec::new();
    walk(root, root, &mut files)?;
    let mut out = Vec::with_capacity(files.len());
    for (rel, path) in files {
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let name = rewrite(&rel, rewrites);
        let line = if Path::new(&rel)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gz"))
        {
            let mut plain = Vec::new();
            match flate2::read::MultiGzDecoder::new(&bytes[..]).read_to_end(&mut plain) {
                Ok(_) => format!("{name}  gunzipped {}", content(&plain)),
                Err(_) => format!("{name}  invalid gzip {}", content(&bytes)),
            }
        } else {
            format!("{name}  {}", content(&bytes))
        };
        out.push(line);
    }
    out.sort();
    Ok(out)
}

/// A digest of file content: JSON lines are canonicalised line by line.
fn content(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let lines: Option<Vec<String>> = text
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).ok()?;
                normalize(v, &[], &BTreeMap::new())
                    .ok()
                    .map(|v| v.to_string())
            })
            .collect();
        if let Some(lines) = lines.filter(|l| !l.is_empty()) {
            let canonical = lines.join("\n");
            return format!(
                "{} json lines sha256:{}",
                lines.len(),
                &crate::keys::sha256_hex(canonical.as_bytes())[..16]
            );
        }
    }
    format!(
        "{} bytes sha256:{}",
        bytes.len(),
        &crate::keys::sha256_hex(bytes)[..16]
    )
}

/// Every file below `dir`, as (`/`-separated path relative to `root`,
/// path). A missing directory holds none.
fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", dir.display())),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            walk(root, &path, out)?;
        } else {
            let rel = path
                .strip_prefix(root)?
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// Reads the fake upstream's counts from `<url>/__counts`.
pub async fn fetch_counts(url: &str) -> Result<Counts> {
    crate::replay::install_crypto_provider();
    let url = format!("{}/__counts", url.trim_end_matches('/'));
    let resp = reqwest::get(&url)
        .await
        .with_context(|| format!("fetching {url}"))?;
    let text = resp.text().await?;
    serde_json::from_str(&text).with_context(|| format!("parsing {url}"))
}
