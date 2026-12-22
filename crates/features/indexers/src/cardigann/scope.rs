//! Credential scope for Cardigann requests
//! (`Mydia.Indexers.Cardigann.CredentialScope`).

use std::collections::{BTreeMap, HashSet};

use serde_json::Value;

use super::ParsedDefinition;
use super::template::{TemplateContext, render};

/// Merges a definition's default settings with the operator's config.
pub(crate) fn merged_config(parsed: &ParsedDefinition, config: &Value) -> BTreeMap<String, Value> {
    let mut merged = parsed.default_config();
    if let Some(object) = config.as_object() {
        for (key, value) in object {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

/// The template context a scope check renders templates with.
pub(crate) fn scope_context(parsed: &ParsedDefinition, config: &Value) -> TemplateContext {
    TemplateContext {
        keywords: String::new(),
        config: merged_config(parsed, config),
        query: BTreeMap::new(),
        categories: Vec::new(),
        result: BTreeMap::new(),
        download_uri: BTreeMap::new(),
        settings: BTreeMap::new(),
        extra: BTreeMap::new(),
    }
}

/// `CredentialScope.origin_of/1`: the normalized `host:port` origin of `url`.
pub(crate) fn origin_of(candidate: &str) -> Option<String> {
    let uri = url::Url::parse(candidate.trim()).ok()?;
    let host = uri.host_str()?.to_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(format!(
        "{host}:{}",
        uri.port_or_known_default().unwrap_or(0)
    ))
}

/// `CredentialScope.cleartext?/1`: an unencrypted URL to a host other than
/// loopback.
pub(crate) fn cleartext(candidate: &str) -> bool {
    let Ok(uri) = url::Url::parse(candidate) else {
        return false;
    };
    if uri.scheme() != "http" {
        return false;
    }
    let Some(host) = uri.host_str() else {
        return false;
    };
    !matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]" | "0:0:0:0:0:0:0:1"
    )
}

/// `CredentialScope.trusted_origins/2`: the definition's own origins — every
/// `links` entry plus the origin of any absolute search or login path.
pub(crate) fn trusted_origins(parsed: &ParsedDefinition, config: &Value) -> HashSet<String> {
    let mut origins: HashSet<String> = parsed
        .links
        .iter()
        .filter_map(|link| origin_of(link))
        .collect();
    let mut templates: Vec<&str> = parsed
        .search
        .paths
        .iter()
        .map(|path| path.path.as_str())
        .collect();
    if let Some(login) = parsed
        .login
        .as_ref()
        .and_then(|login| login.path.as_deref())
    {
        templates.push(login);
    }
    let context = scope_context(parsed, config);
    for template in templates {
        if !template.contains("{{")
            && !template.starts_with("http://")
            && !template.starts_with("https://")
        {
            continue;
        }
        let rendered = render(template, &context);
        if let Some(origin) = origin_of(&rendered) {
            origins.insert(origin);
        }
    }
    origins
}

/// [`trusted_origins`] for Prowlarr's engine, which follows a site's redirect
/// to https itself: a link listed as `http://host/` covers `https://host/` too.
/// Never the reverse, which would send credentials in the clear. The built-in
/// engine sends none to an http site in the first place.
pub(crate) fn guest_origins(parsed: &ParsedDefinition, config: &Value) -> HashSet<String> {
    let mut origins = trusted_origins(parsed, config);
    let links = parsed.links.iter();
    origins.extend(links.filter_map(|link| https_origin(link)));
    origins
}

/// The https origin of an http link on its default port.
fn https_origin(link: &str) -> Option<String> {
    let mut url = url::Url::parse(link.trim()).ok()?;
    if url.scheme() != "http" || url.port().is_some() {
        return None;
    }
    url.set_scheme("https").ok()?;
    origin_of(url.as_str())
}

/// `CredentialScope.allows?/2`.
pub(crate) fn allows(origins: &HashSet<String>, url: &str) -> bool {
    origin_of(url).is_some_and(|origin| origins.contains(&origin))
}

/// Whether `url` may receive this definition's credentials.
pub(crate) fn credential_allowed(parsed: &ParsedDefinition, config: &Value, url: &str) -> bool {
    !cleartext(url) && allows(&trusted_origins(parsed, config), url)
}

/// `Inputs.resolve/2`: joins a site base URL and a definition path.
pub(crate) fn resolve(base: &str, path: &str) -> String {
    let joined = format!("{}/", base.trim_end_matches('/'));
    url::Url::parse(&joined)
        .and_then(|base| base.join(path))
        .map(|url| url.to_string())
        .unwrap_or_else(|_| format!("{joined}{path}"))
}

/// `Inputs.resolve_page/2`: resolves a reference found on a fetched page.
pub(crate) fn resolve_page(page_url: &str, reference: &str) -> String {
    url::Url::parse(page_url)
        .and_then(|base| base.join(reference))
        .map(|url| url.to_string())
        .unwrap_or_else(|_| reference.to_owned())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test: a setup failure must fail it")]

    use serde_json::json;

    use super::super::parse_definition;
    use super::*;

    const LANTERN: &str = include_str!("../../tests/fixtures/cardigann_wasm/lantern-public.yml");

    #[test]
    fn a_downgrade_to_http_is_another_origin_unless_it_is_listed() {
        let allowed = |yaml: &str, url: &str| {
            let parsed = parse_definition(yaml).unwrap();
            allows(&trusted_origins(&parsed, &json!({})), url)
        };
        assert!(allowed(LANTERN, "https://lantern.invalid/dl"));
        assert!(!allowed(LANTERN, "http://lantern.invalid/dl"));
        let own = "  - https://lantern.invalid/\n";
        let both = LANTERN.replace(own, &format!("{own}  - http://lantern.invalid/\n"));
        assert!(allowed(&both, "https://lantern.invalid/dl"));
        assert!(allowed(&both, "http://lantern.invalid/dl"));
    }

    #[test]
    fn the_guest_may_follow_a_listed_http_site_to_https() {
        let own = "https://lantern.invalid/";
        let allowed = |link: &str, url: &str| {
            let parsed = parse_definition(&LANTERN.replace(own, link)).unwrap();
            let shared = trusted_origins(&parsed, &json!({}));
            (
                allows(&shared, url),
                allows(&guest_origins(&parsed, &json!({})), url),
            )
        };
        let https = "https://lantern.invalid/dl";
        // The built-in engine's rule stays as it is.
        assert_eq!(allowed("http://lantern.invalid/", https), (false, true));
        assert_eq!(allowed("http://lantern.invalid:80/", https), (false, true));
        assert_eq!(allowed("http://lantern.invalid:81/", https), (false, false));
        for elsewhere in [
            "https://lantern.invalid:8443/dl",
            "https://www.lantern.invalid/dl",
        ] {
            let answer = allowed("http://lantern.invalid/", elsewhere);
            assert_eq!(answer, (false, false), "{elsewhere}");
        }
        assert_eq!(allowed(own, "http://lantern.invalid/dl"), (false, false));
    }
}
