//! Release notes bundled at compile time (`Mydia.Changelog`).

use std::cmp::Ordering;
use std::fmt::Write as _;

use serde::Serialize;
use utoipa::ToSchema;

use crate::update_check::{compare_parsed_semver, parse_semver};

mod bundled {
    include!(concat!(env!("OUT_DIR"), "/changelog_entries.rs"));
}

/// One bundled release's notes, newest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangelogEntry {
    pub version: String,
    pub markdown: String,
    pub html: String,
    pub unseen: bool,
}

/// Response for `GET /api/v1/system/changelog`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangelogResponse {
    pub latest: Option<String>,
    pub entries: Vec<ChangelogEntry>,
}

/// Every bundled release note, newest first, marking entries newer than `since`
/// as `unseen`. The API passes the caller's stored last-seen version (or an
/// explicit `?since=` override) and advances it after a read; the Markdown
/// subset is rendered to escaped HTML.
pub fn entries(since: Option<&str>) -> ChangelogResponse {
    let since_ver = since.map(str::trim).and_then(parse_semver);
    let mut out = Vec::with_capacity(bundled::BUNDLED.len());
    for &(version, markdown) in bundled::BUNDLED {
        let unseen = match (&since_ver, parse_semver(version)) {
            (Some(s), Some(v)) => compare_parsed_semver(&v, s) == Ordering::Greater,
            _ => false,
        };
        out.push(ChangelogEntry {
            version: version.to_owned(),
            markdown: markdown.to_owned(),
            html: render_markdown(markdown),
            unseen,
        });
    }
    let latest = out.first().map(|e| e.version.clone());
    ChangelogResponse {
        latest,
        entries: out,
    }
}

/// Renders the bundled release-note Markdown subset to escaped HTML (`escape: true`).
// SIMPLIFIED(page:/changelog): the bundled Markdown subset does not render
// blockquotes, fenced code blocks or ordered lists; a full port needs
// Elixir's Markdown renderer.
fn render_markdown(markdown: &str) -> String {
    let mut out = String::new();
    let mut in_list = false;
    let mut para = String::new();

    let flush_para = |buf: &mut String, out: &mut String| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            let _ = writeln!(out, "<p>{}</p>", render_inline(trimmed));
        }
        buf.clear();
    };
    let close_list = |in_list: &mut bool, out: &mut String| {
        if *in_list {
            out.push_str("</ul>\n");
            *in_list = false;
        }
    };

    for raw_line in markdown.lines() {
        let line = raw_line.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para, &mut out);
            close_list(&mut in_list, &mut out);
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("### ") {
            flush_para(&mut para, &mut out);
            close_list(&mut in_list, &mut out);
            let _ = writeln!(out, "<h3>{}</h3>", render_inline(heading.trim()));
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("## ") {
            flush_para(&mut para, &mut out);
            close_list(&mut in_list, &mut out);
            let _ = writeln!(out, "<h2>{}</h2>", render_inline(heading.trim()));
            continue;
        }
        if let Some(heading) = trimmed.strip_prefix("# ") {
            flush_para(&mut para, &mut out);
            close_list(&mut in_list, &mut out);
            let _ = writeln!(out, "<h1>{}</h1>", render_inline(heading.trim()));
            continue;
        }
        if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush_para(&mut para, &mut out);
            if !in_list {
                out.push_str("<ul>\n");
                in_list = true;
            }
            let _ = writeln!(out, "<li>{}</li>", render_inline(item.trim()));
            continue;
        }
        close_list(&mut in_list, &mut out);
        if !para.is_empty() {
            para.push(' ');
        }
        para.push_str(trimmed);
    }

    flush_para(&mut para, &mut out);
    close_list(&mut in_list, &mut out);
    out
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn render_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`'
            && let Some(end_rel) = text[i + 1..].find('`')
        {
            let code = &text[i + 1..i + 1 + end_rel];
            let _ = write!(out, "<code>{}</code>", escape_html(code));
            i += 1 + end_rel + 1;
            continue;
        }
        if text[i..].starts_with("**")
            && let Some(end_rel) = text[i + 2..].find("**")
        {
            let bold = &text[i + 2..i + 2 + end_rel];
            let _ = write!(out, "<strong>{}</strong>", escape_html(bold));
            i += 2 + end_rel + 2;
            continue;
        }
        if bytes[i] == b'['
            && let Some(close_bracket) = text[i + 1..].find("](")
        {
            let label_end = i + 1 + close_bracket;
            if let Some(close_paren) = text[label_end + 2..].find(')') {
                let url = &text[label_end + 2..label_end + 2 + close_paren];
                if url.starts_with("https://") || url.starts_with("http://") || url.starts_with('/')
                {
                    let label = &text[i + 1..label_end];
                    let _ = write!(
                        out,
                        "<a href=\"{}\">{}</a>",
                        escape_html(url),
                        escape_html(label)
                    );
                    i = label_end + 2 + close_paren + 1;
                    continue;
                }
            }
        }
        // GFM autolink: a bare URL at a word boundary links to itself, without
        // the punctuation that closes the sentence around it.
        if (text[i..].starts_with("https://") || text[i..].starts_with("http://"))
            && text[..i]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric())
        {
            let rest = &text[i..];
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let url = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '\'']);
            let _ = write!(out, "<a href=\"{0}\">{0}</a>", escape_html(url));
            i += url.len();
            continue;
        }
        let ch = text[i..].chars().next().unwrap_or_default();
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::render_markdown;

    #[test]
    fn bare_urls_become_links_without_trailing_punctuation() {
        assert_eq!(
            render_markdown("**Full Changelog**: https://github.com/a/b/compare/v1...v2"),
            "<p><strong>Full Changelog</strong>: <a href=\"https://github.com/a/b/compare/v1...v2\">https://github.com/a/b/compare/v1...v2</a></p>\n"
        );
        assert_eq!(
            render_markdown("See (https://example.com/x)."),
            "<p>See (<a href=\"https://example.com/x\">https://example.com/x</a>).</p>\n"
        );
    }
}
