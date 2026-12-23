//! Cardigann definition loading: the `replaces` list and `CardigannOverrides`
//! patches applied at parse, as Elixir's `CardigannParser.parse_definition/1`
//! and `CardigannOverrides` do.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_indexers::cardigann;
use serde_json::json;

#[test]
fn shipped_world_torrent_definition_parses_its_replaced_ids() {
    let world = include_str!("fixtures/cardigann/world-torrent/definition.yml");
    let parsed = cardigann::parse_definition(world).unwrap();
    assert_eq!(
        parsed.replaces,
        vec!["zetorrents", "torrent9clone", "torrent9-tel", "nortorrent"]
    );
}

#[test]
fn definition_overrides_are_registered_by_indexer_id() {
    let entry = cardigann::overrides::get_override("1337x").unwrap();
    assert!(entry.description.contains("sort-search"));
    assert!(cardigann::overrides::get_override("unknown-indexer").is_none());
    assert!(
        cardigann::overrides::list_overrides()
            .iter()
            .any(|(id, _)| *id == "1337x")
    );
}

#[test]
fn parse_definition_applies_the_1337x_override() {
    let yaml = r#"---
id: 1337x
name: 1337x
description: 1337x override test
language: en-US
type: public
encoding: UTF-8
links:
  - https://lantern.invalid/
caps:
  categorymappings:
    - {id: 1, cat: Movies, desc: Movies}
search:
  paths:
    - path: "sort-search/{{ .Keywords }}/time/desc/1/"
  rows:
    selector: "table tr"
  fields:
    title:
      selector: a
"#;
    let parsed = cardigann::parse_definition(yaml).unwrap();
    let paths = parsed
        .search
        .paths
        .iter()
        .map(|path| path.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 4);
    assert!(paths.iter().all(|path| !path.contains("sort-search")));
    for path in &paths {
        assert!(
            path.contains("search/{{ or .Query.Album .Query.Artist .Keywords }}/"),
            "path does not use the working search route: {path}"
        );
    }
    assert!(paths[0].contains("search/{{ or .Query.Album .Query.Artist .Keywords }}/1/"));
    assert!(paths[0].contains("cat/Movies"));
    assert!(paths[1].contains("cat/TV"));
    assert!(paths[2].contains("cat/Music"));
    assert!(paths[3].contains("cat/Other"));

    let ctx = cardigann::build_context(
        &parsed,
        "ubuntu",
        &json!({}),
        None,
        None,
        None,
        None,
        None,
        &[],
        None,
    );
    assert_eq!(
        cardigann::template::render_encoded(&parsed.search.paths[0].path, &ctx),
        "search/ubuntu/1/"
    );
}

#[test]
fn shipped_1337x_definition_parses_with_the_override_paths() {
    let fixture = include_str!("fixtures/cardigann/1337x/definition.yml");
    let parsed = cardigann::parse_definition(fixture).unwrap();
    assert_eq!(parsed.search.paths.len(), 4);
    assert!(
        parsed
            .search
            .paths
            .iter()
            .all(|path| !path.path.contains("sort-search"))
    );
}

#[test]
fn definition_without_an_override_keeps_its_search_paths() {
    let yaml = r#"---
id: lantern
name: lantern
description: Definition load test
language: en-US
type: public
encoding: UTF-8
links:
  - https://lantern.invalid/
caps:
  categorymappings:
    - {id: 1, cat: Movies, desc: Movies}
search:
  path: "search/{{ .Keywords }}"
  rows:
    selector: "table tr"
  fields:
    title:
      selector: a
"#;
    let parsed = cardigann::parse_definition(yaml).unwrap();
    assert_eq!(parsed.search.paths.len(), 1);
    assert_eq!(parsed.search.paths[0].path, "search/{{ .Keywords }}");
}
