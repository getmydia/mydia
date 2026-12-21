//! Cardigann definition loading: `replaces` superseding a replaced definition
//! and `CardigannOverrides` patches applied at parse, as Elixir's
//! `CardigannParser.parse_definition/1` and `CardigannOverrides` do.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_indexers::cardigann;
use mydia_indexers::cardigann::ParsedDefinition;
use serde_json::json;

fn definition_yaml(id: &str, replaces: &[&str]) -> String {
    let mut replaces_block = String::new();
    if !replaces.is_empty() {
        replaces_block.push_str("replaces:\n");
        for replaced in replaces {
            replaces_block.push_str("  - ");
            replaces_block.push_str(replaced);
            replaces_block.push('\n');
        }
    }
    format!(
        r#"---
id: {id}
{replaces_block}name: {id}
description: Definition load test
language: en-US
type: public
encoding: UTF-8
links:
  - https://lantern.invalid/
caps:
  categorymappings:
    - {{id: 1, cat: Movies, desc: Movies}}
search:
  path: "search/{{{{ .Keywords }}}}"
  rows:
    selector: "table tr"
  fields:
    title:
      selector: a
"#
    )
}

fn ids(loaded: &[ParsedDefinition]) -> Vec<&str> {
    loaded.iter().map(|d| d.id.as_str()).collect()
}

#[test]
fn definition_that_replaces_another_supersedes_it() {
    let old = definition_yaml("zetorrents", &[]);
    let new = definition_yaml("world-torrent", &["zetorrents"]);

    let loaded = cardigann::load_definitions([old.as_str(), new.as_str()]).unwrap();
    assert_eq!(ids(&loaded), vec!["world-torrent"]);
    assert_eq!(loaded[0].replaces, vec!["zetorrents"]);

    let old_alone = cardigann::load_definitions([old.as_str()]).unwrap();
    assert_eq!(ids(&old_alone), vec!["zetorrents"]);
}

#[test]
fn replaces_supersedes_the_replaced_definition_in_any_load_order() {
    let old = definition_yaml("zetorrents", &[]);
    let new = definition_yaml("world-torrent", &["zetorrents"]);

    let loaded = cardigann::load_definitions([new.as_str(), old.as_str()]).unwrap();
    assert_eq!(ids(&loaded), vec!["world-torrent"]);
}

#[test]
fn replaces_chain_leaves_only_the_replacing_definition() {
    let oldest = definition_yaml("torrent9clone", &[]);
    let middle = definition_yaml("torrent9-tel", &["torrent9clone"]);
    let newest = definition_yaml("world-torrent", &["torrent9-tel"]);

    let loaded =
        cardigann::load_definitions([oldest.as_str(), middle.as_str(), newest.as_str()]).unwrap();
    assert_eq!(ids(&loaded), vec!["world-torrent"]);
}

#[test]
fn replaces_matches_definition_ids_verbatim() {
    let old = definition_yaml("zetorrents", &[]);
    let new = definition_yaml("world-torrent", &["Zetorrents"]);

    let loaded = cardigann::load_definitions([old.as_str(), new.as_str()]).unwrap();
    assert_eq!(ids(&loaded), vec!["zetorrents", "world-torrent"]);
}

#[test]
fn definition_naming_itself_in_replaces_supersedes_nothing() {
    let itself = definition_yaml("lantern", &["lantern"]);

    let loaded = cardigann::load_definitions([itself.as_str()]).unwrap();
    assert_eq!(ids(&loaded), vec!["lantern"]);
}

#[test]
fn shipped_world_torrent_definition_supersedes_its_replaced_ids() {
    let world = include_str!("fixtures/cardigann/world-torrent/definition.yml");
    let parsed = cardigann::parse_definition(world).unwrap();
    assert_eq!(
        parsed.replaces,
        vec!["zetorrents", "torrent9clone", "torrent9-tel", "nortorrent"]
    );

    let old = definition_yaml("zetorrents", &[]);
    let loaded = cardigann::load_definitions([old.as_str(), world]).unwrap();
    assert_eq!(ids(&loaded), vec!["world-torrent"]);
}

#[test]
fn definition_overrides_are_registered_by_indexer_id() {
    assert!(cardigann::overrides::has_override("1337x"));
    assert!(!cardigann::overrides::has_override("unknown-indexer"));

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
    let yaml = definition_yaml("lantern", &[]);
    let parsed = cardigann::parse_definition(&yaml).unwrap();
    assert_eq!(parsed.search.paths.len(), 1);
    assert_eq!(parsed.search.paths[0].path, "search/{{ .Keywords }}");
}
