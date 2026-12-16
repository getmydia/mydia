//! The SDL canonicalizer (tests copied with it from the old player server's
//! `server/crates/api/src/sdl.rs`), and `diff`/`definitions`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_graphql::sdl::{canonicalize, definitions, diff};

#[test]
fn ordering_differences_are_erased() {
    let a = r"
        type Movie { id: ID! title: String! }
        type Show { id: ID! }
    ";
    let b = r"
        type Show { id: ID! }
        type Movie { title: String! id: ID! }
    ";

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn descriptions_are_ignored() {
    let a = r"type Movie { id: ID! }";
    let b = r#""A movie" type Movie { "The id" id: ID! }"#;

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn a_missing_field_survives_canonicalization() {
    let a = r"type Movie { id: ID! title: String! }";
    let b = r"type Movie { id: ID! }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn a_changed_nullability_survives_canonicalization() {
    let a = r"type Movie { title: String! }";
    let b = r"type Movie { title: String }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn invalid_sdl_is_an_error() {
    assert!(canonicalize("type { }").is_err());
}

#[test]
fn builtin_directive_definitions_do_not_survive_canonicalization() {
    let with_builtins = r"
        directive @skip(if: Boolean!) on FIELD
        directive @include(if: Boolean!) on FIELD
        directive @specifiedBy(url: String!) on SCALAR
        type Movie { id: ID! }
    ";
    let without_builtins = r"type Movie { id: ID! }";

    assert_eq!(
        canonicalize(with_builtins).unwrap(),
        canonicalize(without_builtins).unwrap()
    );
}

#[test]
fn a_custom_directive_definition_still_survives_canonicalization() {
    let with_custom = r"
        directive @auth on FIELD_DEFINITION
        type Movie { id: ID! }
    ";
    let without_custom = r"type Movie { id: ID! }";

    assert_ne!(
        canonicalize(with_custom).unwrap(),
        canonicalize(without_custom).unwrap()
    );
}

#[test]
fn directive_definition_differences_survive_canonicalization() {
    let a = r"directive @auth on FIELD_DEFINITION";
    let b = r"directive @auth on OBJECT";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn directive_definition_ordering_is_erased() {
    let a = r#"
        directive @auth(user: String = "guest") repeatable on FIELD_DEFINITION | OBJECT
    "#;
    let b = r#"
        "Checks auth"
        directive @auth(user: String = "guest") repeatable on OBJECT | FIELD_DEFINITION
    "#;

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn attached_type_directives_survive_canonicalization() {
    let a = r"type Movie @deprecated { id: ID! }";
    let b = r"type Movie { id: ID! }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn attached_field_directives_survive_canonicalization() {
    let a = r"type Query { movie: Movie @deprecated }";
    let b = r"type Query { movie: Movie }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn attached_argument_directives_survive_canonicalization() {
    let a = r"type Query { movie(id: ID! @deprecated): Movie }";
    let b = r"type Query { movie(id: ID!): Movie }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn attached_enum_value_directives_survive_canonicalization() {
    let a = r"enum Role { ADMIN @deprecated USER }";
    let b = r"enum Role { ADMIN USER }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn attached_input_field_directives_survive_canonicalization() {
    let a = r"input Filter { term: String @deprecated }";
    let b = r"input Filter { term: String }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn field_argument_defaults_survive_canonicalization() {
    let a = r"type Query { movies(first: Int = 10): [Movie!]! }";
    let b = r"type Query { movies(first: Int = 20): [Movie!]! }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn input_field_defaults_survive_canonicalization() {
    let a = r"input Page { size: Int = 10 }";
    let b = r"input Page { size: Int = 20 }";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn default_value_ordering_is_erased() {
    let a = r"input Page { size: Int = 10 offset: Int = 0 }";
    let b = r"input Page { offset: Int = 0 size: Int = 10 }";

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn schema_block_differences_survive_canonicalization() {
    let a = r"
        schema { query: QueryA }
        type QueryA { ok: Boolean! }
    ";
    let b = r"
        schema { query: QueryB }
        type QueryB { ok: Boolean! }
    ";

    assert_ne!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn schema_block_ordering_is_erased() {
    let a = r"
        schema { query: Query mutation: Mutation subscription: Sub }
        type Query { ok: Boolean! }
        type Mutation { ok: Boolean! }
        type Sub { ok: Boolean! }
    ";
    let b = r"
        schema { subscription: Sub mutation: Mutation query: Query }
        type Sub { ok: Boolean! }
        type Mutation { ok: Boolean! }
        type Query { ok: Boolean! }
    ";

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn nested_object_value_field_ordering_is_erased() {
    let a = r"
        input Page { filter: FilterInput = { a: 1, b: 2 } }
        input FilterInput { x: Int }
    ";
    let b = r"
        input Page { filter: FilterInput = { b: 2, a: 1 } }
        input FilterInput { x: Int }
    ";

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn nested_object_value_in_directive_args_ordering_is_erased() {
    let a = r"
        directive @config(value: ConfigInput!) on FIELD_DEFINITION
        input ConfigInput { a: Int b: Int }
        type Query { f: Int @config(value: { a: 1, b: 2 }) }
    ";
    let b = r"
        directive @config(value: ConfigInput!) on FIELD_DEFINITION
        input ConfigInput { a: Int b: Int }
        type Query { f: Int @config(value: { b: 2, a: 1 }) }
    ";

    assert_eq!(canonicalize(a).unwrap(), canonicalize(b).unwrap());
}

#[test]
fn diff_names_fields_and_types_on_each_side() {
    let ours = canonicalize(
        r"
        schema { query: RootQueryType }
        type RootQueryType { movies(first: Int = 20): [Movie] hello: String }
        type Movie { id: ID! title: String }
        scalar Date
    ",
    )
    .unwrap();
    let theirs = canonicalize(
        r"
        schema { query: RootQueryType }
        type RootQueryType { movies(first: Int = 20): [Movie] }
        type Movie { id: ID! title: String! }
        enum Role { ADMIN }
    ",
    )
    .unwrap();

    let (only_ours, only_theirs) = diff(&ours, &theirs);
    assert_eq!(
        only_ours,
        vec![
            "Movie.title():String",
            "RootQueryType.hello():String",
            "scalar Date",
        ]
    );
    assert_eq!(
        only_theirs,
        vec!["Movie.title():String!", "enum Role {ADMIN}"]
    );
    assert_eq!(diff(&ours, &ours), (vec![], vec![]));
}

#[test]
fn definitions_returns_types_and_root_fields() {
    let canon = canonicalize(
        r#"
        schema { query: RootQueryType mutation: RootMutationType }
        type RootQueryType {
          movies(first: Int = 20, after: String, filter: F = {a: "x,y", b: [1, 2]}): [Movie]
          movie(id: ID!): Movie
        }
        type RootMutationType { login(input: LoginInput!): String }
        type Movie @key(fields: {a: 1, b: 2}) { id: ID! title: String }
        input F { a: String b: [Int] }
        input LoginInput { username: String! }
    "#,
    )
    .unwrap();

    assert_eq!(
        definitions(&canon, &["movies", "Movie", "login", "nope"]),
        vec![
            r#"RootQueryType.movies(after:String,filter:F={a: "x,y", b: [1, 2]},first:Int=20):[Movie]"#,
            "type Movie @key(fields:{a: 1, b: 2}) implements [] {id():ID!,title():String}",
            "RootMutationType.login(input:LoginInput!):String",
        ]
    );
}
