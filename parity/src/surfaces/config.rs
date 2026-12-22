//! `config:` surfaces from the layered-config Ecto schemas.
//!
//! `schema.ex` declares each section with `embeds_one :<section>` /
//! `embeds_many :<section>`, either inline (`... do field ... end`) or by
//! pointing at a module defined in `schema/*.ex`. Each `field :<name>` of a
//! section becomes `config:<section>.<name>`. Fields outside any embed are
//! ignored (there are none today). `*_changeset.ex` files hold no `field`s.

use std::collections::BTreeMap;

use super::{
    CodeLine, SourceFile, Surface, SurfaceKind, code_lines, defmodule_name, leading_atom,
    leading_module,
};

const INLINE_OWNER: &str = "Mydia.Config.Schema";

/// `schema_ex` is `lib/mydia/config/schema.ex`; `modules` are the files below
/// `lib/mydia/config/schema/`.
pub fn extract(schema_ex: &SourceFile, modules: &[SourceFile]) -> Vec<Surface> {
    let parsed: BTreeMap<String, (&SourceFile, Vec<CodeLine>)> = modules
        .iter()
        .filter_map(|f| {
            let lines = code_lines(&f.text);
            let name = lines.iter().find_map(defmodule_name)?;
            Some((name, (f, lines)))
        })
        .collect();

    let lines = code_lines(&schema_ex.text);
    let mut out = Vec::new();
    let mut open: Option<(String, usize)> = None; // (section, indent of its embeds_ line)
    for line in &lines {
        let t = line.trimmed();
        if let Some((section, indent)) = &open {
            if t == "end" && line.indent() == *indent {
                open = None;
            } else if let Some(field) = field_name(t) {
                out.push(Surface::new(
                    SurfaceKind::Config,
                    format!("config:{section}.{field}"),
                    &schema_ex.path,
                    line.no,
                    INLINE_OWNER,
                ));
            }
            continue;
        }
        let Some(rest) = t
            .strip_prefix("embeds_one ")
            .or_else(|| t.strip_prefix("embeds_many "))
        else {
            continue;
        };
        let Some((section, after)) = leading_atom(rest) else {
            continue;
        };
        if t.ends_with(" do") {
            open = Some((section.to_owned(), line.indent()));
        } else if let Some(module) = leading_module(after)
            && let Some((file, mod_lines)) = parsed.get(module)
        {
            out.extend(module_fields(section, module, file, mod_lines));
        }
    }
    out
}

/// Fields of the `embedded_schema do ... end` block of an external module.
fn module_fields(
    section: &str,
    module: &str,
    file: &SourceFile,
    lines: &[CodeLine],
) -> Vec<Surface> {
    let mut out = Vec::new();
    let mut indent = None;
    for line in lines {
        let t = line.trimmed();
        match indent {
            None if t.starts_with("embedded_schema do") => indent = Some(line.indent()),
            Some(i) if t == "end" && line.indent() == i => break,
            Some(_) => {
                if let Some(field) = field_name(t) {
                    out.push(Surface::new(
                        SurfaceKind::Config,
                        format!("config:{section}.{field}"),
                        &file.path,
                        line.no,
                        module,
                    ));
                }
            }
            None => {}
        }
    }
    out
}

fn field_name(t: &str) -> Option<&str> {
    let rest = t
        .strip_prefix("field ")
        .or_else(|| t.strip_prefix("field("))?;
    leading_atom(rest).map(|(name, _)| name)
}
