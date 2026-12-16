//! The whole-schema gate: the Library API schema against Elixir's committed
//! SDL (`parity/graphql/library.graphql`, `priv/graphql/library.graphql` at
//! `parity/graphql/COMMIT`), definitions and descriptions alike.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: an unexpected result must fail the test"
)]

use std::collections::BTreeMap;
use std::path::Path;

use async_graphql_parser::types::{TypeKind, TypeSystemDefinition};
use mydia_graphql::sdl;

fn elixir_sdl() -> String {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../parity/graphql/library.graphql");
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn sdl_equals_elixir() {
    let ours = sdl::canonicalize(&mydia_library_api::schema::sdl()).unwrap();
    let theirs = sdl::canonicalize(&elixir_sdl()).unwrap();
    if ours != theirs {
        let (only_ours, only_theirs) = sdl::diff(&ours, &theirs);
        panic!(
            "the Library API schema differs from Elixir's\n\nonly in ours:\n  {}\n\nonly in Elixir's:\n  {}\n",
            only_ours.join("\n  "),
            only_theirs.join("\n  ")
        );
    }
}

/// Every description in `sdl`, keyed by `Type`, `Type.field`,
/// `Type.field(arg)` or `Enum.VALUE`, with whitespace collapsed (the two
/// printers wrap long descriptions differently).
fn descriptions(sdl: &str) -> BTreeMap<String, String> {
    let doc = async_graphql_parser::parse_schema(sdl).unwrap();
    let mut out = BTreeMap::new();
    let mut put = |key: String, desc: Option<&str>| {
        if let Some(desc) = desc {
            out.insert(key, desc.split_whitespace().collect::<Vec<_>>().join(" "));
        }
    };
    for def in &doc.definitions {
        let TypeSystemDefinition::Type(ty) = def else {
            continue;
        };
        let ty = &ty.node;
        let name = ty.name.node.as_str();
        put(
            name.to_owned(),
            ty.description.as_ref().map(|d| d.node.as_str()),
        );
        match &ty.kind {
            TypeKind::Object(o) => {
                for f in &o.fields {
                    let field = format!("{name}.{}", f.node.name.node);
                    put(
                        field.clone(),
                        f.node.description.as_ref().map(|d| d.node.as_str()),
                    );
                    for a in &f.node.arguments {
                        put(
                            format!("{field}({})", a.node.name.node),
                            a.node.description.as_ref().map(|d| d.node.as_str()),
                        );
                    }
                }
            }
            TypeKind::InputObject(i) => {
                for f in &i.fields {
                    put(
                        format!("{name}.{}", f.node.name.node),
                        f.node.description.as_ref().map(|d| d.node.as_str()),
                    );
                }
            }
            TypeKind::Enum(e) => {
                for v in &e.values {
                    put(
                        format!("{name}.{}", v.node.value.node),
                        v.node.description.as_ref().map(|d| d.node.as_str()),
                    );
                }
            }
            _ => {}
        }
    }
    out
}

#[test]
fn descriptions_equal_elixir() {
    let ours = descriptions(&mydia_library_api::schema::sdl());
    let theirs = descriptions(&elixir_sdl());
    assert!(
        theirs.len() > 100,
        "parsed only {} descriptions",
        theirs.len()
    );
    let mut problems = Vec::new();
    for (key, desc) in &theirs {
        match ours.get(key) {
            Some(d) if d == desc => {}
            Some(d) => problems.push(format!("{key}: ours {d:?}, Elixir {desc:?}")),
            None => problems.push(format!("{key}: missing, Elixir {desc:?}")),
        }
    }
    for (key, desc) in &ours {
        if !theirs.contains_key(key) {
            problems.push(format!("{key}: only ours, {desc:?}"));
        }
    }
    assert!(
        problems.is_empty(),
        "descriptions differ:\n  {}",
        problems.join("\n  ")
    );
}
