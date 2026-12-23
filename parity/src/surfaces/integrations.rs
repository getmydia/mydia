//! `integration:` surfaces: adapter modules for the four pluggable areas.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::{SourceFile, Surface, SurfaceKind, code_lines, first_defmodule};

/// Directories (below the mydia root) holding adapters, with their area name.
pub const AREAS: [(&str, &str); 4] = [
    ("download_client", "lib/mydia/downloads/client/"),
    ("indexer", "lib/mydia/indexers/adapter/"),
    ("metadata", "lib/mydia/metadata/provider/"),
    ("subtitle", "lib/mydia/subtitles/provider/"),
];

/// The adapter name of a `.ex` file below `dir`: its path relative to `dir`,
/// without `.ex`, with `/` turned into `.` and any `providers` directory left out.
/// `debrid/providers/real_debrid.ex` is `debrid.real_debrid`; `jackett.ex` is
/// `jackett`.
pub fn adapter_name(dir: &str, path: &str) -> Option<String> {
    let rel = path.strip_prefix(dir)?.strip_suffix(".ex")?;
    let parts: Vec<&str> = rel.split('/').filter(|p| *p != "providers").collect();
    Some(parts.join("."))
}

/// One surface per `.ex` file anywhere below `dir` whose [`adapter_name`] is not
/// in `deny`. Nested files are listed too, so a new helper in a subdirectory shows
/// up as a surface to deny instead of a new adapter being silently skipped.
pub fn extract(area: &str, dir: &str, files: &[SourceFile], deny: &[String]) -> Vec<Surface> {
    let mut out = Vec::new();
    for file in files {
        let Some(name) = adapter_name(dir, &file.path) else {
            continue;
        };
        if deny.contains(&name) {
            continue;
        }
        let (line, module) = first_defmodule(&code_lines(&file.text)).unwrap_or((1, String::new()));
        out.push(Surface::new(
            SurfaceKind::Integration,
            format!("integration:{area}:{name}"),
            &file.path,
            line,
            module,
        ));
    }
    out
}

/// [`extract`] over every `(area, dir, files)`, failing when a `deny` entry names
/// no file in any area (a stale denylist hides nothing and should go).
pub fn extract_all(
    areas: &[(&str, &str, Vec<SourceFile>)],
    deny: &[String],
) -> Result<Vec<Surface>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (area, dir, files) in areas {
        seen.extend(files.iter().filter_map(|f| adapter_name(dir, &f.path)));
        out.extend(extract(area, dir, files, deny));
    }
    let stale: Vec<&str> = deny
        .iter()
        .filter(|d| !seen.contains(*d))
        .map(String::as_str)
        .collect();
    if !stale.is_empty() {
        bail!(
            "[integrations] deny entries match no adapter file: {}",
            stale.join(", ")
        );
    }
    Ok(out)
}
