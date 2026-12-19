//! The rules editor's vocabulary, ported from Elixir's
//! `Mydia.Collections.SmartRulesFieldsTest`, and the rules form
//! (`MydiaWeb.CollectionLive.SmartRulesParams.build_json/1`), ported from the
//! param-building cases of `SmartRulesDialogTest`.
#![allow(
    clippy::unwrap_used,
    clippy::unnecessary_wraps,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{Env, movie};
use mydia_collections::fields::{
    self, InputOpts, OPERATOR_LABELS, ValueOption, definitions, operators, supported_condition,
    supported_operator, value_options,
};
use mydia_collections::rules_form::{FormCondition, FormError, FormValue, RulesForm};
use mydia_db::harness::backends;
use serde_json::{Value, json};

fn opt(value: &str, label: &str) -> ValueOption {
    ValueOption {
        value: value.to_owned(),
        label: label.to_owned(),
    }
}

/// `value_options/0` over the library, as the rule-fields route builds it.
async fn library_options(env: &Env) -> std::collections::BTreeMap<String, Vec<ValueOption>> {
    let library = env.library();
    let genres = library.metadata_values("genres").await.unwrap();
    let languages = library.metadata_values("original_language").await.unwrap();
    let statuses = library.metadata_values("status").await.unwrap();
    value_options(&genres, &languages, &statuses)
}

async fn seeded(backend: mydia_db::Backend) -> Env {
    let env = Env::new(backend).await;
    env.item(movie("Seeded Movie").meta(json!({
        "genres": ["Action", "Drama"],
        "original_language": "ja",
        "status": "Released"
    })))
    .await;
    env
}

#[tokio::test]
async fn value_options_carry_the_genres_languages_and_statuses_in_the_library() {
    for backend in backends() {
        let env = seeded(backend).await;
        env.item(movie("Other").meta(json!({
            "genres": ["Drama", "Comedy"],
            "original_language": "xx",
            "status": "Released"
        })))
        .await;
        env.item(movie("Bare").meta(json!({"genres": null}))).await;
        env.item(movie("No Metadata")).await;
        let options = library_options(&env).await;

        // Distinct and sorted.
        assert_eq!(
            options["metadata.genres"],
            [
                opt("Action", "Action"),
                opt("Comedy", "Comedy"),
                opt("Drama", "Drama")
            ]
        );
        // A known code gets its name, an unknown one its upper case.
        assert_eq!(
            options["metadata.original_language"],
            [opt("ja", "Japanese"), opt("xx", "XX")]
        );
        assert_eq!(options["metadata.status"], [opt("Released", "Released")]);
    }
}

#[test]
fn every_field_with_a_value_provider_has_options() {
    let options = value_options(&[], &[], &[]);
    let mut expected: Vec<&str> = definitions()
        .into_iter()
        .filter(|d| d.has_values)
        .map(|d| d.name)
        .collect();
    expected.sort_unstable();
    let keys: Vec<&str> = options.keys().map(String::as_str).collect();
    assert_eq!(keys, expected);
    assert_eq!(
        options["type"],
        [opt("movie", "Movie"), opt("tv_show", "TV Show")]
    );
    assert_eq!(
        options["monitored"],
        [
            opt("true", "Yes (Monitored)"),
            opt("false", "No (Not Monitored)")
        ]
    );
    assert_eq!(options["category"].len(), 6);
    assert_eq!(options["category"][0], opt("movie", "Movie"));
}

#[test]
fn value_options_omit_fields_without_a_value_provider() {
    let options = value_options(&[], &[], &[]);
    for name in ["year", "title", "inserted_at", "metadata.vote_average"] {
        assert!(!options.contains_key(name), "{name}");
    }
}

#[test]
fn field_definitions_match_elixir() {
    let defs = definitions();
    let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
    assert_eq!(
        names,
        [
            "type",
            "category",
            "year",
            "title",
            "monitored",
            "metadata.vote_average",
            "metadata.genres",
            "metadata.original_language",
            "metadata.status",
            "inserted_at"
        ]
    );
    let rating = defs
        .iter()
        .find(|d| d.name == "metadata.vote_average")
        .unwrap();
    assert_eq!(rating.label, "Rating");
    let input = rating.input_opts.unwrap();
    assert_eq!(
        input,
        InputOpts {
            min: 0.0,
            max: 10.0,
            step: 0.1
        }
    );
    // Every field and operator is in the rules' vocabulary.
    for d in &defs {
        assert!(mydia_collections::rules::VALID_FIELDS.contains(&d.name));
        for op in &d.operators {
            assert!(mydia_collections::rules::VALID_OPERATORS.contains(op));
            assert!(OPERATOR_LABELS.iter().any(|(o, _)| o == op), "{op}");
        }
    }
}

#[test]
fn inserted_at_offers_within_last() {
    assert!(operators("inserted_at").contains(&"within_last"));
}

#[test]
fn within_last_has_a_display_label() {
    let label = OPERATOR_LABELS
        .iter()
        .find(|(op, _)| *op == "within_last")
        .map(|(_, l)| *l);
    assert_eq!(label, Some("in the last (days)"));
}

#[test]
fn an_unknown_field_gets_the_generic_operators() {
    assert_eq!(
        operators("nope"),
        [
            "eq", "gt", "gte", "lt", "lte", "in", "not_in", "contains", "between"
        ]
    );
}

#[test]
fn supported_condition_checks_field_operator_and_dates() {
    let yes = [
        json!({"field": "category", "operator": "in", "value": ["anime_movie"]}),
        json!({"field": "metadata.genres", "operator": "contains", "value": "Documentary"}),
        json!({"field": "year", "operator": "not_in", "value": [2020]}),
        json!({"field": "inserted_at", "operator": "gte", "value": "2026-01-01T00:00:00Z"}),
        json!({"field": "inserted_at", "operator": "within_last", "value": 30}),
        // An unknown field gets the generic operators (validation refuses it).
        json!({"field": "nope", "operator": "eq", "value": 1}),
    ];
    for c in yes {
        assert!(supported_condition(&c), "{c}");
    }
    let no = [
        json!(123),
        json!({"field": "category", "operator": "gt", "value": "movie"}),
        json!({"field": "inserted_at", "operator": "gte", "value": 42}),
        json!({"field": "inserted_at", "operator": "lt", "value": "2026-01-01"}),
        json!({"field": "title", "operator": 5, "value": "x"}),
        json!({"field": "inserted_at", "operator": "gte", "value": null}),
    ];
    for c in no {
        assert!(!supported_condition(&c), "{c}");
    }
    assert!(supported_operator("year", "in"));
    assert!(!supported_operator("title", "in"));
    assert_eq!(fields::CATEGORIES.len(), 6);
}

// -- SmartRulesParams.build_json/1 -------------------------------------------

fn condition(field: &str, operator: &str, value: Option<FormValue>) -> FormCondition {
    FormCondition {
        field: field.to_owned(),
        operator: operator.to_owned(),
        value,
    }
}

fn one(s: &str) -> Option<FormValue> {
    Some(FormValue::One(s.to_owned()))
}

fn many(items: &[&str]) -> Option<FormValue> {
    Some(FormValue::Many(
        items.iter().map(|s| (*s).to_owned()).collect(),
    ))
}

fn form(conditions: Vec<FormCondition>) -> RulesForm {
    RulesForm {
        match_type: Some("all".to_owned()),
        conditions,
        sort_field: Some(String::new()),
        sort_direction: Some("desc".to_owned()),
        limit: Some(String::new()),
    }
}

fn built_conditions(f: &RulesForm) -> Value {
    f.to_value().unwrap()["conditions"].clone()
}

#[test]
fn saving_a_genre_rule_keeps_it() {
    let f = form(vec![condition(
        "metadata.genres",
        "contains",
        one("Documentary"),
    )]);
    assert_eq!(
        built_conditions(&f),
        json!([{"field": "metadata.genres", "operator": "contains", "value": "Documentary"}])
    );
}

#[test]
fn saving_a_multi_value_category_rule_keeps_every_value() {
    let f = form(vec![condition(
        "category",
        "in",
        many(&["anime_movie", "anime_series"]),
    )]);
    assert_eq!(
        built_conditions(&f),
        json!([{"field": "category", "operator": "in", "value": ["anime_movie", "anime_series"]}])
    );
}

#[test]
fn a_list_left_over_from_an_operator_that_turned_scalar_keeps_its_first_value() {
    let f = form(vec![condition(
        "category",
        "eq",
        many(&["anime_movie", "anime_series"]),
    )]);
    assert_eq!(
        built_conditions(&f),
        json!([{"field": "category", "operator": "eq", "value": "anime_movie"}])
    );
}

#[test]
fn build_json_parses_values_by_field_and_operator() {
    let f = RulesForm {
        match_type: Some("any".to_owned()),
        conditions: vec![
            condition("year", "between", one("1990, 1999")),
            condition("year", "between", one("1990")),
            condition("year", "gte", one("2000")),
            condition("metadata.vote_average", "gte", one("7.5")),
            condition("title", "eq", one("1984")),
            condition("monitored", "eq", one(" FALSE ")),
            condition("monitored", "eq", one("1")),
            condition("monitored", "eq", one("maybe")),
            condition("metadata.genres", "contains_any", one("Action, ,Drama")),
            condition("category", "not_in", many(&[" movie ", ""])),
            condition("type", "in", None),
            condition("inserted_at", "within_last", one("30")),
            condition("inserted_at", "gte", one("2026-01-01T00:00:00Z")),
            condition("", "eq", one("dropped")),
        ],
        sort_field: Some("rating".to_owned()),
        sort_direction: Some("asc".to_owned()),
        limit: Some("25".to_owned()),
    };
    assert_eq!(
        f.to_value().unwrap(),
        json!({
            "match_type": "any",
            "conditions": [
                {"field": "year", "operator": "between", "value": [1990, 1999]},
                {"field": "year", "operator": "between", "value": "1990"},
                {"field": "year", "operator": "gte", "value": 2000},
                {"field": "metadata.vote_average", "operator": "gte", "value": "7.5"},
                {"field": "title", "operator": "eq", "value": "1984"},
                {"field": "monitored", "operator": "eq", "value": false},
                {"field": "monitored", "operator": "eq", "value": true},
                {"field": "monitored", "operator": "eq", "value": "maybe"},
                {"field": "metadata.genres", "operator": "contains_any", "value": ["Action", "Drama"]},
                {"field": "category", "operator": "not_in", "value": ["movie"]},
                {"field": "type", "operator": "in", "value": []},
                {"field": "inserted_at", "operator": "within_last", "value": 30},
                {"field": "inserted_at", "operator": "gte", "value": "2026-01-01T00:00:00Z"},
            ],
            "sort": {"field": "rating", "direction": "asc"},
            "limit": 25,
        })
    );
}

#[test]
fn build_json_defaults_and_omits_empty_sort_and_limit() {
    let f = RulesForm::default();
    assert_eq!(
        f.to_value().unwrap(),
        json!({"match_type": "all", "conditions": []})
    );
    let f = RulesForm {
        sort_field: Some("year".to_owned()),
        limit: Some("0".to_owned()),
        ..RulesForm::default()
    };
    assert_eq!(
        f.to_value().unwrap(),
        json!({"match_type": "all", "conditions": [], "sort": {"field": "year", "direction": "desc"}})
    );
    // Stored text is the encoded map.
    assert_eq!(
        RulesForm::default().to_json().unwrap(),
        r#"{"conditions":[],"match_type":"all"}"#
    );
}

#[test]
fn build_json_refuses_a_non_numeric_limit() {
    let f = RulesForm {
        limit: Some("ten".to_owned()),
        ..RulesForm::default()
    };
    assert_eq!(f.to_value(), Err(FormError));
}

#[test]
fn rules_form_deserializes_strings_and_lists() {
    let f: RulesForm = serde_json::from_value(json!({
        "conditions": [
            {"field": "category", "operator": "in", "value": ["anime_movie"]},
            {"field": "year", "operator": "gte", "value": "2000"},
            {"field": "title", "operator": "eq"}
        ]
    }))
    .unwrap();
    assert_eq!(f.conditions[0].value, many(&["anime_movie"]));
    assert_eq!(f.conditions[1].value, one("2000"));
    assert_eq!(f.conditions[2].value, None);
}
