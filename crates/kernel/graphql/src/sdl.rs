//! Canonicalizes GraphQL SDL so two generators can be compared.
//!
//! Absinthe and async-graphql order definitions differently and wrap
//! descriptions differently. Comparing raw text would fail permanently on
//! cosmetic grounds, so both sides are reduced to a sorted, description-free
//! rendering before comparison.
//!
//! Copied from the old player server (`server/crates/api/src/sdl.rs`), plus
//! [`diff`] and [`definitions`] for the per-slice SDL gates.

use async_graphql::Value;
use async_graphql_parser::Positioned;
use async_graphql_parser::types::{
    ConstDirective, DirectiveDefinition, DirectiveLocation, FieldDefinition, InputValueDefinition,
    SchemaDefinition, ServiceDocument, TypeDefinition, TypeKind, TypeSystemDefinition,
};

/// Directives every conformant GraphQL implementation carries implicitly.
/// async-graphql always writes `@skip`/`@include` into its SDL export and
/// writes `@specifiedBy` whenever a scalar sets a spec URL (the chrono
/// `DateTime` scalar does); Absinthe's printer omits all of these. Neither
/// omission nor inclusion says anything about *this application's* schema,
/// so both sides are compared as if these definitions were absent.
const BUILTIN_DIRECTIVES: &[&str] = &["skip", "include", "deprecated", "specifiedBy", "oneOf"];

/// Reduces SDL to a canonical string: definitions and their members sorted by
/// name, descriptions removed, whitespace normalized.
pub fn canonicalize(sdl: &str) -> Result<String, String> {
    let doc: ServiceDocument =
        async_graphql_parser::parse_schema(sdl).map_err(|e| format!("could not parse SDL: {e}"))?;

    let mut rendered: Vec<String> = Vec::new();

    for definition in &doc.definitions {
        match definition {
            TypeSystemDefinition::Type(ty) => {
                rendered.push(render_type(&ty.node));
            }
            TypeSystemDefinition::Directive(d) => {
                if BUILTIN_DIRECTIVES.contains(&d.node.name.node.as_str()) {
                    continue;
                }
                rendered.push(render_directive_definition(&d.node));
            }
            TypeSystemDefinition::Schema(schema) => {
                rendered.push(render_schema(&schema.node));
            }
        }
    }

    rendered.sort();
    Ok(rendered.join("\n"))
}

fn render_schema(schema: &SchemaDefinition) -> String {
    let mut roots: Vec<String> = Vec::new();

    if let Some(query) = &schema.query {
        roots.push(format!("query:{}", query.node));
    }
    if let Some(mutation) = &schema.mutation {
        roots.push(format!("mutation:{}", mutation.node));
    }
    if let Some(subscription) = &schema.subscription {
        roots.push(format!("subscription:{}", subscription.node));
    }

    format!(
        "schema{} {{ {} }}",
        render_directives(&schema.directives),
        roots.join(" ")
    )
}

fn render_directive_definition(def: &DirectiveDefinition) -> String {
    let args = render_input_values(def.arguments.iter().map(|a| &a.node));
    let mut locations: Vec<String> = def
        .locations
        .iter()
        .map(|l| render_directive_location(l.node).to_string())
        .collect();
    locations.sort();

    let repeatable = if def.is_repeatable { " repeatable" } else { "" };

    format!(
        "directive @{}({}){} on {}",
        def.name.node,
        args,
        repeatable,
        locations.join("|")
    )
}

fn render_directive_location(loc: DirectiveLocation) -> &'static str {
    match loc {
        DirectiveLocation::Query => "QUERY",
        DirectiveLocation::Mutation => "MUTATION",
        DirectiveLocation::Subscription => "SUBSCRIPTION",
        DirectiveLocation::Field => "FIELD",
        DirectiveLocation::FragmentDefinition => "FRAGMENT_DEFINITION",
        DirectiveLocation::FragmentSpread => "FRAGMENT_SPREAD",
        DirectiveLocation::InlineFragment => "INLINE_FRAGMENT",
        DirectiveLocation::Schema => "SCHEMA",
        DirectiveLocation::Scalar => "SCALAR",
        DirectiveLocation::Object => "OBJECT",
        DirectiveLocation::FieldDefinition => "FIELD_DEFINITION",
        DirectiveLocation::ArgumentDefinition => "ARGUMENT_DEFINITION",
        DirectiveLocation::Interface => "INTERFACE",
        DirectiveLocation::Union => "UNION",
        DirectiveLocation::Enum => "ENUM",
        DirectiveLocation::EnumValue => "ENUM_VALUE",
        DirectiveLocation::InputObject => "INPUT_OBJECT",
        DirectiveLocation::InputFieldDefinition => "INPUT_FIELD_DEFINITION",
        DirectiveLocation::VariableDefinition => "VARIABLE_DEFINITION",
    }
}

fn render_type(def: &TypeDefinition) -> String {
    let name = def.name.node.as_str();
    let directives = render_directives(&def.directives);

    match &def.kind {
        TypeKind::Scalar => format!("scalar {name}{directives}"),
        TypeKind::Object(obj) => {
            let mut interfaces: Vec<String> =
                obj.implements.iter().map(|i| i.node.to_string()).collect();
            interfaces.sort();

            let fields = render_field_definitions(obj.fields.iter().map(|f| &f.node));

            format!(
                "type {name}{directives} implements [{}] {{{fields}}}",
                interfaces.join(",")
            )
        }
        TypeKind::Interface(iface) => {
            let fields = render_field_definitions(iface.fields.iter().map(|f| &f.node));
            format!("interface {name}{directives} {{{fields}}}")
        }
        TypeKind::Union(u) => {
            let mut members: Vec<String> = u.members.iter().map(|m| m.node.to_string()).collect();
            members.sort();
            format!("union {name}{directives} = {}", members.join("|"))
        }
        TypeKind::Enum(e) => {
            let mut values: Vec<String> = e
                .values
                .iter()
                .map(|v| {
                    format!(
                        "{}{}",
                        v.node.value.node,
                        render_directives(&v.node.directives)
                    )
                })
                .collect();
            values.sort();
            format!("enum {name}{directives} {{{}}}", values.join(","))
        }
        TypeKind::InputObject(input) => {
            let fields = render_input_values(input.fields.iter().map(|f| &f.node));
            format!("input {name}{directives} {{{fields}}}")
        }
    }
}

fn render_field_definitions<'a, I>(fields: I) -> String
where
    I: Iterator<Item = &'a FieldDefinition>,
{
    let mut rendered: Vec<String> = fields
        .map(|field| {
            let args = render_input_values(field.arguments.iter().map(|a| &a.node));
            format!(
                "{}({}):{}{}",
                field.name.node,
                args,
                field.ty.node,
                render_directives(&field.directives)
            )
        })
        .collect();

    rendered.sort();
    rendered.join(",")
}

fn render_input_values<'a, I>(values: I) -> String
where
    I: Iterator<Item = &'a InputValueDefinition>,
{
    let mut rendered: Vec<String> = values.map(render_input_value).collect();
    rendered.sort();
    rendered.join(",")
}

fn render_input_value(value: &InputValueDefinition) -> String {
    let default = value
        .default_value
        .as_ref()
        .map(|d| format!("={}", render_value(&d.node)))
        .unwrap_or_default();

    format!(
        "{}:{}{default}{}",
        value.name.node,
        value.ty.node,
        render_directives(&value.directives)
    )
}

fn render_directives(directives: &[Positioned<ConstDirective>]) -> String {
    if directives.is_empty() {
        return String::new();
    }

    let mut rendered: Vec<String> = directives
        .iter()
        .map(|d| render_directive(&d.node))
        .collect();
    rendered.sort();
    rendered.join("")
}

fn render_directive(directive: &ConstDirective) -> String {
    if directive.arguments.is_empty() {
        return format!(" @{}", directive.name.node);
    }

    let mut args: Vec<String> = directive
        .arguments
        .iter()
        .map(|(name, value)| format!("{}:{}", name.node, render_value(&value.node)))
        .collect();
    args.sort();

    format!(" @{}({})", directive.name.node, args.join(","))
}

fn render_value(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut fields: Vec<(String, String)> = map
                .iter()
                .map(|(name, value)| (name.to_string(), render_value(value)))
                .collect();
            fields.sort_by(|(a, _), (b, _)| a.cmp(b));
            let body: Vec<String> = fields.iter().map(|(n, v)| format!("{n}: {v}")).collect();
            format!("{{{}}}", body.join(", "))
        }
        Value::List(items) => {
            let body: Vec<String> = items.iter().map(render_value).collect();
            format!("[{}]", body.join(", "))
        }
        _ => value.to_string(),
    }
}

/// The entries two canonical schemas differ by: `(only in ours, only in
/// theirs)`, each sorted. An object, interface or input type is split into
/// its header (`type Movie implements [Node]`) and one `Type.field` entry per
/// field, so a missing field shows as itself rather than as its whole type.
pub fn diff(ours: &str, theirs: &str) -> (Vec<String>, Vec<String>) {
    let ours = entries(ours);
    let theirs = entries(theirs);
    let only = |a: &std::collections::BTreeSet<String>, b: &std::collections::BTreeSet<String>| {
        a.difference(b).cloned().collect::<Vec<_>>()
    };
    (only(&ours, &theirs), only(&theirs, &ours))
}

/// The canonical lines for `names` (in that order): a type's whole line, or
/// for a root field, `RootQueryType.field(args):Type` (as many as the roots
/// that have it). A name that matches nothing gives no line, so comparing
/// both sides also catches a definition one of them lacks.
pub fn definitions(canon: &str, names: &[&str]) -> Vec<String> {
    let roots = root_types(canon);
    let mut out = Vec::new();
    for name in names {
        if let Some(line) = canon.lines().find(|l| type_name(l) == Some(name)) {
            out.push(line.to_owned());
            continue;
        }
        for line in canon.lines() {
            let Some(ty) = type_name(line).filter(|t| roots.iter().any(|r| r == t)) else {
                continue;
            };
            let Some((_, fields)) = split_fields(line) else {
                continue;
            };
            out.extend(
                fields
                    .into_iter()
                    .filter(|f| f.split('(').next() == Some(*name))
                    .map(|f| format!("{ty}.{f}")),
            );
        }
    }
    out
}

fn entries(canon: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for line in canon.lines() {
        match (type_name(line), split_fields(line)) {
            (Some(ty), Some((header, fields))) => {
                out.insert(header.trim_end().to_owned());
                out.extend(fields.into_iter().map(|f| format!("{ty}.{f}")));
            }
            _ => {
                out.insert(line.to_owned());
            }
        }
    }
    out
}

/// The roots named in the `schema { ... }` line, else the default names.
fn root_types(canon: &str) -> Vec<String> {
    let from_schema: Vec<String> = canon
        .lines()
        .filter(|l| l.starts_with("schema"))
        .flat_map(|l| l.split_whitespace())
        .filter_map(|t| t.split_once(':').map(|(_, ty)| ty.to_owned()))
        .collect();
    if from_schema.is_empty() {
        vec![
            "Query".to_owned(),
            "Mutation".to_owned(),
            "Subscription".to_owned(),
        ]
    } else {
        from_schema
    }
}

/// The name a canonical line defines (`type Movie ...` → `Movie`).
fn type_name(line: &str) -> Option<&str> {
    let mut tokens = line.split_whitespace();
    let kind = tokens.next()?;
    if !matches!(
        kind,
        "type" | "interface" | "input" | "enum" | "union" | "scalar"
    ) {
        return None;
    }
    tokens.next()?.split('@').next()
}

/// For an object, interface or input line: the header before the field
/// block and each field, split at top-level commas (arguments, defaults and
/// directive arguments nest in brackets and strings).
fn split_fields(line: &str) -> Option<(&str, Vec<String>)> {
    if !matches!(
        line.split_whitespace().next(),
        Some("type" | "interface" | "input")
    ) {
        return None;
    }
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut block = None;
    let mut fields = Vec::new();
    let mut start = 0;
    for (i, c) in line.char_indices() {
        if in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' if depth == 0 => {
                block = Some(i);
                start = i + 1;
                depth += 1;
            }
            '(' | '[' | '{' => depth += 1,
            '}' if depth == 1 && block.is_some() => {
                fields.push(line[start..i].to_owned());
                depth -= 1;
            }
            ',' if depth == 1 && block.is_some() => {
                fields.push(line[start..i].to_owned());
                start = i + 1;
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let block = block?;
    fields.retain(|f| !f.is_empty());
    Some((&line[..block], fields))
}
