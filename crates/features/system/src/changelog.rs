//! Release notes bundled at compile time (`Mydia.Changelog`).

use std::cmp::Ordering;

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

/// The unread releases the layout announces: the newest one and how many older
/// ones came with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangelogNotice {
    pub version: String,
    pub older_count: usize,
}

/// The newest bundled release's version.
pub fn latest() -> Option<&'static str> {
    bundled::BUNDLED.first().map(|&(version, _)| version)
}

/// The releases newer than `last_seen` (`Mydia.Changelog.unseen/1`), or `None`
/// when there are none or the version does not parse.
pub fn notice(last_seen: &str) -> Option<ChangelogNotice> {
    let last_seen = parse_semver(last_seen.trim())?;
    let mut unseen = bundled::BUNDLED.iter().filter(|(version, _)| {
        parse_semver(version)
            .is_some_and(|v| compare_parsed_semver(&v, &last_seen) == Ordering::Greater)
    });
    let &(version, _) = unseen.next()?;
    Some(ChangelogNotice {
        version: version.to_owned(),
        older_count: unseen.count(),
    })
}

/// Every bundled release note, newest first, marking entries newer than `since`
/// as `unseen`. The API passes the caller's stored last-seen version (or an
/// explicit `?since=` override) and advances it after a read; the Markdown is
/// rendered to escaped HTML.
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

/// Renders release-note Markdown to HTML with Earmark's options: GFM tables,
/// strikethrough and bare-URL autolinks, smart punctuation, and raw HTML
/// escaped (`escape: true`).
pub fn render_markdown(markdown: &str) -> String {
    let mut options = comrak::Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.parse.smart = true;
    options.render.escape = true;
    comrak::markdown_to_html(markdown, &options)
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
