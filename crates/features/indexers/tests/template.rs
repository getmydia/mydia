//! Cardigann template engine tests, ported from Elixir's
//! `test/mydia/indexers/cardigann_template_test.exs` and
//! `test/mydia/indexers/cardigann/template_functions_test.exs`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::float_cmp,
    clippy::unreadable_literal,
    clippy::field_reassign_with_default,
    clippy::assigning_clones,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use mydia_indexers::cardigann;
use mydia_indexers::cardigann::template::{
    TemplateContext, render, render_encoded, render_encoded_with_charset, try_render_encoded,
    try_render_encoded_with_charset,
};
use serde_json::json;

fn extra(pairs: &[(&str, serde_json::Value)]) -> TemplateContext {
    let mut ctx = TemplateContext::default();
    for (key, value) in pairs {
        ctx.extra.insert((*key).to_owned(), value.clone());
    }
    ctx
}

fn keywords(value: &str) -> TemplateContext {
    let mut ctx = TemplateContext::default();
    ctx.keywords = value.to_owned();
    ctx
}

#[test]
fn renders_keywords_config_query_and_functions() {
    assert_eq!(
        render_encoded("{{ .Keywords }}", &keywords("Ubuntu 22.04")),
        "Ubuntu%2022.04"
    );

    let mut config = TemplateContext::default();
    config.keywords = "test".to_owned();
    config.config.insert("sort".to_owned(), json!("seeders"));
    config.config.insert("type".to_owned(), json!("movie"));
    assert_eq!(
        render_encoded("/search/{{ .Config.sort }}/", &config),
        "/search/seeders/"
    );

    assert_eq!(
        render_encoded(
            "{{ if or .Keywords .Config.apikey }}search{{ else }}latest{{ end }}",
            &TemplateContext::default()
        ),
        "latest"
    );
    assert_eq!(
        render_encoded(
            "{{ if or .Keywords .Config.apikey }}search{{ else }}latest{{ end }}",
            &keywords("test")
        ),
        "search"
    );

    let mut query = TemplateContext::default();
    query.keywords = "Dune".to_owned();
    query.query.insert("season".to_owned(), "1".to_owned());
    query.query.insert("episode".to_owned(), "2".to_owned());
    assert_eq!(
        render_encoded("/{{ .Keywords }}/S{{ .Query.Season }}", &query),
        "/Dune/S1"
    );

    assert_eq!(
        render_encoded(
            r#"{{ re_replace .Keywords " " "-" }}"#,
            &keywords("test query")
        ),
        "test-query"
    );

    let mut categories = TemplateContext::default();
    categories.categories = vec![2000, 2010, 2020];
    assert_eq!(
        render_encoded(r#"{{ join .Categories "," }}"#, &categories),
        "2000%2C2010%2C2020"
    );

    let mut album = TemplateContext::default();
    album.query.insert("album".to_owned(), String::new());
    album.query.insert("artist".to_owned(), String::new());
    assert_eq!(
        render_encoded(
            "{{ if or .Query.Album .Query.Artist }}music{{ else }}other{{ end }}",
            &album
        ),
        "other"
    );

    let mut settings = TemplateContext::default();
    settings.keywords = "test".to_owned();
    settings.settings.insert("sort".to_owned(), json!("added"));
    assert_eq!(render_encoded("{{ .Config.sort }}", &settings), "added");

    assert_eq!(
        render_encoded("/search/{{ .Keywords }}/", &keywords("Dune: Part Two 2024")),
        "/search/Dune%3A%20Part%20Two%202024/"
    );
    assert_eq!(
        render_encoded("/search/{{ .Keywords }}/", &keywords("Amélie")),
        "/search/Am%C3%A9lie/"
    );
    assert_eq!(
        render_encoded("/search/{{ .Keywords }}/", &keywords("你好")),
        "/search/%E4%BD%A0%E5%A5%BD/"
    );
    assert_eq!(
        render("{{ .Keywords }}", &keywords("Dune: Part Two 2024")),
        "Dune: Part Two 2024"
    );
}

#[test]
fn transcodes_template_values_in_the_definition_encoding() {
    let cyrillic = keywords("Привет");
    assert_eq!(
        render_encoded_with_charset("{{ .Keywords }}", &cyrillic, "windows-1251"),
        "%CF%F0%E8%E2%E5%F2"
    );
    assert_eq!(
        try_render_encoded_with_charset("{{ .Keywords }}", &cyrillic, "windows-1251").as_deref(),
        Some("%CF%F0%E8%E2%E5%F2")
    );
    assert_eq!(
        render_encoded_with_charset("{{ .Keywords }}", &keywords("Łódź"), "ISO-8859-2"),
        "%A3%F3d%BC"
    );
    assert_eq!(
        render_encoded_with_charset("{{ .Keywords }}", &cyrillic, "UTF-8"),
        "%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82"
    );
    assert_eq!(
        render_encoded_with_charset("{{ .Keywords }}", &cyrillic, "x-klingon"),
        "%D0%9F%D1%80%D0%B8%D0%B2%D0%B5%D1%82"
    );
    assert_eq!(
        cardigann::charset::decode(&[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2], "windows-1251"),
        "Привет"
    );
    assert_eq!(
        cardigann::charset::encode("Привет", "windows-1251"),
        vec![0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2]
    );
    assert_eq!(
        cardigann::charset::encode("日本", "windows-1251"),
        "日本".as_bytes()
    );
}

#[test]
fn edge_cases() {
    assert_eq!(render_encoded("", &keywords("test")), "");
    assert_eq!(
        render_encoded("just plain text", &TemplateContext::default()),
        "just plain text"
    );
    assert_eq!(
        render_encoded("   \n\t  ", &TemplateContext::default()),
        "   \n\t  "
    );
    assert_eq!(
        render_encoded("{{ .Keywords }}", &TemplateContext::default()),
        ""
    );
    assert_eq!(render_encoded("{{ .Keywords }}", &keywords("")), "");
    assert_eq!(
        render_encoded("{{ .Missing }}", &TemplateContext::default()),
        ""
    );

    let nested = extra(&[
        ("a", json!(true)),
        ("b", json!(true)),
        ("c", json!(false)),
        ("d", json!("value")),
    ]);
    assert_eq!(
        render_encoded(
            "{{ if .a }}outer:{{ if .b }}middle:{{ if .c }}inner_c{{ else }}inner_else{{ end }}{{ end }}{{ end }}",
            &nested
        ),
        "outer:middle:inner_else"
    );

    let consecutive = extra(&[("a", json!("foo")), ("b", json!("bar"))]);
    assert_eq!(render("{{ .a }}{{ .b }}", &consecutive), "foobar");
    assert_eq!(render("{{ if .Keywords }}text{{ end }}", &keywords("")), "");
    assert_eq!(
        render("{{/* comment */}}{{ .Keywords }}", &keywords("test")),
        "test"
    );
    assert_eq!(
        render_encoded(
            r#"{{ re_replace .value "t" "\n" }}"#,
            &extra(&[("value", json!("test"))])
        ),
        "%0Aes%0A"
    );
    assert!(try_render_encoded("{{ .Keywords", &TemplateContext::default()).is_none());
    assert_eq!(
        render_encoded(
            "{{ if .True }}yes{{ else }}no{{ end }}",
            &TemplateContext::default()
        ),
        "yes"
    );
    assert_eq!(
        render_encoded(
            "{{ if .False }}yes{{ else }}no{{ end }}",
            &TemplateContext::default()
        ),
        "no"
    );
    assert_eq!(
        render_encoded("{{ .Today.Year }}", &TemplateContext::default()),
        chrono::Utc::now().format("%Y").to_string()
    );
    assert_eq!(
        render("a{{ .Config.k -}} b", &{
            let mut ctx = TemplateContext::default();
            ctx.config.insert("k".to_owned(), json!(""));
            ctx
        }),
        "a b"
    );
}

#[test]
fn functions_match_elixir() {
    // len
    assert_eq!(
        render_encoded(
            "{{ len .items }}",
            &extra(&[("items", json!([1, 2, 3, 4, 5]))])
        ),
        "5"
    );
    assert_eq!(
        render_encoded("{{ len .items }}", &extra(&[("items", json!([]))])),
        "0"
    );
    assert_eq!(
        render_encoded("{{ len .text }}", &extra(&[("text", json!("hello"))])),
        "5"
    );
    assert_eq!(
        render_encoded(
            "{{ len .data }}",
            &extra(&[("data", json!({"a": 1, "b": 2}))])
        ),
        "2"
    );
    assert_eq!(
        render_encoded("{{ len .items }}", &extra(&[("items", json!(null))])),
        "0"
    );

    // index
    let items = extra(&[("items", json!(["first", "second", "third"]))]);
    assert_eq!(render("{{ index .items 1 }}", &items), "second");
    assert_eq!(
        render(
            "{{ index .items 0 }}",
            &extra(&[("items", json!(["only"]))])
        ),
        "only"
    );
    assert_eq!(
        render(
            r#"{{ index .data "name" }}"#,
            &extra(&[("data", json!({"name": "value"}))])
        ),
        "value"
    );
    assert_eq!(
        render_encoded("{{ index .items 99 }}", &extra(&[("items", json!([1]))])),
        ""
    );

    // print
    assert_eq!(
        render("{{ print .value }}", &extra(&[("value", json!("hello"))])),
        "hello"
    );
    assert_eq!(
        render(
            "{{ print .a .b }}",
            &extra(&[("a", json!("hello")), ("b", json!("world"))])
        ),
        "hello world"
    );
    assert_eq!(
        render_encoded("{{ print .num }}", &extra(&[("num", json!(42))])),
        "42"
    );

    // printf
    assert_eq!(
        render(
            r#"{{ printf "hello %s" .name }}"#,
            &extra(&[("name", json!("world"))])
        ),
        "hello world"
    );
    assert_eq!(
        render_encoded(
            r#"{{ printf "value: %d" .num }}"#,
            &extra(&[("num", json!(42))])
        ),
        "value%3A%2042"
    );
    assert_eq!(
        render(
            r#"{{ printf "%s has %d items" .name .count }}"#,
            &extra(&[("name", json!("test")), ("count", json!(3))])
        ),
        "test has 3 items"
    );

    // println
    assert_eq!(
        render("{{ println .value }}", &extra(&[("value", json!("hello"))])),
        "hello\n"
    );
    assert_eq!(
        render(
            "{{ println .a .b }}",
            &extra(&[("a", json!("hello")), ("b", json!("world"))])
        ),
        "hello world\n"
    );

    // slice
    assert_eq!(
        render(r#"{{ slice "abcdef" 1 3 }}"#, &TemplateContext::default()),
        "bc"
    );
    assert_eq!(
        render(
            r#"{{ slice "abcdef" "2" "4" }}"#,
            &TemplateContext::default()
        ),
        "cd"
    );
    assert_eq!(
        render(r#"{{ slice "abcdef" "2" }}"#, &TemplateContext::default()),
        "cdef"
    );
    assert_eq!(
        render(r#"{{ slice "abcdef" "x" 3 }}"#, &TemplateContext::default()),
        ""
    );
    assert_eq!(
        render(r#"{{ slice "abcdef" 1 "y" }}"#, &TemplateContext::default()),
        ""
    );
    assert_eq!(
        render(r#"{{ slice "abcdef" "" }}"#, &TemplateContext::default()),
        ""
    );
    assert_eq!(
        render(r#"{{ slice "abcdef" "1x" }}"#, &TemplateContext::default()),
        ""
    );
}

#[test]
fn comparisons_and_logical_functions() {
    let eq = extra(&[("a", json!("test")), ("b", json!("test"))]);
    assert_eq!(
        render_encoded("{{ if eq .a .b }}yes{{ else }}no{{ end }}", &eq),
        "yes"
    );
    let ne = extra(&[("a", json!("test")), ("b", json!("other"))]);
    assert_eq!(
        render_encoded("{{ if eq .a .b }}yes{{ else }}no{{ end }}", &ne),
        "no"
    );
    assert_eq!(
        render_encoded("{{ if ne .a .b }}yes{{ else }}no{{ end }}", &ne),
        "yes"
    );
    for (name, a, b) in [("lt", 1, 2), ("le", 2, 2), ("gt", 5, 2), ("ge", 5, 5)] {
        assert_eq!(
            render_encoded(
                &format!("{{{{ if {name} .a .b }}}}yes{{{{ else }}}}no{{{{ end }}}}"),
                &extra(&[("a", json!(a)), ("b", json!(b))])
            ),
            "yes"
        );
    }

    assert_eq!(
        render(
            "{{ and .a .b }}",
            &extra(&[("a", json!("first")), ("b", json!("second"))])
        ),
        "second"
    );
    assert_eq!(
        render_encoded(
            "{{ and .a .b }}",
            &extra(&[("a", json!("first")), ("b", json!(null))])
        ),
        "false"
    );
    assert_eq!(
        render_encoded(
            "{{ if not .flag }}yes{{ else }}no{{ end }}",
            &extra(&[("flag", json!(true))])
        ),
        "no"
    );
    assert_eq!(
        render_encoded(
            "{{ if not .flag }}yes{{ else }}no{{ end }}",
            &extra(&[("flag", json!(false))])
        ),
        "yes"
    );
    assert_eq!(
        render(
            "{{ or .a .b .c }}",
            &extra(&[
                ("a", json!(null)),
                ("b", json!("second")),
                ("c", json!("third"))
            ])
        ),
        "second"
    );
}

#[test]
fn pipelines() {
    assert_eq!(
        render_encoded(
            r#"{{ .Keywords | re_replace " " "-" }}"#,
            &keywords("hello world")
        ),
        "hello-world"
    );
    assert_eq!(
        render_encoded(
            r#"{{ .Keywords | re_replace " " "-" | re_replace "o" "0" }}"#,
            &keywords("hello world")
        ),
        "hell0-w0rld"
    );
    let mut categories = TemplateContext::default();
    categories.categories = vec![1, 2, 3];
    assert_eq!(
        render_encoded(r#"{{ .categories | join "+" }}"#, &categories),
        "1%2B2%2B3"
    );
    assert_eq!(
        render_encoded(
            r#"{{ .value | re_replace " " "_" | re_replace "_" "-" }}"#,
            &extra(&[("value", json!("a b c"))])
        ),
        "a-b-c"
    );
}

#[test]
fn range_loops() {
    assert_eq!(
        render(
            "{{ range .items }}[{{ . }}]{{ end }}",
            &extra(&[("items", json!(["a", "b", "c"]))])
        ),
        "[a][b][c]"
    );
    assert_eq!(
        render_encoded(
            "{{ range .nums }}{{ . }},{{ end }}",
            &extra(&[("nums", json!([1, 2, 3]))])
        ),
        "1,2,3,"
    );
    assert_eq!(
        render_encoded(
            "{{ range .items }}item{{ else }}no items{{ end }}",
            &extra(&[("items", json!([]))])
        ),
        "no items"
    );
    assert_eq!(
        render_encoded(
            "{{ range .items }}item{{ else }}none{{ end }}",
            &extra(&[("items", json!(null))])
        ),
        "none"
    );
    assert_eq!(
        render(
            "{{ range .items }}{{ .name }};{{ end }}",
            &extra(&[("items", json!([{"name": "first"}, {"name": "second"}]))])
        ),
        "first;second;"
    );
    let mut categories = TemplateContext::default();
    categories.categories = vec![2000, 2010, 2020];
    assert_eq!(
        render_encoded("{{ range .categories }}&cat={{ . }}{{ end }}", &categories),
        "&cat=2000&cat=2010&cat=2020"
    );

    // `range` with Go's index and element declarations, and `$` for the root.
    assert_eq!(
        render(
            "{{ range $i, $v := .items }}{{ $i }}={{ $v }};{{ end }}",
            &extra(&[("items", json!(["a", "b"]))])
        ),
        "0=a;1=b;"
    );
    let mut root = keywords("bodies");
    root.categories = vec![2000];
    assert_eq!(
        render(
            "{{ range .Categories }}{{ $.Keywords }}:{{ . }};{{ end }}",
            &root
        ),
        "bodies:2000;"
    );
}

#[test]
fn with_blocks() {
    assert_eq!(
        render(
            "{{ with .user }}{{ .name }}{{ end }}",
            &extra(&[("user", json!({"name": "Alice"}))])
        ),
        "Alice"
    );
    assert_eq!(
        render_encoded(
            "{{ with .user }}{{ .name }}{{ else }}anonymous{{ end }}",
            &extra(&[("user", json!(null))])
        ),
        "anonymous"
    );
    assert_eq!(
        render_encoded(
            "{{ with .value }}has value{{ else }}empty{{ end }}",
            &extra(&[("value", json!(""))])
        ),
        "empty"
    );
    let mut config = TemplateContext::default();
    config.config.insert("sort".to_owned(), json!("seeders"));
    config.config.insert("limit".to_owned(), json!(100));
    assert_eq!(
        render(
            "{{ with .config }}sort={{ .sort }}&limit={{ .limit }}{{ end }}",
            &config
        ),
        "sort=seeders&limit=100"
    );
    assert_eq!(
        render(
            "{{ with .outer }}{{ with .inner }}{{ .value }}{{ end }}{{ end }}",
            &extra(&[("outer", json!({"inner": {"value": "deep"}}))])
        ),
        "deep"
    );
}

#[test]
fn query_variables() {
    let mut id = TemplateContext::default();
    id.query
        .insert("imdb_id".to_owned(), "tt1234567".to_owned());
    assert_eq!(render_encoded("{{ .Query.IMDB }}", &id), "tt1234567");
    assert_eq!(render_encoded("{{ .Query.IMDBIDShort }}", &id), "1234567");

    let mut ctx = TemplateContext::default();
    ctx.query.insert("tmdb_id".to_owned(), "12345".to_owned());
    ctx.query.insert("tvdb_id".to_owned(), "67890".to_owned());
    ctx.query
        .insert("series".to_owned(), "Test Series".to_owned());
    ctx.query.insert("season".to_owned(), "1".to_owned());
    ctx.query.insert("episode".to_owned(), "5".to_owned());
    ctx.query.insert("year".to_owned(), "2024".to_owned());
    ctx.query
        .insert("album".to_owned(), "Album Name".to_owned());
    ctx.query
        .insert("artist".to_owned(), "Artist Name".to_owned());
    ctx.query.insert("genre".to_owned(), "Rock".to_owned());
    assert_eq!(render_encoded("{{ .Query.TMDB }}", &ctx), "12345");
    assert_eq!(render_encoded("{{ .Query.TVDB }}", &ctx), "67890");
    assert_eq!(render("{{ .Query.Series }}", &ctx), "Test Series");
    assert_eq!(render_encoded("{{ .Query.Season }}", &ctx), "1");
    assert_eq!(render_encoded("{{ .Query.Ep }}", &ctx), "5");
    assert_eq!(render_encoded("{{ .Query.Episode }}", &ctx), "5");
    assert_eq!(render_encoded("{{ .Query.Year }}", &ctx), "2024");
}

#[test]
fn parenthesized_sub_expressions() {
    assert_eq!(
        render(
            "{{ or (.a) (.b) }}",
            &extra(&[("a", json!(null)), ("b", json!("second"))])
        ),
        "second"
    );
    assert_eq!(render("{{ (.Keywords) }}", &keywords("test")), "test");
    let mut ctx = TemplateContext::default();
    ctx.keywords = "ubuntu".to_owned();
    ctx.config.insert("disablesort".to_owned(), json!("false"));
    assert_eq!(
        render_encoded(
            r#"{{ if and (.Keywords) (eq .Config.disablesort "false") }}search{{ else }}latest{{ end }}"#,
            &ctx
        ),
        "search"
    );
    ctx.keywords = String::new();
    assert_eq!(
        render_encoded(
            r#"{{ if and (.Keywords) (eq .Config.disablesort "false") }}search{{ else }}latest{{ end }}"#,
            &ctx
        ),
        "latest"
    );
    let ab = extra(&[("a", json!("1")), ("b", json!("2"))]);
    assert_eq!(
        render_encoded(
            r#"{{ if and (eq .a "1") (ne .b "1") }}yes{{ else }}no{{ end }}"#,
            &ab
        ),
        "yes"
    );
    let same = extra(&[("a", json!("1")), ("b", json!("1"))]);
    assert_eq!(
        render_encoded(
            r#"{{ if and (eq .a "1") (ne .b "1") }}yes{{ else }}no{{ end }}"#,
            &same
        ),
        "no"
    );
    let mut mixed = TemplateContext::default();
    mixed.keywords = "test".to_owned();
    mixed.config.insert("x".to_owned(), json!("1"));
    assert_eq!(
        render_encoded(
            r#"{{ if and .Keywords (eq .Config.x "1") }}yes{{ else }}no{{ end }}"#,
            &mixed
        ),
        "yes"
    );
    let mut result = TemplateContext::default();
    result.result.insert("x".to_owned(), "1".to_owned());
    result.result.insert("y".to_owned(), "NO".to_owned());
    result.result.insert("a".to_owned(), "NULL".to_owned());
    result.result.insert("b".to_owned(), "NULL".to_owned());
    assert_eq!(
        render_encoded(
            r#"{{ if and (and (eq .Result.x "1") (ne .Result.y "YES")) (and (eq .Result.a "NULL") (eq .Result.b "NULL")) }}match{{ else }}no{{ end }}"#,
            &result
        ),
        "match"
    );
    result.result.insert("y".to_owned(), "YES".to_owned());
    assert_eq!(
        render_encoded(
            r#"{{ if and (and (eq .Result.x "1") (ne .Result.y "YES")) (and (eq .Result.a "NULL") (eq .Result.b "NULL")) }}match{{ else }}no{{ end }}"#,
            &result
        ),
        "no"
    );
    let mut fallback = TemplateContext::default();
    fallback
        .result
        .insert("title_default".to_owned(), "Fallback Title".to_owned());
    assert_eq!(
        render(
            "{{ or (.Result.title_phase1) (.Result.title_default) }}",
            &fallback
        ),
        "Fallback Title"
    );
    fallback
        .result
        .insert("title_phase1".to_owned(), "Primary Title".to_owned());
    assert_eq!(
        render(
            "{{ or (.Result.title_phase1) (.Result.title_default) }}",
            &fallback
        ),
        "Primary Title"
    );
    let mut title = TemplateContext::default();
    title
        .result
        .insert("title".to_owned(), "hello world".to_owned());
    assert_eq!(
        render_encoded(r#"{{ (.Result.title) | re_replace " " "-" }}"#, &title),
        "hello-world"
    );
}

fn url_context(keywords: &str, categories: Vec<i32>) -> TemplateContext {
    let mut ctx = TemplateContext::default();
    ctx.keywords = keywords.to_owned();
    ctx.query.insert("series".to_owned(), keywords.to_owned());
    ctx.categories = categories;
    ctx
}

#[test]
fn url_encoding_of_function_results() {
    assert_eq!(
        render_encoded(
            "search/{{ or .Query.Album .Keywords }}/1/",
            &url_context("Spider-Man: Brand New Day 2026", Vec::new())
        ),
        "search/Spider-Man%3A%20Brand%20New%20Day%202026/1/"
    );
    let context = url_context("a b:c", Vec::new());
    assert_eq!(
        render_encoded("{{ .Keywords }}", &context),
        render_encoded("{{ or .Keywords }}", &context)
    );
    assert_eq!(
        render_encoded(
            "search/{{ or .Query.Album .Keywords }}/1/",
            &url_context("Amélie", Vec::new())
        ),
        "search/Am%C3%A9lie/1/"
    );
    assert_eq!(
        render(
            "{{ or .Query.Album .Keywords }}",
            &url_context("Spider-Man: Brand New Day 2026", Vec::new())
        ),
        "Spider-Man: Brand New Day 2026"
    );
    assert_eq!(
        render_encoded(
            r#"cat={{ join .Categories "," }}"#,
            &url_context("", vec![2000, 2010])
        ),
        "cat=2000%2C2010"
    );
}

#[test]
fn hyphenated_field_names() {
    let mut ctx = TemplateContext::default();
    ctx.keywords = "x".to_owned();
    ctx.config.insert("cat-id".to_owned(), json!("5"));
    assert_eq!(
        render("search-{{ .Keywords }}-{{ .Config.cat-id }}-1.html", &ctx),
        "search-x-5-1.html"
    );
    let mut api = TemplateContext::default();
    api.config
        .insert("api-url".to_owned(), json!("api.example.invalid"));
    assert_eq!(
        render("https://{{ .Config.api-url }}/x", &api),
        "https://api.example.invalid/x"
    );
}

#[test]
fn arithmetic_and_assignment() {
    assert_eq!(
        render_encoded("{{ add 1 2 }}", &TemplateContext::default()),
        "3"
    );
    assert_eq!(
        render_encoded("{{ sub 5 3 }}", &TemplateContext::default()),
        "2"
    );
    assert_eq!(
        render_encoded("{{ mul 4 3 }}", &TemplateContext::default()),
        "12"
    );
    assert_eq!(
        render_encoded("{{ div 7 2 }}", &TemplateContext::default()),
        "3"
    );
    assert_eq!(
        render_encoded("{{ div 7.0 2 }}", &TemplateContext::default()),
        "3.5"
    );
    assert_eq!(
        render_encoded("{{ mod 7 2 }}", &TemplateContext::default()),
        "1"
    );

    let mut ctx = TemplateContext::default();
    ctx.query.insert("season".to_owned(), "2".to_owned());
    ctx.config.insert("limit".to_owned(), json!(10));
    assert_eq!(render_encoded("{{ add .Query.Season 1 }}", &ctx), "3");
    assert_eq!(render_encoded("{{ .Query.Season | add 1 }}", &ctx), "3");
    assert_eq!(render_encoded("{{ mul .Config.limit 2 }}", &ctx), "20");

    assert_eq!(
        render("{{ $x := .Keywords }}{{ $x }}", &keywords("hello world")),
        "hello world"
    );
    let assignment = "{{ $n := add .Query.Season 1 }}{{ $n }}";
    assert_eq!(render_encoded(assignment, &ctx), "3");
    assert_eq!(
        render(
            r#"{{ $x := "a" }}{{ $x := "b" }}{{ $x }}"#,
            &TemplateContext::default()
        ),
        "b"
    );
    assert_eq!(
        render(
            "{{ $x := 1 }}{{ $x = add $x 1 }}{{ $x }}",
            &TemplateContext::default()
        ),
        "2"
    );
    assert_eq!(
        render(
            "{{ range .items }}{{ $v := . }}{{ $v }};{{ end }}",
            &extra(&[("items", json!(["a", "b"]))])
        ),
        "a;b;"
    );
}

#[test]
fn shipped_definition_range_templates() {
    // Path and inputs from shipped Cardigann definitions that use `range`
    // (the V11 definitions exercised by Elixir's cardigann_path_corpus_test):
    // torrentgalaxyclone, byrutor, torrentlt and torrentdownloads.
    let mut ctx = TemplateContext::default();
    ctx.keywords = "bodies".to_owned();
    ctx.categories = vec![2000, 5000];

    assert_eq!(
        render(
            "get-posts/{{ if or .Query.IMDBID .Keywords }}keywords:{{ or .Query.IMDBID .Keywords }}{{ else }}{{ end }}{{ range .Categories }}:category:{{.}}{{end}}",
            &ctx
        ),
        "get-posts/keywords:bodies:category:2000:category:5000"
    );
    ctx.query
        .insert("imdbid".to_owned(), "tt1234567".to_owned());
    assert_eq!(
        render(
            "get-posts/{{ if or .Query.IMDBID .Keywords }}keywords:{{ or .Query.IMDBID .Keywords }}{{ else }}{{ end }}{{ range .Categories }}:category:{{.}}{{end}}",
            &ctx
        ),
        "get-posts/keywords:tt1234567:category:2000:category:5000"
    );
    assert_eq!(
        render("{{ range .Categories }}catlist[]={{.}}&{{end}}", &ctx),
        "catlist[]=2000&catlist[]=5000&"
    );
    assert_eq!(
        render("{{ range .Categories }}cats[]={{.}}&{{end}}", &ctx),
        "cats[]=2000&cats[]=5000&"
    );
    assert_eq!(
        render("{{ range .Categories }}s_cat={{.}}&{{end}}", &ctx),
        "s_cat=2000&s_cat=5000&"
    );

    // The parsed definition renders its search path through the same engine.
    let yaml = r#"---
id: torrentgalaxyclone
name: TorrentGalaxyClone
description: "TorrentGalaxyClone is a Public site for MOVIES / TV / GENERAL"
language: en-US
type: public
encoding: UTF-8
links:
  - https://torrentgalaxy.one/
caps:
  categorymappings:
    - {id: Movies, cat: Movies, desc: "Movies"}
  modes:
    search: [q]
    movie-search: [q, imdbid]
settings: []
search:
  paths:
    - path: "get-posts/{{ if or .Query.IMDBID .Keywords }}keywords:{{ or .Query.IMDBID .Keywords }}{{ else }}{{ end }}{{ range .Categories }}:category:{{.}}{{end}}"
      response:
        type: html
  rows:
    selector: "div.tgxtablerow"
  fields:
    title:
      selector: a
"#;
    let parsed = cardigann::parse_definition(yaml).unwrap();
    let context = cardigann::build_context(
        &parsed,
        "bodies",
        &json!({}),
        None,
        None,
        None,
        None,
        None,
        &[2000, 5000],
        None,
    );
    assert_eq!(
        try_render_encoded(&parsed.search.paths[0].path, &context).as_deref(),
        Some("get-posts/keywords:bodies:category:2000:category:5000")
    );
}

#[test]
fn handles_empty_and_unknown_templates_gracefully() {
    let ctx = TemplateContext::default();
    assert_eq!(render_encoded("{{ unknownfunc .value \"arg\" }}", &ctx), "");
    assert_eq!(render_encoded("{{ if .Unknown }}x{{ end }}", &ctx), "");
    assert!(try_render_encoded("{{ if .Keywords }}x", &ctx).is_none());
    assert!(try_render_encoded("{{ end }}", &ctx).is_none());
    assert!(try_render_encoded("{{ }}", &ctx).is_none());
}
