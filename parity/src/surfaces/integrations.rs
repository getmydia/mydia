//! `integration:` surfaces: adapter modules for the four pluggable areas.

use super::{SourceFile, Surface, SurfaceKind, code_lines, first_defmodule};

/// Directories (below the mydia root) holding adapters, with their area name.
pub const AREAS: [(&str, &str); 4] = [
    ("download_client", "lib/mydia/downloads/client/"),
    ("indexer", "lib/mydia/indexers/adapter/"),
    ("metadata", "lib/mydia/metadata/provider/"),
    ("subtitle", "lib/mydia/subtitles/provider/"),
];

/// One surface per `.ex` file directly inside an area directory whose file stem is
/// not in `deny`. Files in subdirectories are helpers and never adapters.
pub fn extract(area: &str, dir: &str, files: &[SourceFile], deny: &[String]) -> Vec<Surface> {
    let mut out = Vec::new();
    for file in files {
        let Some(name) = file
            .path
            .strip_prefix(dir)
            .filter(|rest| !rest.contains('/'))
            .and_then(|rest| rest.strip_suffix(".ex"))
        else {
            continue;
        };
        if deny.iter().any(|d| d == name) {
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
