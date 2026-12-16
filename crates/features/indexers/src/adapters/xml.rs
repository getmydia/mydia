//! Small roxmltree helpers shared by the Newznab and Jackett adapters.

use std::collections::HashMap;

use chrono::{DateTime, Utc};

/// One RSS/Torznab item, namespace-agnostic.
#[derive(Debug, Clone, Default)]
pub struct RssItem {
    pub title: String,
    pub link: String,
    pub guid: String,
    pub comments: String,
    pub pub_date: String,
    pub enclosure_url: String,
    pub enclosure_length: String,
    pub jackett_indexer: String,
    /// `<newznab:attr name="..." value="...">` / `<torznab:attr ...>`.
    pub attrs: HashMap<String, String>,
}

impl RssItem {
    pub fn attr(&self, name: &str) -> &str {
        self.attrs.get(name).map_or("", String::as_str)
    }
}

fn child_text(node: roxmltree::Node<'_, '_>, name: &str) -> String {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(name))
        .and_then(|c| c.text())
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn child_attr(node: roxmltree::Node<'_, '_>, name: &str, attr: &str) -> String {
    node.children()
        .find(|c| c.is_element() && c.tag_name().name().eq_ignore_ascii_case(name))
        .and_then(|c| c.attribute(attr))
        .unwrap_or("")
        .trim()
        .to_owned()
}

/// Every `<item>` in an RSS/Atom-ish feed.
pub fn parse_items(body: &str) -> Result<Vec<RssItem>, String> {
    let doc = roxmltree::Document::parse(body).map_err(|e| e.to_string())?;
    let mut items = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("item"))
    {
        let mut item = RssItem {
            title: child_text(node, "title"),
            link: child_text(node, "link"),
            guid: child_text(node, "guid"),
            comments: child_text(node, "comments"),
            pub_date: child_text(node, "pubDate"),
            enclosure_url: child_attr(node, "enclosure", "url"),
            enclosure_length: child_attr(node, "enclosure", "length"),
            jackett_indexer: child_text(node, "jackettindexer"),
            attrs: HashMap::new(),
        };
        for attr in node
            .descendants()
            .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("attr"))
        {
            if let (Some(name), Some(value)) = (attr.attribute("name"), attr.attribute("value")) {
                item.attrs
                    .entry(name.trim().to_owned())
                    .or_insert_with(|| value.trim().to_owned());
            }
        }
        items.push(item);
    }
    Ok(items)
}

/// Parse a caps XML document: server/app name and version, plus categories.
pub fn parse_caps(body: &str, fallback_name: &str) -> (String, String, Vec<(i32, String)>) {
    let Ok(doc) = roxmltree::Document::parse(body) else {
        return (fallback_name.to_owned(), "unknown".to_owned(), Vec::new());
    };
    let caps = doc
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("caps"));
    let (name, version) = caps.map_or_else(
        || (fallback_name.to_owned(), "unknown".to_owned()),
        |caps| {
            let server_node = caps
                .descendants()
                .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("server"));
            let name = server_node
                .and_then(|s| s.attribute("appname").or_else(|| s.attribute("server")))
                .or_else(|| caps.attribute("server"))
                .unwrap_or(fallback_name)
                .to_owned();
            let version = server_node
                .and_then(|s| s.attribute("version"))
                .or_else(|| caps.attribute("version"))
                .map(str::to_owned)
                .unwrap_or_else(|| "unknown".to_owned());
            (name, version)
        },
    );
    let categories = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("category"))
        .filter_map(|n| {
            let id = n.attribute("id")?.trim().parse::<i32>().ok()?;
            let name = n.attribute("name").unwrap_or("").trim().to_owned();
            Some((id, name))
        })
        .collect();
    (name, version, categories)
}

pub fn parse_rss_datetime(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(seconds) = trimmed.parse::<i64>()
        && let Some(dt) = DateTime::from_timestamp(seconds, 0)
    {
        return Some(dt);
    }
    None
}

pub fn normalize_imdb_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("tt") {
        return Some(trimmed.to_owned());
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Some(format!("tt{trimmed}"));
    }
    Some(trimmed.to_owned())
}

/// `parse_completion/1`: a 0..100 percentage or a 0.0..1.0 ratio.
pub fn parse_completion(raw: &str) -> Option<f64> {
    let value: f64 = raw.trim().parse().ok()?;
    if value > 1.0 {
        Some((value / 100.0 * 10_000.0).round() / 10_000.0)
    } else if value >= 0.0 {
        Some((value * 10_000.0).round() / 10_000.0)
    } else {
        None
    }
}

pub fn parse_i64(raw: &str) -> Option<i64> {
    raw.trim().parse().ok()
}

pub fn parse_i32(raw: &str) -> Option<i32> {
    raw.trim().parse().ok()
}
