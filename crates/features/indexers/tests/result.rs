//! Cardigann result parsing tests ported from Elixir's
//! `cardigann_result_parser_test.exs`, `cardigann/result/*_test.exs` and
//! `cardigann/selector_test.exs`, plus a fixture run of every shipped
//! definition (`test/fixtures/cardigann`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::field_reassign_with_default,
    clippy::float_cmp,
    clippy::unreadable_literal,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use mydia_indexers::cardigann;
use mydia_indexers::cardigann::result::parse_results;
use mydia_indexers::cardigann::selector::HtmlDocument;
use mydia_indexers::cardigann::template::TemplateContext;
use mydia_indexers::cardigann::{
    Caps, FieldSpec, FilterSpec, ParsedDefinition, RowSpec, SearchConfig, SearchPath,
};
use mydia_indexers::model::SearchResult;
use serde_json::{Value, json};
use serde_yaml::Value as Yaml;

const BASE: &str = "https://lantern.invalid";

fn rows(selector: &str) -> RowSpec {
    RowSpec {
        selector: selector.to_owned(),
        ..Default::default()
    }
}

fn field(selector: &str) -> FieldSpec {
    FieldSpec {
        selector: Some(selector.to_owned()),
        ..Default::default()
    }
}

fn text_field(text: &str) -> FieldSpec {
    FieldSpec {
        text: Some(text.to_owned()),
        ..Default::default()
    }
}

fn filter(name: &str, args: &[Yaml]) -> FilterSpec {
    FilterSpec {
        name: name.to_owned(),
        args: args.to_vec(),
    }
}

fn yaml(value: &str) -> Yaml {
    Yaml::String(value.to_owned())
}

fn definition(rows: RowSpec, fields: &[(&str, FieldSpec)]) -> ParsedDefinition {
    ParsedDefinition {
        id: "lantern".to_owned(),
        name: "Lantern".to_owned(),
        description: "Lantern Harbor test tracker".to_owned(),
        language: "en-US".to_owned(),
        kind: "public".to_owned(),
        encoding: "UTF-8".to_owned(),
        links: vec![format!("{BASE}/")],
        legacylinks: Vec::new(),
        caps: Caps::default(),
        search: SearchConfig {
            paths: vec![SearchPath {
                path: "/search".to_owned(),
                categories: Vec::new(),
                method: "get".to_owned(),
                inputs: BTreeMap::new(),
                inherit_inputs: true,
                response_type: None,
                follow_redirect: None,
            }],
            inputs: BTreeMap::new(),
            headers: BTreeMap::new(),
            keywords_filters: Vec::new(),
            allow_empty_inputs: false,
            rows,
            fields: fields
                .iter()
                .map(|(name, spec)| ((*name).to_owned(), spec.clone()))
                .collect(),
        },
        download: None,
        login: None,
        settings: Vec::new(),
        request_delay_ms: None,
        follow_redirect: true,
        replaces: Vec::new(),
    }
}

fn parse_with(
    definition: &ParsedDefinition,
    body: &str,
    ctx: &TemplateContext,
    response_type: Option<&str>,
    indexer: &str,
) -> Result<Vec<SearchResult>, mydia_indexers::IndexerError> {
    let path = SearchPath {
        path: "/search".to_owned(),
        categories: Vec::new(),
        method: "get".to_owned(),
        inputs: BTreeMap::new(),
        inherit_inputs: true,
        response_type: response_type.map(str::to_owned).or_else(|| {
            definition
                .search
                .paths
                .first()
                .and_then(|path| path.response_type.clone())
        }),
        follow_redirect: None,
    };
    parse_results(definition, body, indexer, BASE, &path, ctx)
}

fn parse(
    definition: &ParsedDefinition,
    body: &str,
) -> Result<Vec<SearchResult>, mydia_indexers::IndexerError> {
    parse_with(
        definition,
        body,
        &TemplateContext::default(),
        None,
        "Lantern",
    )
}

fn keywords_context(keywords: &str) -> TemplateContext {
    let mut ctx = TemplateContext::default();
    keywords.clone_into(&mut ctx.keywords);
    ctx
}

fn titles(results: &[SearchResult]) -> Vec<&str> {
    results.iter().map(|result| result.title.as_str()).collect()
}

fn basic_html(
    definition: &ParsedDefinition,
    html: &str,
) -> Result<Vec<SearchResult>, mydia_indexers::IndexerError> {
    parse(definition, html)
}

fn basic_fields() -> Vec<(&'static str, FieldSpec)> {
    vec![
        ("title", field("td.t")),
        (
            "download",
            FieldSpec {
                selector: Some("a".to_owned()),
                attribute: Some("href".to_owned()),
                ..Default::default()
            },
        ),
    ]
}

fn selector_count(html: &str, selector: &str) -> usize {
    let doc = HtmlDocument::parse(html, &[selector.to_owned()]);
    doc.find(None, selector).unwrap().len()
}

#[test]
fn html5_tree_and_modern_css_selectors() {
    let html = "<table id=t><tr><td>a</td></tr><tr><td>b</td></tr></table>";
    assert_eq!(selector_count(html, "table#t > tbody > tr"), 2);

    let html =
        r#"<table><tr><td><a href="magnet:?xt=1">m</a></td></tr><tr><td>none</td></tr></table>"#;
    assert_eq!(
        selector_count(html, r#"tr:has(td:has(a[href^="magnet:?xt="]))"#),
        1
    );

    let html = r"<div class=c><p>x</p></div><div class=c><span class=e>y</span></div>";
    assert_eq!(selector_count(html, "div.c:not(:has(span.e))"), 1);

    let html = r"<a class=r><div><span>1</span><span>2</span></div></a><a class=r><div><span>1</span></div></a>";
    assert_eq!(selector_count(html, "a.r:has(div span:nth-child(2))"), 1);

    let html = r"<div id=c><div class=p></div><div class=e><a class=d>x</a></div></div>";
    assert_eq!(selector_count(html, "div#c > div.p:has(~ div.e a.d)"), 1);
}

#[test]
fn html_contains_selector_variants() {
    let html = "<ul><li>alpha one</li><li>beta two</li></ul>";
    assert_eq!(selector_count(html, r#"li:contains("beta")"#), 1);

    let html = "<table><tbody><tr><td>row</td></tr><tr><td>We couldn't find anything for x</td></tr></tbody></table>";
    assert_eq!(
        selector_count(
            html,
            r#"table > tbody > tr:has(td):not(:contains("We couldn't find anything for"))"#
        ),
        1
    );

    let html =
        r"<div class=d><div class=r>Soon!</div></div><div class=d><div class=r>Ready</div></div>";
    assert_eq!(
        selector_count(
            html,
            r#"div.d:has(div.r):not(:has(div.r:contains("Soon!")))"#
        ),
        1
    );

    let html = "<p>one</p><p>two</p>";
    assert_eq!(selector_count(html, "p:contains('two')"), 1);
    assert_eq!(selector_count(html, "p:contains(two)"), 1);

    let html = "<p>one</p><p>two</p><i>three</i>";
    assert_eq!(selector_count(html, r#"p:contains("one"), i"#), 2);

    let html = "<p>total (all)</p><p>total</p>";
    assert_eq!(selector_count(html, r#"p:contains("total (all)")"#), 1);

    let html = r#"<div class=a><b>say "hi"</b></div><div class=a><b>other</b></div>"#;
    assert_eq!(selector_count(html, r#"b:contains("say \"hi\"")"#), 1);
    assert_eq!(
        selector_count(html, r#"div.a:has(b:contains("say \"hi\""))"#),
        1
    );
    assert_eq!(
        selector_count(html, r#"div.a:not(:has(b:contains("say \"hi\"")))"#),
        1
    );

    let doc = HtmlDocument::parse("<p>x</p>", &[]);
    let error = doc.find(None, r#"p:contains("x")"#).unwrap_err();
    assert!(error.contains("not declared"), "{error}");
}

#[test]
fn html_scope_remove_and_missing_attribute() {
    let def = definition(
        rows("div.r"),
        &[
            ("title", field(":scope > span")),
            (
                "download",
                FieldSpec {
                    selector: Some("a".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let html =
        r#"<div class=r><span>one</span><div><span>two</span></div><a href="/d/1">d</a></div>"#;
    let results = basic_html(&def, html).unwrap();
    assert_eq!(results[0].title, "one");

    let def = definition(
        rows("div"),
        &[
            ("title", field(r#"a[href*=":scope"]"#)),
            (
                "download",
                FieldSpec {
                    selector: Some(r#"a[href*=":scope"]"#.to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let html = r#"<div><a href="x:scope">hit</a><a href="y">miss</a></div>"#;
    let results = basic_html(&def, html).unwrap();
    assert_eq!(results[0].title, "hit");

    let html = r#"<table><tr><td class=t>Paper Harbor<span class=x> [junk]</span></td><td><a href="/d/1">d</a></td></tr></table>"#;
    let mut title = field("td.t");
    title.remove = vec!["span.x".to_owned()];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(basic_html(&def, html).unwrap()[0].title, "Paper Harbor");

    let html = r"<table><tr><td class=t>Paper Harbor<span class=t> [junk]</span></td></tr></table>";
    let selectors = vec!["td.t".to_owned(), ".t".to_owned()];
    let doc = HtmlDocument::parse(html, &selectors);
    let cell = doc.find(None, "td.t").unwrap()[0];
    assert_eq!(
        doc.text_without(cell, &[".t".to_owned()]).unwrap(),
        "Paper Harbor"
    );

    let html = "<table><tr><td href=\"magnet:?xt=urn:btih:abc\">no attr here</td></tr></table>";
    let mut row_spec = rows("tr");
    row_spec.attribute = Some("data-id".to_owned());
    row_spec.missing_attribute_equals_no_results = true;
    let def = definition(
        row_spec,
        &[
            ("title", field("td")),
            (
                "download",
                FieldSpec {
                    selector: Some("td".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert!(basic_html(&def, html).unwrap().is_empty());
}

#[test]
fn html_case_uses_css_selectors_and_scope() {
    let html = r#"<html><body><table><tr>
        <td class="title">Ubuntu</td>
        <td class="cat"><a href="/browse?cat=movies">movies</a></td>
        <td class="q">1080p</td>
        <td><a class="dl" href="magnet:?xt=urn:btih:AAA">d</a></td>
      </tr></table></body></html>"#;

    let mut title = field("td.cat");
    title.case = vec![
        (r#"a[href*="cat=tv"]"#.to_owned(), "TV".to_owned()),
        (r#"a[href*="cat=movies"]"#.to_owned(), "MOV".to_owned()),
    ];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(basic_html(&def, html).unwrap()[0].title, "MOV");

    let mut title = field("td.cat");
    title.case = vec![
        (r#"a[href*="cat=tv"]"#.to_owned(), "TV".to_owned()),
        ("*".to_owned(), "OTHER".to_owned()),
    ];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(basic_html(&def, html).unwrap()[0].title, "OTHER");

    let mut title = field("td.cat");
    title.case = vec![(":contains(\"1080p\")".to_owned(), "HD".to_owned())];
    title.filters = vec![filter("append", &[yaml(" release")])];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let html2 = html.replace(">movies<", ">1080p<");
    assert_eq!(basic_html(&def, &html2).unwrap()[0].title, "HD release");

    let mut title = field("td.q");
    title.case = vec![(":contains(\"1080p\")".to_owned(), "yes".to_owned())];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(basic_html(&def, html).unwrap()[0].title, "yes");

    let mut title = field("td.nope");
    title.case = vec![("*".to_owned(), "x".to_owned())];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert!(basic_html(&def, html).unwrap().is_empty());

    let mut title = field("td.cat");
    title.case = vec![(r#"a[href*="cat=tv"]"#.to_owned(), "5000".to_owned())];
    title.optional = true;
    title.default = Some("8000".to_owned());
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(basic_html(&def, html).unwrap()[0].title, "8000");

    let html = r#"<table><tr class="item"><td class="t">Lantern</td><td><span class="tag">NEW</span></td><td><a href="/d/1">d</a></td></tr>
        <tr class="item"><td class="t">Orchard</td><td></td><td><a href="/d/2">d</a></td></tr></table>"#;
    let mut seeders = FieldSpec {
        case: vec![("span.tag".to_owned(), "7".to_owned())],
        ..Default::default()
    };
    seeders.selector = None;
    let def = definition(
        rows("tr.item"),
        &[
            ("title", field("td.t")),
            ("seeders", seeders),
            (
                "download",
                FieldSpec {
                    selector: Some("a".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let results = basic_html(&def, html).unwrap();
    assert_eq!(results[0].seeders, Some(7));
    assert_eq!(results[1].seeders, Some(0));

    let html = r#"<table><tr><td class="t">Lantern Harbor</td><td class="res">720p</td><td><a class="dl" href="/get/1">get</a></td></tr></table>"#;
    let mut category = FieldSpec {
        case: vec![
            (r#"td.res:contains("720p")"#.to_owned(), "45".to_owned()),
            ("*".to_owned(), "1".to_owned()),
        ],
        ..Default::default()
    };
    category.selector = None;
    let title = field("td.t");
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
            ("category", category),
        ],
    );
    let results = basic_html(&def, html).unwrap();
    assert_eq!(results[0].category, Some(45));
}

#[test]
fn html_result_templates_follow_extraction_order() {
    let html = r#"<table><tr><td class="name">Lantern Harbor</td><td class="platform">Quiet Orchard Console</td><td><a class="dl" href="/get/1">get</a></td></tr></table>"#;
    let mut title = field("td.name");
    title.filters = vec![filter("append", &[yaml(" - {{ .Result.z_platform }}")])];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            ("z_platform", field("td.platform")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(
        basic_html(&def, html).unwrap()[0].title,
        "Lantern Harbor - Quiet Orchard Console"
    );

    let mut ctx = keywords_context("orchard {{ .Config.flag }}");
    ctx.config.insert("flag".to_owned(), json!("LEAKED"));
    let mut title = field("td.name");
    title.filters = vec![filter("append", &[yaml(" / {{ .Keywords }}")])];
    let mut description = text_field("{{ .Result.title }}");
    description.filters = vec![filter("prepend", &[yaml("{{ .Keywords }} / ")])];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
            ("description", description),
        ],
    );
    let results = parse_with(&def, html, &ctx, Some("html"), "Lantern").unwrap();
    assert_eq!(
        results[0].title,
        "Lantern Harbor / orchard {{ .Config.flag }}"
    );

    let ctx = keywords_context("{{ .Result.z_platform }}");
    let mut title = field("td.name");
    title.filters = vec![
        filter("append", &[yaml(" / {{ .Keywords }}")]),
        filter("append", &[yaml(" - {{ .Result.z_platform }}")]),
    ];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            ("z_platform", field("td.platform")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(
        parse_with(&def, html, &ctx, Some("html"), "Lantern").unwrap()[0].title,
        "Lantern Harbor / {{ .Result.z_platform }} - Quiet Orchard Console"
    );
}

#[test]
fn html_text_field_chaining_defaults_and_compounds() {
    let html = r#"<table><tr><td class="name">Lantern Harbor</td><td class="res">720p</td><td><a class="dl" href="/get/1">get</a></td></tr></table>"#;
    let def = definition(
        rows("tr"),
        &[
            ("title", text_field("{{ .Result.title_b }}")),
            ("title_b", text_field("{{ .Result.title_a }} [b]")),
            ("title_a", text_field("{{ .Result.name }} [a]")),
            ("name", field("td.name")),
            ("seeders", text_field("1")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let results = parse(&def, html).unwrap();
    assert_eq!(results[0].title, "Lantern Harbor [a] [b]");
    assert_eq!(results[0].seeders, Some(1));

    let mut title = text_field("x");
    title.filters = vec![filter("append", &[yaml("{{ .Result.name }}")])];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            ("name", field("td.name")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(parse(&def, html).unwrap()[0].title, "xLantern Harbor");

    let mut seeders = field("td.missing");
    seeders.optional = true;
    seeders.default = Some("5".to_owned());
    let def = definition(
        rows("tr"),
        &[
            ("title", field("td.name")),
            ("seeders", seeders),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(parse(&def, html).unwrap()[0].seeders, Some(5));

    let mut seeders = field("td.missing");
    seeders.default = Some("7".to_owned());
    let def = definition(
        rows("tr"),
        &[
            ("title", field("td.name")),
            ("seeders", seeders),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(parse(&def, html).unwrap()[0].seeders, Some(0));

    let html = r#"<table><tr><td><a class="dl" href="/get/1">get</a></td></tr></table>"#;
    let def = definition(
        rows("tr"),
        &[
            ("title", text_field("{{ .Result.name }}")),
            ("name", field("td.missing")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert!(parse(&def, html).unwrap().is_empty());

    let def = definition(
        rows("tr"),
        &[
            ("title_default", field("td.name")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let html = r#"<table><tr><td class="name">Lantern Harbor</td><td><a class="dl" href="/get/1">get</a></td></tr></table>"#;
    assert_eq!(parse(&def, html).unwrap()[0].title, "Lantern Harbor");

    let def = definition(
        rows("tr"),
        &[
            ("title_default", text_field("Long title...")),
            ("title_optional", text_field("Whole title")),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(parse(&def, html).unwrap()[0].title, "Whole title");

    let def = definition(
        rows("tr"),
        &[
            ("title", field("td.name")),
            (
                "magnet",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    assert_eq!(
        parse(&def, html).unwrap()[0].download_url,
        "https://lantern.invalid/get/1"
    );

    let mut title = field("td.name");
    title.filters = vec![filter("andmatch", &[])];
    let def = definition(
        rows("tr"),
        &[
            ("title", title),
            (
                "download",
                FieldSpec {
                    selector: Some("a.dl".to_owned()),
                    attribute: Some("href".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let html = r#"<table><tr><td class="name">Copper Lantern</td><td><a class="dl" href="/1">d</a></td></tr><tr><td class="name">Paper Harbor</td><td><a class="dl" href="/2">d</a></td></tr></table>"#;
    let results = parse_with(
        &def,
        html,
        &keywords_context("copper lantern"),
        Some("html"),
        "Lantern",
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].title, "Copper Lantern");
}

#[test]
fn json_path_dotted_index_bracket_and_errors() {
    let html = r#"{"results":[{"name":"Ubuntu 22.04","magnet":"magnet:?xt=urn:btih:abc123","bytes":"4500000000","seeds":"100","peers":"50"},{"name":"Debian 12","magnet":"magnet:?xt=urn:btih:def456","bytes":"650000000","seeds":"200","peers":"25"}]}"#;
    let def = definition(
        rows("$.results"),
        &[
            ("title", field("name")),
            ("download", field("magnet")),
            ("size", field("bytes")),
            ("seeders", field("seeds")),
            ("leechers", field("peers")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestJSON",
    )
    .unwrap();
    assert_eq!(titles(&results), ["Ubuntu 22.04", "Debian 12"]);
    assert_eq!(results[0].size, 4_500_000_000);
    assert_eq!(results[0].seeders, Some(100));

    let html = r#"{"data":{"movies":[{"name":"Test Movie","magnet":"magnet:?xt=urn:btih:abc123","seeds":50,"peers":10}]}}"#;
    let def = definition(
        rows("data.movies"),
        &[
            ("title", field("name")),
            ("download", field("magnet")),
            ("seeders", field("seeds")),
            ("leechers", field("peers")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestNested",
    )
    .unwrap();
    assert_eq!(results[0].title, "Test Movie");

    let html = r#"{"items":[{"name":"Nested","magnet":"magnet:?xt=urn:btih:abc","children":[{"name":"Child","url":"/c"}]}]}"#;
    let def = definition(
        rows("$.items[0]"),
        &[("title", field("name")), ("download", field("magnet"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestIndex",
    )
    .unwrap();
    assert_eq!(results[0].title, "Nested");

    let html = r#"{"items":[{"items":[{"title":"Deep"}],"url":"/d"}]}"#;
    let def = definition(
        rows("items"),
        &[
            ("title", field("items[0].title")),
            ("download", field("url")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestFieldIndex",
    )
    .unwrap();
    assert_eq!(results[0].title, "Deep");

    let html = r#"{"data":{"key-with-dashes":[{"name":"Dashed","url":"/d"}]}}"#;
    let def = definition(
        rows(r#"data.["key-with-dashes"]"#),
        &[("title", field("name")), ("download", field("url"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestQuoted",
    )
    .unwrap();
    assert_eq!(results[0].title, "Dashed");

    let def = definition(
        rows("data.items"),
        &[("title", field("name")), ("download", field("url"))],
    );
    let error = parse_with(
        &def,
        r#"{"data": []}"#,
        &TemplateContext::default(),
        Some("json"),
        "Bad",
    )
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    let error = parse_with(
        &def,
        r#"{"data": "x"}"#,
        &TemplateContext::default(),
        Some("json"),
        "Bad",
    )
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    assert!(error.to_string().contains("does not apply to the response"));

    let def = definition(
        rows("nope"),
        &[("title", field("name")), ("download", field("url"))],
    );
    assert!(
        parse_with(
            &def,
            r#"{"a":1}"#,
            &TemplateContext::default(),
            Some("json"),
            "Bad"
        )
        .unwrap()
        .is_empty()
    );

    let error = parse_with(
        &definition(
            rows("$.results"),
            &[("title", field("name")), ("download", field("link"))],
        ),
        "not valid json {",
        &TemplateContext::default(),
        Some("json"),
        "Bad",
    )
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    assert!(error.to_string().contains("Invalid JSON"));
}

#[test]
fn json_rows_attribute_parent_and_count_selector() {
    let html = r#"{"data":{"movies":[{"title_long":"Zootopia 2 (2025)","torrents":[{"url":"https://example.com/download/720p","size_bytes":1040554394,"seeds":100,"peers":50},{"url":"https://example.com/download/1080p","size_bytes":2136746230,"seeds":200,"peers":75}]},{"title_long":"Paper Harbor","torrents":[{"url":"https://example.com/download/3","size_bytes":300,"seeds":3,"peers":1}]}]}}"#;
    let mut row_spec = rows("data.movies");
    row_spec.attribute = Some("torrents".to_owned());
    let def = definition(
        row_spec,
        &[
            ("title", field("..title_long")),
            ("download", field("url")),
            ("size", field("size_bytes")),
            ("seeders", field("seeds")),
            ("leechers", field("peers")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "TestExpand",
    )
    .unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(
        titles(&results),
        ["Zootopia 2 (2025)", "Zootopia 2 (2025)", "Paper Harbor"]
    );
    assert_eq!(results[0].size, 1_040_554_394);
    assert_eq!(results[1].size, 2_136_746_230);

    let html = r#"{"data":[{"id":"101","attributes":{"name":"Lantern Harbor"}}]}"#;
    let mut row_spec = rows("data");
    row_spec.attribute = Some("attributes".to_owned());
    let def = definition(
        row_spec,
        &[("title", field("name")), ("download", field("..id"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Unit3d",
    )
    .unwrap();
    assert_eq!(results[0].title, "Lantern Harbor");
    assert_eq!(results[0].download_url, "https://lantern.invalid/101");

    let html = r#"[{"id":"0","name":"No results returned","info_hash":"0000000000000000000000000000000000000000","seeders":"0","leechers":"0"}]"#;
    let mut row_spec = rows("$");
    row_spec.count_selector = Some("$[0].id".to_owned());
    let def = definition(
        row_spec,
        &[
            ("title", field("name")),
            ("download", field("info_hash")),
            ("seeders", field("seeders")),
            ("leechers", field("leechers")),
        ],
    );
    assert!(
        parse_with(&def, html, &TemplateContext::default(), Some("json"), "Tpb")
            .unwrap()
            .is_empty()
    );

    let html = r#"[{"id":"101","name":"Glass Orchard","info_hash":"E9F759B6A26113F3745311DAD4BD332B4612EB60","seeders":"572","leechers":"98"}]"#;
    assert_eq!(
        parse_with(&def, html, &TemplateContext::default(), Some("json"), "Tpb")
            .unwrap()
            .len(),
        1
    );

    let html = r#"{"response":{"numFound":0,"docs":[{"title":"X","doc":"/1"}]}}"#;
    let mut row_spec = rows("response.docs");
    row_spec.count_selector = Some("response.numFound".to_owned());
    let def = definition(
        row_spec,
        &[("title", field("title")), ("download", field("doc"))],
    );
    assert!(
        parse_with(&def, html, &TemplateContext::default(), Some("json"), "Ia")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn json_case_defaults_and_text_fields() {
    let html = r#"{"data":{"items":[{"quality":"1080p","size":1234,"url":"/1"},{"quality":"4320p","size":1.5,"url":"/2"},{"size":9,"url":"/3"}]}}"#;
    let mut title = field("quality");
    title.case = vec![
        ("720p".to_owned(), "SD".to_owned()),
        ("1080p".to_owned(), "HD".to_owned()),
        ("*".to_owned(), "OTHER".to_owned()),
    ];
    let def = definition(
        rows("data.items"),
        &[("title", title), ("download", field("url"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Case",
    )
    .unwrap();
    assert_eq!(titles(&results), ["HD", "OTHER", "OTHER"]);

    let mut title = field("missing");
    title.case = vec![
        ("x".to_owned(), "hit".to_owned()),
        ("*".to_owned(), "dflt".to_owned()),
    ];
    let def = definition(
        rows("data.items"),
        &[("title", title), ("download", field("url"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Case",
    )
    .unwrap();
    assert_eq!(results[0].title, "dflt");

    let mut title = field("quality");
    title.case = vec![("720p".to_owned(), "SD".to_owned())];
    let def = definition(
        rows("data.items"),
        &[("title", title), ("download", field("url"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Case",
    )
    .unwrap();
    assert!(results.is_empty());

    let mut title = field("size");
    title.case = vec![
        ("1234".to_owned(), "hit".to_owned()),
        ("*".to_owned(), "miss".to_owned()),
    ];
    let def = definition(
        rows("data.items"),
        &[("title", title), ("download", field("url"))],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Case",
    )
    .unwrap();
    assert_eq!(results[0].title, "hit");

    let mut seeders = field("seeds");
    seeders.optional = true;
    seeders.default = Some("7".to_owned());
    let mut leechers = field("peers");
    leechers.default = Some("3".to_owned());
    let def = definition(
        rows("data.items"),
        &[
            ("title", field("quality")),
            ("download", field("url")),
            ("seeders", seeders),
            ("leechers", leechers),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Defaults",
    )
    .unwrap();
    assert_eq!(results[0].seeders, Some(7));
    assert_eq!(results[0].leechers, Some(0));

    let html = r#"{"items":[{"name":"Lantern Harbor","link":"magnet:?xt=urn:btih:aa"}]}"#;
    let mut category = field("q");
    category.case = vec![
        ("720p".to_owned(), "45".to_owned()),
        ("*".to_owned(), "1".to_owned()),
    ];
    category.filters = vec![filter("append", &[yaml("0")])];
    let def = definition(
        rows("items"),
        &[
            ("title", field("name")),
            ("download", field("link")),
            ("seeders", field("q")),
            ("leechers", field("missing")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Case",
    )
    .unwrap();
    assert_eq!(results[0].title, "Lantern Harbor");

    let html = r#"{"results":[{"name":"Paper Harbor 2031","magnet":"magnet:?xt=urn:btih:2222222222222222222222222222222222222222"}]}"#;
    let def = definition(
        rows("results"),
        &[
            ("title", text_field("{{ .Result.title_b }}")),
            ("title_b", text_field("{{ .Result.title_a }} [b]")),
            ("title_a", text_field("{{ .Result.name }} [a]")),
            ("name", field("name")),
            ("download", field("magnet")),
        ],
    );
    let results = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("json"),
        "Text",
    )
    .unwrap();
    assert_eq!(results[0].title, "Paper Harbor 2031 [a] [b]");
}

#[test]
fn xml_rows_selectors_case_and_presence() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0"><channel>
  <item>
    <title>Ubuntu 24.04</title>
    <link>magnet:?xt=urn:btih:AAA</link>
    <size>1500000000</size>
    <pubDate>Sat, 03 Jan 2026 01:27:58 GMT</pubDate>
    <enclosure url="http://example.invalid/d/1" length="1048576"/>
    <torznab:attr xmlns:torznab="http://torznab.com/schemas/2015/feed" name="seeders" value="12"/>
  </item>
  <item>
    <title>Ubuntu 22.04</title>
    <link>magnet:?xt=urn:btih:BBB</link>
    <size>1400000000</size>
  </item>
</channel></rss>"#;
    let def = definition(
        rows("rss > channel > item"),
        &[
            ("title", field("title")),
            ("download", field("link")),
            ("size", field("size")),
            (
                "seeders",
                FieldSpec {
                    selector: Some("[name=seeders]".to_owned()),
                    attribute: Some("value".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let results = parse_with(
        &def,
        xml,
        &TemplateContext::default(),
        Some("xml"),
        "XML Test",
    )
    .unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].title, "Ubuntu 24.04");
    assert_eq!(results[0].seeders, Some(12));
    assert_eq!(results[1].seeders, Some(0));

    let xml = r#"<rss xmlns:tv="http://example.invalid/tv"><channel><item>
      <title>Lantern Harbor</title>
      <tv:raw_title>Lantern.Harbor.1080p</tv:raw_title>
      <enclosure url="http://example.invalid/d/1"/>
    </item></channel></rss>"#;
    let def = definition(
        rows("rss > channel > item"),
        &[
            ("title", field("title")),
            ("raw", field("raw_title")),
            (
                "download",
                FieldSpec {
                    selector: Some("enclosure".to_owned()),
                    attribute: Some("url".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let results = parse_with(&def, xml, &TemplateContext::default(), Some("xml"), "XML").unwrap();
    assert_eq!(results[0].title, "Lantern Harbor");

    let xml = r"<rss><channel><item>
      <raw_title>Ubuntu 1080p WEB</raw_title>
      <title>Ubuntu</title>
      <link>magnet:?xt=urn:btih:DDD</link>
    </item></channel></rss>";
    let mut raw = field("raw_title");
    raw.case = vec![
        (":contains(\"1080p\")".to_owned(), "HD".to_owned()),
        ("*".to_owned(), "SD".to_owned()),
    ];
    let def = definition(
        rows("rss/channel/item"),
        &[
            ("title", field("title")),
            ("download", field("link")),
            ("seeders", raw),
        ],
    );
    let results = parse_with(
        &def,
        xml,
        &TemplateContext::default(),
        Some("xml"),
        "XML Case",
    )
    .unwrap();
    assert_eq!(results[0].seeders, Some(0));

    let xml = r#"<rss><channel>
      <item><title>Lantern Harbor</title><enclosure url="http://example.invalid/d/1"/></item>
      <item><title>Quiet Orchard</title></item>
    </channel></rss>"#;
    let make = |selector: &str, key: &str| {
        let mut f = FieldSpec {
            case: vec![(key.to_owned(), "12".to_owned())],
            optional: true,
            ..Default::default()
        };
        f.selector = Some(selector.to_owned());
        let def = definition(
            rows("rss/channel/item"),
            &[
                ("title", field("title")),
                ("download", field("title")),
                ("seeders", f),
            ],
        );
        parse_with(
            &def,
            xml,
            &TemplateContext::default(),
            Some("xml"),
            "XML Case",
        )
        .unwrap()
    };
    assert_eq!(make("", "title")[0].seeders, Some(12));
    let results = make("", "enclosure");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].seeders, Some(12));
    assert_eq!(results[1].seeders, Some(0));

    let xml =
        r#"<torrents><torrent name="Debian 12" magnet="magnet:?xt=urn:btih:CCC"/></torrents>"#;
    let def = definition(
        rows("torrents/torrent"),
        &[
            (
                "title",
                FieldSpec {
                    selector: Some(".".to_owned()),
                    attribute: Some("name".to_owned()),
                    ..Default::default()
                },
            ),
            (
                "download",
                FieldSpec {
                    selector: Some(".".to_owned()),
                    attribute: Some("magnet".to_owned()),
                    ..Default::default()
                },
            ),
        ],
    );
    let results = parse_with(
        &def,
        xml,
        &TemplateContext::default(),
        Some("xml"),
        "XML Attr",
    )
    .unwrap();
    assert_eq!(results[0].title, "Debian 12");

    let error = parse_with(
        &definition(
            rows("item"),
            &[("title", field("title")), ("download", field("link"))],
        ),
        "<rss><item>",
        &TemplateContext::default(),
        Some("xml"),
        "XML",
    )
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    assert!(error.to_string().contains("XML parse error"));
}

#[test]
fn error_messages_name_the_indexer_or_format() {
    let html = "<html><body><table><tr><td>x</td></tr></table></body></html>";
    let def = definition(rows("tr[[["), &basic_fields());
    let error = parse_with(
        &def,
        html,
        &TemplateContext::default(),
        Some("html"),
        "Bad Selector",
    )
    .unwrap_err();
    assert_eq!(error.kind_name(), "search_failed");
    let message = error.to_string();
    assert!(message.contains("Bad Selector"));
    assert!(message.contains("tr[[["));
}

/// Elixir's `compile errors` tests: a `case` value or `remove` entry that
/// `to_string/1` cannot convert makes `Plan.compile` raise, which the result
/// parser reports as a `search_failed` naming the indexer, never a crash and
/// never a silently accepted definition. An empty body is not compiled.
#[test]
fn non_scalar_case_values_and_remove_entries_fail_the_search() {
    let html = "<html><body><table><tr><td>x</td></tr></table></body></html>";
    let compile_failure = |field_yaml: &str, indexer: &str| {
        let yaml_text = format!(
            "id: bad\nname: {indexer}\nlinks: [\"{BASE}/\"]\ncaps:\n  modes: {{search: [q]}}\n\
             search:\n  path: /search\n  rows: {{selector: tr}}\n  fields:\n    \
             title: {field_yaml}\n    download: {{selector: a, attribute: href}}\n"
        );
        let definition = cardigann::parse_definition(&yaml_text).expect("definition parses");
        assert!(parse(&definition, "  ").unwrap().is_empty());
        let error = parse_with(
            &definition,
            html,
            &TemplateContext::default(),
            Some("html"),
            indexer,
        )
        .unwrap_err();
        assert_eq!(error.kind_name(), "search_failed");
        error.to_string()
    };

    let message = compile_failure(r#"{selector: td, case: {"*": {nested: map}}}"#, "Bad Case");
    assert!(
        message.contains(
            "Failed to compile the Bad Case definition: protocol String.Chars not implemented \
             for type Map\n\nGot value:\n\n    %{\"nested\" => \"map\"}\n"
        ),
        "{message}"
    );

    let message = compile_failure("{selector: td, remove: [{nested: map}]}", "Bad Remove");
    assert!(
        message.contains("Failed to compile the Bad Remove definition: protocol String.Chars"),
        "{message}"
    );

    // A bare map `remove` is wrapped in a list and fails the same way; a list
    // that is not chardata raises List.to_string's ArgumentError.
    let message = compile_failure("{selector: td, remove: {nested: map}}", "Bare Remove");
    assert!(
        message.contains("Failed to compile the Bare Remove definition"),
        "{message}"
    );
    let message = compile_failure(r#"{selector: td, case: {"*": [1.5]}}"#, "List Case");
    assert!(
        message.contains("cannot convert the given list to a string.") && message.contains("[1.5]"),
        "{message}"
    );

    // Chardata lists convert as Elixir's to_string/1 does, so they compile.
    let yaml_text = format!(
        "id: ok\nname: Fine\nlinks: [\"{BASE}/\"]\ncaps:\n  modes: {{search: [q]}}\n\
         search:\n  path: /search\n  rows: {{selector: tr}}\n  fields:\n    \
         title: {{selector: td, case: {{\"*\": [Light, house]}}}}\n    \
         download: {{text: \"{BASE}/x.torrent\"}}\n    size: {{text: 1 GB}}\n    \
         seeders: {{text: 1}}\n"
    );
    let definition = cardigann::parse_definition(&yaml_text).expect("definition parses");
    assert_eq!(
        definition.search.fields["title"].case,
        vec![("*".to_owned(), "Lighthouse".to_owned())]
    );
    assert_eq!(
        titles(&parse(&definition, html).unwrap()),
        vec!["Lighthouse"]
    );
}

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("cardigann")
}

fn fixture_context(
    definition: &ParsedDefinition,
    query: &str,
    config: Option<Value>,
) -> TemplateContext {
    let base = definition.links.first().cloned().unwrap_or_default();
    cardigann::build_context(
        definition,
        query,
        &config.unwrap_or_else(|| json!({})),
        None,
        None,
        None,
        None,
        None,
        &[],
        Some(&base),
    )
}

fn fixture_query(dir: &Path) -> String {
    let metadata = std::fs::read_to_string(dir.join("metadata.json")).ok();
    let value: Option<Value> = metadata.and_then(|text| serde_json::from_str(&text).ok());
    value
        .as_ref()
        .and_then(|metadata| metadata.get("query"))
        .and_then(Value::as_str)
        .map_or_else(|| "test".to_owned(), str::to_owned)
}

fn run_fixture(
    dir: &Path,
    query: &str,
    config: Option<Value>,
) -> Option<Result<Vec<SearchResult>, mydia_indexers::IndexerError>> {
    let yaml_text = std::fs::read_to_string(dir.join("definition.yml")).ok()?;
    let definition = cardigann::parse_definition(&yaml_text).expect("definition parses");
    let response = ["response.html", "response.json", "response.xml"]
        .into_iter()
        .find_map(|name| std::fs::read(dir.join(name)).ok())
        .map(|bytes| cardigann::charset::decode(&bytes, &definition.encoding));
    let body = response?;
    let ctx = fixture_context(&definition, query, config);
    let path = definition.search.paths.first()?.clone();
    let base = definition.links.first().cloned().unwrap_or_default();
    Some(parse_results(
        &definition,
        &body,
        &definition.name,
        &base,
        &path,
        &ctx,
    ))
}

#[test]
fn shipped_definitions_parse_and_run_their_fixtures() {
    let root = fixture_root();
    let mut dirs: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("definition.yml").is_file())
        .collect();
    dirs.sort();
    assert!(
        dirs.len() >= 28,
        "expected every shipped fixture definition, found {}",
        dirs.len()
    );

    let minimums: &[(&str, usize)] = &[
        ("acgrip", 2),
        ("bitsearch", 5),
        ("byrutor", 2),
        ("internetarchive", 2),
        ("magnetdownload", 1),
        ("megapeer", 2),
        ("nekobt", 2),
        ("rutor", 2),
        ("torrentdownloads", 2),
        ("torrentgalaxyclone", 1),
        ("torrentkitty", 2),
        ("torrentproject2", 2),
        ("world-torrent", 2),
    ];
    for dir in &dirs {
        let id = dir.file_name().unwrap().to_string_lossy().into_owned();
        let yaml_text = std::fs::read_to_string(dir.join("definition.yml")).unwrap();
        let definition = cardigann::parse_definition(&yaml_text)
            .unwrap_or_else(|error| panic!("{id} definition failed to parse: {error}"));
        assert!(!definition.search.fields.is_empty(), "{id} has no fields");

        let Some(result) = run_fixture(dir, &fixture_query(dir), None) else {
            continue;
        };
        let results =
            result.unwrap_or_else(|error| panic!("{id} fixture failed to parse: {error}"));
        if let Some((_, min)) = minimums.iter().find(|(name, _)| *name == id) {
            assert!(
                results.len() >= *min,
                "{id}: expected at least {min} results, got {}",
                results.len()
            );
        }
        if id == "yts" {
            assert!(results.len() > 10, "yts expected many expanded results");
        }
        for result in &results {
            assert!(!result.title.is_empty(), "{id} produced an empty title");
            assert!(
                !result.download_url.is_empty(),
                "{id} produced an empty download URL"
            );
        }
    }
}

/// A definition may give its categories as a `caps.categories` map of site
/// name to Torznab category instead of a `categorymappings` list.
#[test]
fn a_caps_categories_map_gives_releases_their_category() {
    let results = run_fixture(&fixture_root().join("bitsearch"), "Copper Lantern", None)
        .unwrap()
        .unwrap();
    let categories: Vec<_> = results.iter().map(|result| result.category).collect();
    assert_eq!(
        categories,
        // The last row's section is in no mapping, so it stays unmapped.
        [Some(2000), Some(5000), Some(5070), Some(2000), Some(0)]
    );

    let mut mapped = definition(rows(".row"), &[]);
    mapped.caps = cardigann::parse_definition(
        "{id: a, name: a, links: [https://lantern.invalid/], caps: {categories: {Other: Other, \
         2040: Movies/HD, 2045: Movies/UHD}, categorymappings: [{id: 7, cat: TV/HD}], modes: {}}, \
         search: {paths: [{path: /}], rows: {selector: .row}, fields: {title: {selector: a}}}}",
    )
    .unwrap()
    .caps;
    mapped.search.fields = BTreeMap::from([
        ("category".to_owned(), field("i")),
        ("title".to_owned(), field("a")),
        ("download".to_owned(), text_field("/get/1.torrent")),
    ]);
    for (site, expected) in [
        // Prowlarr compares without regard to case and splits on commas.
        ("other", 8000),
        (",2045,2040", 2045),
        ("7", 5040),
        ("nothing", 0),
    ] {
        let body = format!("<div class='row'><i>{site}</i><a>Copper Lantern</a></div>");
        let path = mapped.search.paths[0].clone();
        let results = parse_results(
            &mapped,
            &body,
            "Lantern",
            BASE,
            &path,
            &TemplateContext::default(),
        )
        .unwrap();
        assert_eq!(results[0].category, Some(expected), "{site}");
    }
}

#[test]
fn shipped_definition_snapshot_assertions() {
    let root = fixture_root();
    let showrss = root.join("showrss");
    let results = run_fixture(&showrss, "", None).unwrap().unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().all(|result| !result.title.is_empty()));
    let results = run_fixture(&showrss, "test", None).unwrap().unwrap();
    assert!(results.is_empty());

    let crackingpatching = root.join("crackingpatching");
    let results = run_fixture(&crackingpatching, "", None).unwrap().unwrap();
    assert!(results.len() >= 2);
    let results = run_fixture(&crackingpatching, "ubuntu", None)
        .unwrap()
        .unwrap();
    assert!(results.is_empty());
    let results = run_fixture(&crackingpatching, "orchard desktop", None)
        .unwrap()
        .unwrap();
    assert!(results.len() >= 2);
    assert!(results.iter().all(|result| {
        let title = result.title.to_lowercase();
        title.contains("orchard") && title.contains("desktop")
    }));

    let internetarchive = root.join("internetarchive");
    let results = run_fixture(&internetarchive, "Copper Lantern", None)
        .unwrap()
        .unwrap();
    assert!(results.len() >= 2);
    assert!(results[0].download_url.contains("magnet:?xt=urn:btih:"));
    assert!(results[0].download_url.contains(&"1".repeat(40)));
    assert!(
        results[0]
            .info_url
            .as_deref()
            .unwrap()
            .contains("/details/copper-lantern-1931")
    );
    let results = run_fixture(
        &internetarchive,
        "Copper Lantern",
        Some(json!({"noMagnet": true, "titleOnly": true})),
    )
    .unwrap()
    .unwrap();
    assert!(
        results[0]
            .download_url
            .contains("/download/copper-lantern-1931/copper-lantern-1931_archive.torrent")
    );

    let nekobt = root.join("nekobt");
    let results = run_fixture(&nekobt, "Copper Lantern", None)
        .unwrap()
        .unwrap();
    assert!(results.len() >= 2);
    assert_eq!(results[0].seeders, Some(12));
    assert_eq!(results[1].seeders, Some(7));
    assert_eq!(results[0].leechers, Some(3));

    let thepiratebay = root.join("thepiratebay");
    let results = run_fixture(&thepiratebay, "ubuntu", None).unwrap().unwrap();
    assert!(!results.is_empty());
    assert!(results.iter().any(|result| result.seeders.unwrap_or(0) > 0));
    assert!(results.iter().any(|result| result.size > 0));

    let yts = root.join("yts");
    let results = run_fixture(&yts, "avengers", None).unwrap().unwrap();
    assert!(results.len() > 10);
    assert!(results.iter().any(|result| result.title.contains("720p")
        || result.title.contains("1080p")
        || result.title.contains("2160p")));
    assert!(results.iter().any(|result| result.size > 0));

    let megapeer = root.join("megapeer");
    let results = run_fixture(&megapeer, "2026", None).unwrap().unwrap();
    assert!(results.len() >= 2);
    assert!(
        results
            .iter()
            .all(|result| result.title.chars().count() > 0)
    );
}
