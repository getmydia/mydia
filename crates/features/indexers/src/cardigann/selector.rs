//! Cardigann HTML selection (`Mydia.Indexers.Cardigann.Selector`).
//!
//! Definitions are written against lexbor (LazyHTML) and goquery. `scraper`'s
//! CSS engine supplies standard selectors; this module adds what Cardigann
//! definitions use beyond it:
//!
//! - `:contains("text")` anywhere in a selector, including inside `:has()` and
//!   `:not()`, by marking every element whose text contains the needle with an
//!   attribute and rewriting the pseudo-class to that attribute.
//! - Nested `:has()`, by evaluating each inner relative selector and marking
//!   the elements it matches before rewriting the outer `:has()`.
//! - `:scope` and `remove:` handling over the same marked document.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use ego_tree::NodeId;
use html5ever::{LocalName, QualName, ns};
use regex::Regex;
use scraper::{ElementRef, Html, Node, Selector, StrTendril};

fn contains_re() -> Option<&'static Regex> {
    static RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(r#":contains\(\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|([^()]*?))\s*\)"#)
            .ok()
    });
    RE.as_ref()
}

/// A parsed HTML document with `:contains()` needles marked on its elements
/// and the selectors it was compiled for rewritten to use those marks.
#[derive(Debug, Clone)]
pub struct HtmlDocument {
    html: Html,
    markers: HashMap<String, String>,
    compiled: HashMap<String, String>,
    has_cache: HashMap<String, String>,
    next_has_id: usize,
}

impl HtmlDocument {
    /// Parse `body`, declaring every selector the caller will run so their
    /// `:contains()` needles are marked and nested `:has()` is resolved.
    #[must_use]
    pub fn parse(body: &str, selectors: &[String]) -> Self {
        let mut needles: Vec<String> = Vec::new();
        for selector in selectors {
            for needle in scan_needles(selector) {
                if !needles.contains(&needle) {
                    needles.push(needle);
                }
            }
        }
        let markers: HashMap<String, String> = needles
            .into_iter()
            .enumerate()
            .map(|(index, needle)| (needle, format!("data-mydia-c{index}")))
            .collect();

        let mut html = Html::parse_document(body);
        annotate_contains(&mut html.tree, &markers);

        let mut doc = Self {
            html,
            markers,
            compiled: HashMap::new(),
            has_cache: HashMap::new(),
            next_has_id: 0,
        };
        for selector in selectors {
            if let Ok(rewritten) = doc.compile_selector(selector) {
                doc.compiled.insert(selector.clone(), rewritten);
            }
        }
        doc
    }

    /// Every element matching `selector`, including `scope` itself when one is
    /// given (LazyHTML's `query/2` includes the scope; `:scope` resolves to it).
    pub fn find<'a>(
        &'a self,
        scope: Option<ElementRef<'a>>,
        selector: &str,
    ) -> Result<Vec<ElementRef<'a>>, String> {
        let Some(scope) = scope else {
            if selector.trim().is_empty() {
                return Ok(vec![self.html.root_element()]);
            }
            let parsed = self.parse_selector(selector)?;
            return Ok(self.html.select(&parsed).collect());
        };
        if selector.trim().is_empty() {
            return Ok(vec![scope]);
        }
        let parsed = self.parse_selector(selector)?;
        let mut out = Vec::new();
        if parsed.matches_with_scope(&scope, Some(scope)) {
            out.push(scope);
        }
        for element in scope
            .descendants()
            .filter_map(ElementRef::wrap)
            .filter(|element| element.id() != scope.id())
        {
            if parsed.matches_with_scope(&element, Some(scope)) {
                out.push(element);
            }
        }
        Ok(out)
    }

    /// The first element matching `selector`, as [`find`](Self::find) orders it.
    pub fn find_first<'a>(
        &'a self,
        scope: Option<ElementRef<'a>>,
        selector: &str,
    ) -> Result<Option<ElementRef<'a>>, String> {
        Ok(self.find(scope, selector)?.into_iter().next())
    }

    /// [`find`](Self::find) after removing the descendants matching `remove`
    /// selectors (the scope itself is never removed).
    pub fn find_with_remove<'a>(
        &'a self,
        scope: ElementRef<'a>,
        selector: &str,
        remove: &[String],
    ) -> Result<Vec<ElementRef<'a>>, String> {
        if remove.is_empty() {
            return self.find(Some(scope), selector);
        }
        let removed = self.removed_ids(scope, remove)?;
        let matches = self.find(Some(scope), selector)?;
        Ok(matches
            .into_iter()
            .filter(|candidate| !is_removed(*candidate, scope, &removed))
            .collect())
    }

    /// The text of `scope` after removing the descendants matching `remove`
    /// selectors, matching goquery's `Find().Remove()` + `Text()`.
    pub fn text_without(&self, scope: ElementRef<'_>, remove: &[String]) -> Result<String, String> {
        if remove.is_empty() {
            return Ok(scope.text().collect());
        }
        let removed = self.removed_ids(scope, remove)?;
        Ok(collect_text(scope, &removed, true))
    }

    fn parse_selector(&self, selector: &str) -> Result<Selector, String> {
        let rewritten = self.rewritten(selector)?;
        let mut normalized = rewritten.trim().to_owned();
        if normalized.starts_with('>') {
            normalized = format!(":scope {normalized}");
        }
        Selector::parse(&normalized)
            .map_err(|error| format!("invalid selector {selector:?}: {error}"))
    }

    fn rewritten(&self, selector: &str) -> Result<String, String> {
        if let Some(rewritten) = self.compiled.get(selector) {
            return Ok(rewritten.clone());
        }
        rewrite_contains(selector, &self.markers)
    }

    fn compile_selector(&mut self, selector: &str) -> Result<String, String> {
        let with_contains = rewrite_contains(selector, &self.markers)?;
        let tree = &mut self.html.tree;
        let cache = &mut self.has_cache;
        let next_id = &mut self.next_has_id;
        rewrite_has(&with_contains, &mut |inner| {
            if let Some(attr) = cache.get(inner) {
                return Ok(format!("[{attr}]"));
            }
            let attr = format!("data-mydia-h{}", *next_id);
            *next_id += 1;
            let parsed = Selector::parse(&format!("*:has({inner})"))
                .map_err(|error| format!("invalid selector {selector:?}: {error}"))?;
            let matching: Vec<NodeId> = tree
                .nodes()
                .filter_map(ElementRef::wrap)
                .filter(|element| parsed.matches_with_scope(element, Some(*element)))
                .map(|element| element.id())
                .collect();
            for id in matching {
                add_marker(tree, id, &attr);
            }
            cache.insert(inner.to_owned(), attr.clone());
            Ok(format!("[{attr}]"))
        })
    }

    fn removed_ids(
        &self,
        scope: ElementRef<'_>,
        remove: &[String],
    ) -> Result<HashSet<NodeId>, String> {
        let mut removed = HashSet::new();
        for selector in remove {
            for element in self.find(Some(scope), selector)? {
                if element.id() != scope.id() {
                    removed.insert(element.id());
                }
            }
        }
        Ok(removed)
    }
}

fn is_removed(candidate: ElementRef<'_>, scope: ElementRef<'_>, removed: &HashSet<NodeId>) -> bool {
    let mut current = Some(candidate);
    while let Some(element) = current {
        if element.id() == scope.id() {
            return false;
        }
        if removed.contains(&element.id()) {
            return true;
        }
        current = element.parent().and_then(ElementRef::wrap);
    }
    false
}

fn collect_text(scope: ElementRef<'_>, removed: &HashSet<NodeId>, is_scope: bool) -> String {
    if !is_scope && removed.contains(&scope.id()) {
        return String::new();
    }
    let mut out = String::new();
    for child in scope.children() {
        match child.value() {
            Node::Text(text) => out.push_str(text),
            Node::Element(_) => {
                if let Some(element) = ElementRef::wrap(child) {
                    out.push_str(&collect_text(element, removed, false));
                }
            }
            _ => {}
        }
    }
    out
}

fn add_marker(tree: &mut ego_tree::Tree<Node>, id: NodeId, attr: &str) {
    let Some(mut node) = tree.get_mut(id) else {
        return;
    };
    let Node::Element(element) = node.value() else {
        return;
    };
    if element.attrs.iter().any(|(name, _)| &*name.local == attr) {
        return;
    }
    let name = QualName::new(None, ns!(), LocalName::from(attr));
    let value: StrTendril = StrTendril::from("");
    element.attrs.push((name, value));
    element.attrs.sort_by(|left, right| left.0.cmp(&right.0));
}

fn annotate_contains(tree: &mut ego_tree::Tree<Node>, markers: &HashMap<String, String>) {
    if markers.is_empty() {
        return;
    }
    let ids: Vec<NodeId> = tree.nodes().map(|node| node.id()).collect();
    let mut texts: HashMap<NodeId, String> = HashMap::new();
    for id in ids.into_iter().rev() {
        let (is_element, own_text, child_ids) = {
            let Some(node) = tree.get(id) else {
                continue;
            };
            match node.value() {
                Node::Text(text) => (false, Some(text.text.to_string()), Vec::new()),
                Node::Element(_) => (
                    true,
                    None,
                    node.children().map(|child| child.id()).collect(),
                ),
                Node::Document | Node::Fragment => (
                    false,
                    None,
                    node.children().map(|child| child.id()).collect(),
                ),
                _ => (false, None, Vec::new()),
            }
        };
        let text = own_text.unwrap_or_else(|| {
            let mut combined = String::new();
            for child in &child_ids {
                if let Some(child_text) = texts.get(child) {
                    combined.push_str(child_text);
                }
            }
            combined
        });
        if is_element {
            for (needle, attr) in markers {
                if text.contains(needle) {
                    add_marker(tree, id, attr);
                }
            }
        }
        texts.insert(id, text);
    }
}

// ---- :contains ------------------------------------------------------------

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn needs_from_captures(captures: &regex::Captures<'_>) -> String {
    let raw = [1, 2, 3]
        .into_iter()
        .filter_map(|index| captures.get(index))
        .map(|m| m.as_str())
        .find(|value| !value.is_empty())
        .unwrap_or("");
    unescape(raw)
}

fn scan_needles(selector: &str) -> Vec<String> {
    let Some(re) = contains_re() else {
        return Vec::new();
    };
    re.captures_iter(selector)
        .map(|captures| needs_from_captures(&captures))
        .collect()
}

fn rewrite_contains(selector: &str, markers: &HashMap<String, String>) -> Result<String, String> {
    let Some(re) = contains_re() else {
        return Ok(selector.to_owned());
    };
    let mut out = String::with_capacity(selector.len());
    let mut last = 0;
    for captures in re.captures_iter(selector) {
        let Some(full) = captures.get(0) else {
            continue;
        };
        out.push_str(&selector[last..full.start()]);
        let needle = needs_from_captures(&captures);
        match markers.get(&needle) {
            Some(attr) => out.push_str(&format!("[{attr}]")),
            None => {
                return Err(format!(
                    "selector {selector:?} uses {}, which was not declared to Selector.parse/2",
                    full.as_str()
                ));
            }
        }
        last = full.end();
    }
    out.push_str(&selector[last..]);
    Ok(out)
}

// ---- nested :has() --------------------------------------------------------

fn rewrite_has(
    selector: &str,
    resolve: &mut impl FnMut(&str) -> Result<String, String>,
) -> Result<String, String> {
    let mut out = String::with_capacity(selector.len());
    let bytes = selector.as_bytes();
    let mut index = 0;
    let mut quote: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        let Some(ch) = selector[index..].chars().next() else {
            break;
        };
        if let Some(mark) = quote {
            if ch == '\\' {
                out.push(ch);
                index += ch.len_utf8();
                if index < bytes.len() {
                    if let Some(escaped) = selector[index..].chars().next() {
                        out.push(escaped);
                        index += escaped.len_utf8();
                    }
                }
                continue;
            }
            out.push(ch);
            if ch == char::from(mark) {
                quote = None;
            }
            index += ch.len_utf8();
            continue;
        }
        if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        if bytes[index..].starts_with(b":has(") {
            if let Some(close) = find_close_paren(bytes, index + 5) {
                let inner = &selector[index + 5..close];
                let inner = rewrite_has(inner, resolve)?;
                let marker = resolve(&inner)?;
                out.push_str(&marker);
                index = close + 1;
                continue;
            }
        }
        out.push(ch);
        index += ch.len_utf8();
    }
    Ok(out)
}

fn find_close_paren(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = start;
    let mut quote: Option<u8> = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(mark) = quote {
            if byte == b'\\' && index + 1 < bytes.len() {
                index += 2;
                continue;
            }
            if byte == mark {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        index += 1;
    }
    None
}
