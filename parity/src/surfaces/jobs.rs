//! `job:` (Oban workers) and `cron:` (Oban.Plugins.Cron crontab) surfaces.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use serde_json::Value;

use super::{SourceFile, Surface, SurfaceKind, code_lines, defmodule_name, first_string};

/// One `job:` per module that declares `use Oban.Worker` as code (a mention in a
/// comment or `@moduledoc` does not count).
pub fn extract_workers(files: &[SourceFile]) -> Vec<Surface> {
    let mut out = Vec::new();
    for file in files {
        let mut module = None;
        for line in code_lines(&file.text) {
            if let Some(name) = defmodule_name(&line) {
                module = Some(name);
            }
            let t = line.trimmed();
            let is_use = t.strip_prefix("use Oban.Worker").is_some_and(|rest| {
                rest.is_empty()
                    || rest.starts_with(',')
                    || rest.starts_with(' ')
                    || rest.starts_with('(')
            });
            if is_use {
                let module = module.clone().unwrap_or_default();
                out.push(Surface::new(
                    SurfaceKind::Job,
                    format!("job:{module}"),
                    &file.path,
                    line.no,
                    module,
                ));
            }
        }
    }
    out
}

/// One `cron:` per tuple in the `Oban.Plugins.Cron` `crontab:` list.
pub fn extract_cron(path: &str, text: &str) -> Result<Vec<Surface>> {
    let lines = code_lines(text);
    let Some(plugin_at) = lines
        .iter()
        .position(|l| l.trimmed().contains("Oban.Plugins.Cron"))
    else {
        return Ok(Vec::new());
    };
    let Some(open_at) = lines[plugin_at..]
        .iter()
        .position(|l| l.trimmed().contains("crontab:"))
        .map(|p| p + plugin_at)
    else {
        bail!("{path}: Oban.Plugins.Cron without a crontab: list");
    };

    // Rebuild the list body (comments already stripped), remembering each line's
    // number so entries can point at their source line.
    let mut body = String::new();
    let mut line_starts: Vec<(usize, usize)> = Vec::new();
    for l in &lines[open_at..] {
        line_starts.push((body.len(), l.no));
        body.push_str(&l.text);
        body.push('\n');
    }
    let list_start = body.find('[').context("crontab: has no list")?;
    let mut depth = 0usize;
    let mut tuple_start = None;
    let mut in_string = false;
    let mut out = Vec::new();
    for (i, c) in body.char_indices().skip_while(|(i, _)| *i < list_start) {
        match c {
            '"' => in_string = !in_string,
            '{' | '[' | '(' if !in_string => {
                if c == '{' && depth == 1 {
                    tuple_start = Some(i);
                }
                depth += 1;
            }
            '}' | ']' | ')' if !in_string => {
                depth -= 1;
                if c == '}'
                    && depth == 1
                    && let Some(start) = tuple_start.take()
                {
                    let line = line_starts
                        .iter()
                        .rev()
                        .find(|(offset, _)| *offset <= start)
                        .map_or(0, |(_, no)| *no);
                    out.push(cron_entry(path, line, &body[start + 1..i])?);
                }
                if depth == 0 {
                    return Ok(out);
                }
            }
            _ => {}
        }
    }
    bail!("{path}: unterminated crontab list")
}

fn cron_entry(path: &str, line: usize, tuple: &str) -> Result<Surface> {
    let (schedule, rest) = first_string(tuple).context("cron tuple without a schedule string")?;
    let rest = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
    let module_end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
        .unwrap_or(rest.len());
    let module = &rest[..module_end];
    if module.is_empty() {
        bail!("cron entry `{schedule}` has no worker module");
    }
    let tail = rest[module_end..].trim();
    let mut id = format!("cron:{schedule} {module}");
    if let Some(args) = tail.split_once("args:").map(|(_, a)| a.trim()) {
        let (value, _) =
            parse_value(args).with_context(|| format!("args of cron `{schedule} {module}`"))?;
        id.push(' ');
        id.push_str(&serde_json::to_string(&value)?);
    }
    Ok(Surface::new(SurfaceKind::Cron, id, path, line, module))
}

/// Parse the subset of Elixir literals found in cron args into JSON:
/// maps, keyword-less lists, strings, numbers, booleans, `nil` and atoms.
fn parse_value(s: &str) -> Result<(Value, &str)> {
    let s = s.trim_start();
    if let Some(mut rest) = s.strip_prefix("%{") {
        let mut map = BTreeMap::new();
        loop {
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix('}') {
                return Ok((Value::Object(map.into_iter().collect()), after));
            }
            let (key, after) = parse_key(rest)?;
            let (value, after) = parse_value(after)?;
            map.insert(key, value);
            rest = after.trim_start().trim_start_matches(',');
        }
    }
    if let Some(mut rest) = s.strip_prefix('[') {
        let mut items = Vec::new();
        loop {
            rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix(']') {
                return Ok((Value::Array(items), after));
            }
            let (value, after) = parse_value(rest)?;
            items.push(value);
            rest = after.trim_start().trim_start_matches(',');
        }
    }
    if let Some((text, after)) = first_string(s).filter(|_| s.starts_with('"')) {
        return Ok((Value::String(text.to_owned()), after));
    }
    let end = s
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(s.len());
    let (word, after) = s.split_at(end);
    let value = match word {
        "true" => Value::Bool(true),
        "false" => Value::Bool(false),
        "nil" => Value::Null,
        w if w.parse::<i64>().is_ok() => Value::from(w.parse::<i64>()?),
        w if w.replace('_', "").parse::<i64>().is_ok() => {
            Value::from(w.replace('_', "").parse::<i64>()?)
        }
        w if w.parse::<f64>().is_ok() => Value::from(w.parse::<f64>()?),
        w if w.starts_with(':') => Value::String(w[1..].to_owned()),
        other => bail!("unsupported Elixir value `{other}`"),
    };
    Ok((value, after))
}

/// `"key" =>`, `key:` or `:key =>` -> key.
fn parse_key(s: &str) -> Result<(String, &str)> {
    if s.starts_with('"') {
        let (key, after) = first_string(s).context("unterminated map key")?;
        let after = after
            .trim_start()
            .strip_prefix("=>")
            .context("expected `=>`")?;
        return Ok((key.to_owned(), after));
    }
    if let Some(rest) = s.strip_prefix(':') {
        let end = rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let after = rest[end..]
            .trim_start()
            .strip_prefix("=>")
            .context("expected `=>`")?;
        return Ok((rest[..end].to_owned(), after));
    }
    let end = s.find(':').context("expected a map key")?;
    Ok((s[..end].trim().to_owned(), &s[end + 1..]))
}
