//! `gql:` / `libgql:` surfaces from an Absinthe-printed SDL file.
//!
//! Every field of every object, input and interface type is listed (including
//! type extensions). Root operation types are renamed to `Query`, `Mutation`
//! and `Subscription` using the `schema { ... }` block, so Absinthe's
//! `RootQueryType` becomes `gql:Query.<field>`. Enum values, union members and
//! arguments are not listed: only fields.

use std::collections::HashMap;

use anyhow::{Context, Result};
use async_graphql_parser::types::{
    FieldDefinition, InputValueDefinition, TypeKind, TypeSystemDefinition,
};
use async_graphql_parser::{Positioned, parse_schema};

use super::{Surface, SurfaceKind};

/// Extract the fields of the SDL at `path`; `kind` is `Gql` or `LibGql`.
pub fn extract(kind: SurfaceKind, path: &str, sdl: &str) -> Result<Vec<Surface>> {
    let prefix = match kind {
        SurfaceKind::Gql => "gql",
        SurfaceKind::LibGql => "libgql",
        other => anyhow::bail!("{other:?} is not a GraphQL surface kind"),
    };
    let doc = parse_schema(sdl).with_context(|| format!("parsing {path}"))?;

    let mut roots: HashMap<String, &'static str> = HashMap::new();
    for def in &doc.definitions {
        if let TypeSystemDefinition::Schema(schema) = def {
            let schema = &schema.node;
            for (name, label) in [
                (&schema.query, "Query"),
                (&schema.mutation, "Mutation"),
                (&schema.subscription, "Subscription"),
            ] {
                if let Some(name) = name {
                    roots.insert(name.node.to_string(), label);
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut push = |type_name: &str, field: &str, line: usize| {
        let shown = roots.get(type_name).copied().unwrap_or(type_name);
        out.push(Surface::new(
            kind,
            format!("{prefix}:{shown}.{field}"),
            path,
            line,
            type_name,
        ));
    };
    for def in &doc.definitions {
        let TypeSystemDefinition::Type(ty) = def else {
            continue;
        };
        let ty = &ty.node;
        let name = ty.name.node.as_str();
        match &ty.kind {
            TypeKind::Object(o) => o.fields.iter().for_each(|f| push_field(&mut push, name, f)),
            TypeKind::Interface(i) => i.fields.iter().for_each(|f| push_field(&mut push, name, f)),
            TypeKind::InputObject(i) => {
                i.fields.iter().for_each(|f| push_input(&mut push, name, f));
            }
            TypeKind::Scalar | TypeKind::Union(_) | TypeKind::Enum(_) => {}
        }
    }
    Ok(out)
}

fn push_field(
    push: &mut impl FnMut(&str, &str, usize),
    type_name: &str,
    f: &Positioned<FieldDefinition>,
) {
    push(type_name, f.node.name.node.as_str(), f.pos.line);
}

fn push_input(
    push: &mut impl FnMut(&str, &str, usize),
    type_name: &str,
    f: &Positioned<InputValueDefinition>,
) {
    push(type_name, f.node.name.node.as_str(), f.pos.line);
}
