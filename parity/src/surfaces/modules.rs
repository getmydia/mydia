//! `module:` surfaces: hand-listed shared Elixir modules tracked as a unit.

use anyhow::{Result, bail};

use super::{SourceFile, Surface, SurfaceKind, code_lines, first_defmodule};

pub const TRACKED: &[&str] = &["lib/mydia/library/release_parser.ex"];

pub fn extract(files: &[SourceFile]) -> Result<Vec<Surface>> {
    let mut out = Vec::new();
    for file in files {
        let Some((line, module)) = first_defmodule(&code_lines(&file.text)) else {
            bail!("{}: tracked module has no defmodule", file.path);
        };
        out.push(Surface::new(
            SurfaceKind::Module,
            format!("module:{module}"),
            &file.path,
            line,
            module,
        ));
    }
    Ok(out)
}
