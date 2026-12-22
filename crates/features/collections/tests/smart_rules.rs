//! Smart collection rules, ported from Elixir's
//! `Mydia.Collections.SmartRulesTest` and `SmartRulesOperatorCoverageTest`:
//! validation with Elixir's exact messages, then the query semantics of
//! every field and operator, sort, limit, offset, counts, restrictions and
//! cast failures, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use common::{Env, movie, now, restricted, show, sorted};
use mydia_collections::fields;
use mydia_collections::rules::{
    self, RulesError, VALID_FIELDS, VALID_OPERATORS, compile, compile_text, validate, validate_text,
};
use mydia_core::auth::Principal;
use mydia_db::harness::backends;
use mydia_library::filter::ItemPredicate;
use serde_json::{Value, json};
use uuid::Uuid;

// -- validate/1 ----------------------------------------------------------------

fn errors(rules: &Value) -> Vec<String> {
    validate(rules).unwrap_err()
}

fn condition_errors(condition: &Value) -> Vec<String> {
    errors(&json!({"conditions": [condition]}))
}

#[test]
fn validate_accepts_empty_rules() {
    assert_eq!(validate(&json!({})), Ok(()));
}

#[test]
fn validate_accepts_rules_with_conditions() {
    let rules = json!({
        "match_type": "all",
        "conditions": [{"field": "type", "operator": "eq", "value": "movie"}]
    });
    assert_eq!(validate(&rules), Ok(()));
}

#[test]
fn validate_accepts_json_text() {
    let text = r#"{"match_type": "all", "conditions": []}"#;
    assert_eq!(
        validate_text(text),
        Ok(json!({"match_type": "all", "conditions": []}))
    );
}

#[test]
fn validate_rejects_invalid_json() {
    assert_eq!(
        validate_text("not json"),
        Err(vec!["Invalid JSON".to_owned()])
    );
}

#[test]
fn validate_rejects_rules_that_are_not_a_map() {
    let msg = vec!["Rules must be a map or JSON string".to_owned()];
    assert_eq!(validate(&json!([1, 2])), Err(msg.clone()));
    assert_eq!(validate(&json!("text")), Err(msg.clone()));
    assert_eq!(validate_text("[1]"), Err(msg));
}

#[test]
fn validate_rejects_invalid_match_type() {
    assert_eq!(
        errors(&json!({"match_type": "invalid"})),
        ["match_type must be 'all' or 'any'"]
    );
    assert_eq!(validate(&json!({"match_type": "any"})), Ok(()));
    assert_eq!(validate(&json!({"match_type": null})), Ok(()));
}

#[test]
fn validate_rejects_unknown_field() {
    assert_eq!(
        condition_errors(&json!({"field": "invalid_field", "operator": "eq", "value": "test"})),
        ["conditions[0]: unknown field 'invalid_field'"]
    );
}

#[test]
fn validate_rejects_unknown_operator() {
    // The type value check still runs (and `test` is no type).
    assert_eq!(
        condition_errors(&json!({"field": "type", "operator": "invalid_op", "value": "test"})),
        [
            "conditions[0]: unknown operator 'invalid_op'",
            "conditions[0]: invalid type value 'test'. Valid values: movie, tv_show"
        ]
    );
}

#[test]
fn validate_rejects_missing_field_operator_and_value() {
    assert_eq!(
        condition_errors(&json!({})),
        [
            "conditions[0]: field is required",
            "conditions[0]: operator is required",
            "conditions[0]: value is required"
        ]
    );
    assert_eq!(
        condition_errors(&json!({"field": "type", "operator": "eq"})),
        ["conditions[0]: value is required"]
    );
    assert_eq!(
        condition_errors(&json!({"field": "type", "operator": "eq", "value": null})),
        ["conditions[0]: value is required"]
    );
}

#[test]
fn validate_rejects_non_list_value_for_list_operators() {
    assert_eq!(
        condition_errors(&json!({"field": "type", "operator": "in", "value": "movie"})),
        ["conditions[0]: value must be a list for operator 'in'"]
    );
    assert_eq!(
        condition_errors(
            &json!({"field": "metadata.genres", "operator": "contains_any", "value": "Action"})
        ),
        ["conditions[0]: value must be a list for operator 'contains_any'"]
    );
}

#[test]
fn validate_rejects_between_without_two_values() {
    assert_eq!(
        condition_errors(&json!({"field": "year", "operator": "between", "value": [2020]})),
        [
            "conditions[0]: value must be a [min, max] list for 'between'",
            "conditions[0]: year between requires two numeric values"
        ]
    );
    assert_eq!(
        condition_errors(&json!({"field": "year", "operator": "between", "value": [2020, "x"]})),
        ["conditions[0]: year between requires two numeric values"]
    );
}

#[test]
fn validate_checks_value_types_per_field() {
    let cases = [
        (
            json!({"field": "type", "operator": "in", "value": ["movie", "show", 3]}),
            "conditions[0]: invalid type value(s): show, 3. Valid values: movie, tv_show",
        ),
        (
            json!({"field": "metadata.status", "operator": "in", "value": ["Ended", 1]}),
            "conditions[0]: metadata.status requires text values, got: [1]",
        ),
        (
            json!({"field": "title", "operator": "eq", "value": 5}),
            "conditions[0]: title requires a text value, got: 5",
        ),
        (
            json!({"field": "category", "operator": "eq", "value": true}),
            "conditions[0]: category requires a text value, got: true",
        ),
        (
            json!({"field": "year", "operator": "eq", "value": "2020"}),
            "conditions[0]: year requires a numeric value, got: \"2020\"",
        ),
        (
            json!({"field": "year", "operator": "not_in", "value": [2020, "x"]}),
            "conditions[0]: year requires numeric values, got: [\"x\"]",
        ),
        (
            json!({"field": "metadata.vote_average", "operator": "gte", "value": [7]}),
            "conditions[0]: metadata.vote_average requires a numeric value, got: [7]",
        ),
        (
            json!({"field": "monitored", "operator": "eq", "value": "yes"}),
            "conditions[0]: monitored requires true or false, got: \"yes\"",
        ),
    ];
    for (condition, message) in cases {
        assert_eq!(condition_errors(&condition), [message], "{condition}");
    }
    // Fields without a value type (genres, dates) take anything.
    assert_eq!(
        validate(&json!({"conditions": [
            {"field": "metadata.genres", "operator": "contains", "value": 5},
            {"field": "inserted_at", "operator": "gte", "value": 42},
        ]})),
        Ok(())
    );
}

#[test]
fn validate_rejects_non_object_condition_and_non_list_conditions() {
    assert_eq!(
        errors(&json!({"conditions": [5]})),
        ["conditions[0]: must be an object"]
    );
    assert_eq!(
        errors(&json!({"conditions": "all"})),
        ["conditions must be a list"]
    );
}

#[test]
fn validate_accepts_sort_options() {
    assert_eq!(
        validate(&json!({"sort": {"field": "title", "direction": "asc"}})),
        Ok(())
    );
    assert_eq!(validate(&json!({"sort": {"field": "rating"}})), Ok(()));
}

#[test]
fn validate_rejects_invalid_sort() {
    assert_eq!(
        errors(&json!({"sort": {"field": "invalid_sort", "direction": "asc"}})),
        ["sort.field 'invalid_sort' is invalid"]
    );
    assert_eq!(
        errors(&json!({"sort": {"field": "title", "direction": "up"}})),
        ["sort.direction 'up' is invalid"]
    );
    assert_eq!(
        errors(&json!({"sort": "title"})),
        ["sort must be an object"]
    );
}

#[test]
fn validate_checks_limit() {
    assert_eq!(validate(&json!({"limit": 100})), Ok(()));
    let msg = ["limit must be a positive integer"];
    assert_eq!(errors(&json!({"limit": -1})), msg);
    assert_eq!(errors(&json!({"limit": 0})), msg);
    assert_eq!(errors(&json!({"limit": "invalid"})), msg);
    assert_eq!(errors(&json!({"limit": 1.5})), msg);
}

#[test]
fn validate_orders_errors_like_elixir() {
    // Built with prepends and appends, then reversed.
    let rules = json!({
        "match_type": "x",
        "conditions": [{"field": "nope", "operator": "eq", "value": 1}, 5],
        "sort": {"field": "bad", "direction": "up"},
        "limit": 0
    });
    assert_eq!(
        errors(&rules),
        [
            "sort.field 'bad' is invalid",
            "sort.direction 'up' is invalid",
            "conditions[1]: must be an object",
            "conditions[0]: unknown field 'nope'",
            "match_type must be 'all' or 'any'",
            "limit must be a positive integer"
        ]
    );
}

#[test]
fn within_last_rejects_zero_negative_and_non_integer_values() {
    let cases = [
        (
            json!(0),
            "conditions[0]: inserted_at within_last requires a positive whole number of days, got: 0",
        ),
        (
            json!(-5),
            "conditions[0]: inserted_at within_last requires a positive whole number of days, got: -5",
        ),
        (
            json!(1.5),
            "conditions[0]: inserted_at within_last requires a positive whole number of days, got: 1.5",
        ),
        (
            json!("30"),
            "conditions[0]: inserted_at within_last requires a positive whole number of days, got: \"30\"",
        ),
        (json!(null), "conditions[0]: value is required"),
    ];
    for (value, message) in cases {
        let condition = json!({"field": "inserted_at", "operator": "within_last", "value": value});
        assert_eq!(condition_errors(&condition), [message], "{value}");
    }
    assert_eq!(
        validate(&json!({"match_type": "all", "conditions": [
            {"field": "inserted_at", "operator": "within_last", "value": 30}
        ]})),
        Ok(())
    );
}

#[test]
fn within_last_rejects_non_date_field() {
    assert_eq!(
        condition_errors(&json!({"field": "year", "operator": "within_last", "value": 30})),
        ["conditions[0]: within_last is only valid on date fields"]
    );
}

#[test]
fn valid_fields_and_operators_list_the_vocabulary() {
    for field in ["type", "year", "metadata.vote_average"] {
        assert!(VALID_FIELDS.contains(&field));
    }
    for operator in ["eq", "gte", "contains"] {
        assert!(VALID_OPERATORS.contains(&operator));
    }
    assert_eq!(VALID_FIELDS.len(), 10);
    assert_eq!(VALID_OPERATORS.len(), 11);
}

// -- query/1 -------------------------------------------------------------------

#[test]
fn query_compiles_valid_rules_text() {
    let text = r#"{"conditions":[{"field":"category","operator":"in","value":["anime_series"]}]}"#;
    let compiled = compile_text(text, now()).unwrap();
    assert!(matches!(compiled.predicate, ItemPredicate::And(ref p) if p.len() == 1));
}

#[test]
fn query_returns_error_for_invalid_json() {
    let err = compile_text("{not json", now()).unwrap_err();
    assert_eq!(err, RulesError::InvalidJson);
    assert_eq!(err.to_string(), "Invalid JSON");
}

#[test]
fn query_returns_error_for_unknown_field() {
    let text = r#"{"conditions":[{"field":"nope","operator":"eq","value":"x"}]}"#;
    let err = compile_text(text, now()).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Invalid rules: conditions[0]: unknown field 'nope'"
    );
}

#[test]
fn query_accepts_decoded_rules() {
    let rules = json!({"conditions": [
        {"field": "category", "operator": "in", "value": ["anime_movie"]}
    ]});
    assert!(compile(&rules, now()).is_ok());
}

/// `plausible_value/2` of the coverage test.
fn plausible_value(field: &str, operator: &str) -> Value {
    let list = ["in", "not_in"].contains(&operator);
    match (field, operator) {
        ("type" | "category", _) if list => json!(["movie"]),
        ("type" | "category", _) => json!("movie"),
        ("year", "between") => json!([2010, 2020]),
        ("year", _) if list => json!([2015]),
        ("year", _) => json!(2015),
        ("title", _) => json!("Test"),
        ("monitored", _) => json!(true),
        ("metadata.vote_average", "between") => json!([5.0, 8.0]),
        ("metadata.vote_average", _) => json!(7.0),
        ("metadata.genres", "contains") => json!("Action"),
        ("metadata.genres", "contains_any") => json!(["Action"]),
        ("metadata.original_language", _) if list => json!(["en"]),
        ("metadata.original_language", _) => json!("en"),
        ("metadata.status", _) if list => json!(["Ended"]),
        ("metadata.status", _) => json!("Ended"),
        ("inserted_at", "within_last") => json!(30),
        ("inserted_at", _) => json!("2020-01-01T00:00:00Z"),
        _ => panic!("no plausible value for {field} + {operator}"),
    }
}

#[test]
fn every_advertised_field_operator_pair_has_a_real_query_clause() {
    let mut pairs: Vec<(&str, &str)> = fields::definitions()
        .into_iter()
        .flat_map(|d| d.operators.into_iter().map(move |op| (d.name, op)))
        .collect();
    // `supported_operator?/2` also accepts these for year.
    pairs.extend([("year", "in"), ("year", "not_in")]);
    for (field, operator) in pairs {
        let value = plausible_value(field, operator);
        let rules = json!({"conditions": [{"field": field, "operator": operator, "value": value}]});
        let compiled = compile(&rules, now())
            .unwrap_or_else(|e| panic!("{field} + {operator} ({value}) failed: {e}"));
        match compiled.predicate {
            ItemPredicate::And(parts) => assert!(
                parts.len() == 1 && parts[0] != ItemPredicate::True,
                "{field} + {operator} validates but matches every row"
            ),
            other => panic!("{field} + {operator}: {other:?}"),
        }
    }
}

// -- execute_query!/3, execute_count/2, preview/3 ------------------------------

async fn query(env: &Env, rules: &Value) -> Vec<Uuid> {
    query_as(env, None, rules, None, None).await
}

async fn query_as(
    env: &Env,
    p: Option<&Principal>,
    rules: &Value,
    limit: Option<u64>,
    offset: Option<u64>,
) -> Vec<Uuid> {
    env.service()
        .smart_ids(p, Some(&rules.to_string()), limit, offset)
        .await
        .unwrap()
}

async fn count(env: &Env, p: Option<&Principal>, rules: &Value) -> u64 {
    env.service()
        .smart_count(p, Some(&rules.to_string()))
        .await
        .unwrap()
}

fn cond(field: &str, operator: &str, value: Value) -> Value {
    json!({"conditions": [{"field": field, "operator": operator, "value": value}]})
}

#[tokio::test]
async fn execute_query_without_conditions_returns_every_item() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let m = env.item(movie("Test Movie")).await;
        let s = env.item(show("Test Show")).await;
        let rules = json!({"match_type": "all", "conditions": []});
        assert_eq!(sorted(query(&env, &rules).await), sorted(vec![m, s]));
        // No rules at all is `{}`.
        let svc = env.service();
        assert_eq!(
            svc.smart_ids(None, None, None, None).await.unwrap().len(),
            2
        );
        assert_eq!(svc.smart_count(None, None).await.unwrap(), 2);
    }
}

#[tokio::test]
async fn filters_by_type_and_category() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let m = env.item(movie("Test Movie")).await;
        let s = env.item(show("Test Show")).await;
        let anime = env.item(movie("Akira").category("anime_movie")).await;
        let uncategorized = env.item(uncategorized("Unsorted")).await;

        assert_eq!(
            sorted(query(&env, &cond("type", "eq", json!("movie"))).await),
            sorted(vec![m, anime, uncategorized])
        );
        assert_eq!(
            sorted(query(&env, &cond("type", "in", json!(["movie", "tv_show"]))).await).len(),
            4
        );
        assert_eq!(
            query(&env, &cond("type", "not_in", json!(["movie"]))).await,
            vec![s]
        );
        assert_eq!(
            query(&env, &cond("category", "eq", json!("anime_movie"))).await,
            vec![anime]
        );
        assert_eq!(
            sorted(query(&env, &cond("category", "in", json!(["movie", "tv_show"]))).await),
            sorted(vec![m, s])
        );
        // SQL `NOT IN` drops a NULL category.
        assert_eq!(
            sorted(query(&env, &cond("category", "not_in", json!(["movie"]))).await),
            sorted(vec![s, anime])
        );
    }
}

/// A movie without a category.
fn uncategorized(title: &str) -> common::Item {
    let mut item = movie(title);
    item.category = None;
    item
}

#[tokio::test]
async fn filters_by_year_with_every_operator() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let y2005 = env.item(movie("A").year(2005)).await;
        let y2015 = env.item(movie("B").year(2015)).await;
        let y2023 = env.item(movie("C").year(2023)).await;
        let no_year = env.item(movie("D")).await;

        let cases: [(&str, Value, Vec<Uuid>); 8] = [
            ("eq", json!(2015), vec![y2015]),
            ("gt", json!(2015), vec![y2023]),
            ("gte", json!(2015), vec![y2015, y2023]),
            ("lt", json!(2015), vec![y2005]),
            ("lte", json!(2015), vec![y2005, y2015]),
            ("between", json!([2010, 2020]), vec![y2015]),
            ("in", json!([2005, 2023]), vec![y2005, y2023]),
            // An item without a year is not one of the excluded years.
            ("not_in", json!([2005]), vec![y2015, y2023, no_year]),
        ];
        for (op, value, want) in cases {
            assert_eq!(
                sorted(query(&env, &cond("year", op, value)).await),
                sorted(want),
                "year {op}"
            );
        }
    }
}

#[tokio::test]
async fn filters_by_title_eq_and_case_insensitive_contains() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let star = env.item(movie("Star Wars")).await;
        let lord = env.item(movie("Lord of the Rings")).await;
        assert_eq!(
            query(&env, &cond("title", "contains", json!("Star"))).await,
            vec![star]
        );
        assert_eq!(
            query(&env, &cond("title", "contains", json!("RINGS"))).await,
            vec![lord]
        );
        assert_eq!(
            query(&env, &cond("title", "eq", json!("Star Wars"))).await,
            vec![star]
        );
        assert!(
            query(&env, &cond("title", "eq", json!("star wars")))
                .await
                .is_empty()
        );
    }
}

#[tokio::test]
async fn filters_by_monitored_status() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let on = env.item(movie("On").monitored(true)).await;
        let off = env.item(movie("Off").monitored(false)).await;
        assert_eq!(
            query(&env, &cond("monitored", "eq", json!(true))).await,
            vec![on]
        );
        assert_eq!(
            query(&env, &cond("monitored", "eq", json!(false))).await,
            vec![off]
        );
    }
}

#[tokio::test]
async fn match_type_all_ands_conditions() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let hit = env.item(movie("Hit").year(2023)).await;
        env.item(show("Wrong Type").year(2023)).await;
        env.item(movie("Wrong Year").year(2010)).await;
        let rules = json!({"match_type": "all", "conditions": [
            {"field": "type", "operator": "eq", "value": "movie"},
            {"field": "year", "operator": "gte", "value": 2020},
        ]});
        assert_eq!(query(&env, &rules).await, vec![hit]);
        // `match_type` defaults to all.
        let mut rules = rules;
        rules.as_object_mut().unwrap().remove("match_type");
        assert_eq!(query(&env, &rules).await, vec![hit]);
    }
}

#[tokio::test]
async fn match_type_any_ors_conditions() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let m = env.item(movie("Old Movie").year(2000)).await;
        let s = env.item(show("New Show").year(2023)).await;
        env.item(show("Neither").year(2000)).await;
        let rules = json!({"match_type": "any", "conditions": [
            {"field": "type", "operator": "eq", "value": "movie"},
            {"field": "year", "operator": "gte", "value": 2020},
        ]});
        assert_eq!(sorted(query(&env, &rules).await), sorted(vec![m, s]));
        assert_eq!(count(&env, None, &rules).await, 2);
    }
}

#[tokio::test]
async fn applies_rules_limit_and_explicit_limit_overrides_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        for n in 0..5 {
            env.item(movie(&format!("Movie {n}"))).await;
        }
        assert_eq!(query(&env, &json!({"limit": 3})).await.len(), 3);
        let rules = json!({"limit": 10});
        assert_eq!(query_as(&env, None, &rules, Some(2), None).await.len(), 2);
        // An explicit limit of 0 replaces the rules' own and cuts nothing
        // (`apply_limit/3` only applies a positive one).
        assert_eq!(
            query_as(&env, None, &json!({"limit": 3}), Some(0), None)
                .await
                .len(),
            5
        );
    }
}

#[tokio::test]
async fn applies_offset_after_sort() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let mut by_title = Vec::new();
        for title in ["Delta", "Alpha", "Charlie", "Bravo"] {
            by_title.push((title, env.item(movie(title)).await));
        }
        by_title.sort_unstable();
        let ids: Vec<Uuid> = by_title.iter().map(|(_, id)| *id).collect();
        let rules = json!({"sort": {"field": "title", "direction": "asc"}});
        assert_eq!(query(&env, &rules).await, ids);
        assert_eq!(
            query_as(&env, None, &rules, Some(2), Some(1)).await,
            ids[1..3]
        );
        assert_eq!(query_as(&env, None, &rules, None, Some(3)).await, ids[3..]);
        assert_eq!(query_as(&env, None, &rules, None, Some(0)).await, ids);
    }
}

#[tokio::test]
async fn applies_sort_on_every_sort_field() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let zebra = env
            .item(
                movie("Zebra")
                    .year(1990)
                    .meta(json!({"vote_average": 5.5}))
                    .inserted("2026-11-01T00:00:00Z"),
            )
            .await;
        let apple = env
            .item(
                movie("Apple")
                    .year(2020)
                    .meta(json!({"vote_average": 8.25}))
                    .inserted("2026-11-20T00:00:00Z"),
            )
            .await;
        let mango = env
            .item(
                movie("Mango")
                    .year(2005)
                    .meta(json!({"vote_average": 7}))
                    .inserted("2026-11-10T00:00:00Z"),
            )
            .await;
        let cases = [
            ("title", "asc", vec![apple, mango, zebra]),
            ("title", "desc", vec![zebra, mango, apple]),
            ("year", "asc", vec![zebra, mango, apple]),
            ("year", "desc", vec![apple, mango, zebra]),
            ("added_date", "asc", vec![zebra, mango, apple]),
            ("added_date", "desc", vec![apple, mango, zebra]),
            ("rating", "asc", vec![zebra, mango, apple]),
            ("rating", "desc", vec![apple, mango, zebra]),
        ];
        for (field, direction, want) in cases {
            let rules = json!({"sort": {"field": field, "direction": direction}});
            assert_eq!(query(&env, &rules).await, want, "{field} {direction}");
        }
        // Without a direction the sort is ascending.
        let rules = json!({"sort": {"field": "title"}});
        assert_eq!(query(&env, &rules).await, vec![apple, mango, zebra]);
    }
}

#[tokio::test]
async fn rating_sort_runs_with_items_missing_a_rating() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.item(movie("Rated").meta(json!({"vote_average": 6.1})))
            .await;
        env.item(movie("Unrated")).await;
        env.item(movie("Empty").meta(json!({}))).await;
        for direction in ["asc", "desc"] {
            let rules = json!({"sort": {"field": "rating", "direction": direction}});
            assert_eq!(query(&env, &rules).await.len(), 3);
        }
    }
}

#[tokio::test]
async fn handles_json_text_input() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let m = env.item(movie("Test Movie")).await;
        env.item(show("Test Show")).await;
        let text = r#"{"match_type": "all", "conditions": [{"field": "type", "operator": "eq", "value": "movie"}]}"#;
        let svc = env.service();
        assert_eq!(
            svc.smart_ids(None, Some(text), None, None).await.unwrap(),
            vec![m]
        );
        assert_eq!(
            svc.smart_count(None, Some(r#"{"conditions": []}"#))
                .await
                .unwrap(),
            2
        );
    }
}

#[tokio::test]
async fn execute_count_counts_matching_items() {
    for backend in backends() {
        let env = Env::new(backend).await;
        for n in 0..3 {
            env.item(movie(&format!("Movie {n}"))).await;
        }
        for n in 0..2 {
            env.item(show(&format!("Show {n}"))).await;
        }
        assert_eq!(
            count(&env, None, &cond("type", "eq", json!("movie"))).await,
            3
        );
    }
}

#[tokio::test]
async fn execute_count_is_capped_by_rules_limit() {
    for backend in backends() {
        let env = Env::new(backend).await;
        for n in 0..5 {
            env.item(movie(&format!("Movie {n}"))).await;
        }
        assert_eq!(count(&env, None, &json!({"limit": 2})).await, 2);
        assert_eq!(count(&env, None, &json!({"limit": 50})).await, 5);
    }
}

#[tokio::test]
async fn preview_returns_a_limited_list() {
    for backend in backends() {
        let env = Env::new(backend).await;
        for n in 0..20 {
            env.item(movie(&format!("Movie {n}"))).await;
        }
        let rules = json!({"conditions": []});
        assert_eq!(query_as(&env, None, &rules, Some(5), None).await.len(), 5);
    }
}

#[tokio::test]
async fn unusable_rules_list_nothing_and_count_zero() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.item(movie("Anything").year(2020)).await;
        let svc = env.service();
        for text in [
            "not json",
            r#"{"match_type": "nope"}"#,
            r#"{"conditions": [{"field": "nope", "operator": "eq", "value": 1}]}"#,
            "[1]",
        ] {
            assert!(
                svc.smart_ids(None, Some(text), None, None)
                    .await
                    .unwrap()
                    .is_empty(),
                "{text}"
            );
            assert_eq!(
                svc.smart_count(None, Some(text)).await.unwrap(),
                0,
                "{text}"
            );
        }
    }
}

#[tokio::test]
async fn a_value_that_does_not_cast_lists_nothing_and_counts_zero() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.item(movie("Anything").year(2020)).await;
        // Validation accepts any number; Ecto cannot cast a float to the
        // integer `year` column and Elixir rescues the error.
        for rules in [
            cond("year", "eq", json!(2020.5)),
            cond("year", "in", json!([2020, 2021.5])),
            cond("year", "between", json!([2019.5, 2021])),
        ] {
            assert_eq!(validate(&rules), Ok(()));
            assert_eq!(
                compile(&rules, now()).unwrap_err(),
                RulesError::Cast,
                "{rules}"
            );
            assert!(query(&env, &rules).await.is_empty(), "{rules}");
            assert_eq!(count(&env, None, &rules).await, 0, "{rules}");
        }
        // A float against the JSON rating is no cast.
        assert_eq!(
            count(&env, None, &cond("metadata.vote_average", "lt", json!(9.5))).await,
            0
        );
    }
}

// -- scope filtering -----------------------------------------------------------

#[tokio::test]
async fn execute_query_excludes_items_outside_allowed_categories() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let cartoon = env.item(movie("Toon").category("cartoon_movie")).await;
        let thriller = env.item(movie("Thriller")).await;
        let scope = restricted(&["cartoon_movie"]);
        let rules = json!({"match_type": "all", "conditions": []});

        assert_eq!(
            query_as(&env, Some(&scope), &rules, None, None).await,
            vec![cartoon]
        );
        assert_eq!(
            sorted(query(&env, &rules).await),
            sorted(vec![cartoon, thriller])
        );
        assert_eq!(count(&env, Some(&scope), &rules).await, 1);
        assert_eq!(count(&env, None, &rules).await, 2);
        // preview/3
        assert_eq!(
            query_as(&env, Some(&scope), &rules, Some(10), None).await,
            vec![cartoon]
        );
    }
}

// -- metadata fields -----------------------------------------------------------

#[tokio::test]
async fn filters_by_vote_average() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let high = env
            .item(movie("High").meta(json!({"vote_average": 8.5})))
            .await;
        let low = env
            .item(movie("Low").meta(json!({"vote_average": 4.0})))
            .await;
        let seven = env
            .item(movie("Seven").meta(json!({"vote_average": 7})))
            .await;
        env.item(movie("Unrated").meta(json!({}))).await;
        let field = "metadata.vote_average";
        let cases: [(&str, Value, Vec<Uuid>); 7] = [
            ("gte", json!(7.0), vec![high, seven]),
            ("gt", json!(7), vec![high]),
            ("lte", json!(7), vec![low, seven]),
            ("lt", json!(7.0), vec![low]),
            ("eq", json!(7), vec![seven]),
            ("eq", json!(8.5), vec![high]),
            ("between", json!([5, 8.5]), vec![high, seven]),
        ];
        for (op, value, want) in cases {
            assert_eq!(
                sorted(query(&env, &cond(field, op, value.clone())).await),
                sorted(want),
                "{op} {value}"
            );
        }
    }
}

/// A pooled Postgres connection that prepared the filter for an integer must
/// not read the next decimal as an integer.
#[tokio::test]
async fn vote_average_integers_and_decimals_share_connections() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let rated = env
            .item(movie("Rated").meta(json!({"vote_average": 8.5})))
            .await;
        for _ in 0..40 {
            for (value, want) in [(json!(8), vec![]), (json!(8.5), vec![rated])] {
                let rules = cond("metadata.vote_average", "eq", value.clone());
                assert_eq!(query(&env, &rules).await, want, "{value}");
            }
        }
    }
}

#[tokio::test]
async fn filters_by_genres_contains_and_contains_any() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let action = env
            .item(movie("Action").meta(json!({"genres": ["Action", "Thriller"]})))
            .await;
        let comedy = env
            .item(movie("Comedy").meta(json!({"genres": ["Comedy"]})))
            .await;
        env.item(movie("None").meta(json!({}))).await;
        let field = "metadata.genres";
        assert_eq!(
            query(&env, &cond(field, "contains", json!("Action"))).await,
            vec![action]
        );
        // A whole genre name, not a substring of one.
        assert!(
            query(&env, &cond(field, "contains", json!("Act")))
                .await
                .is_empty()
        );
        assert_eq!(
            sorted(
                query(
                    &env,
                    &cond(field, "contains_any", json!(["Comedy", "Thriller"]))
                )
                .await
            ),
            sorted(vec![action, comedy])
        );
        assert!(
            query(&env, &cond(field, "contains_any", json!([])))
                .await
                .is_empty()
        );
    }
}

#[tokio::test]
async fn filters_by_original_language() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ja = env
            .item(movie("Japanese").meta(json!({"original_language": "ja"})))
            .await;
        let en = env
            .item(movie("English").meta(json!({"original_language": "en"})))
            .await;
        let ko = env
            .item(movie("Korean").meta(json!({"original_language": "ko"})))
            .await;
        let none = env.item(movie("Unknown").meta(json!({}))).await;
        let no_meta = env.item(movie("No Metadata")).await;
        let field = "metadata.original_language";
        assert_eq!(query(&env, &cond(field, "eq", json!("ja"))).await, vec![ja]);
        assert_eq!(
            sorted(query(&env, &cond(field, "in", json!(["ja", "ko"]))).await),
            sorted(vec![ja, ko])
        );
        // Items missing the field are not one of the excluded languages.
        assert_eq!(
            sorted(query(&env, &cond(field, "not_in", json!(["en"]))).await),
            sorted(vec![ja, ko, none, no_meta])
        );
        assert!(
            !query(&env, &cond(field, "not_in", json!(["en"])))
                .await
                .contains(&en)
        );
    }
}

#[tokio::test]
async fn filters_by_status_including_items_missing_it() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let returning = env
            .item(show("Returning").meta(json!({"status": "Returning Series"})))
            .await;
        let ended = env
            .item(show("Ended").meta(json!({"status": "Ended"})))
            .await;
        let none = env.item(show("Unknown").meta(json!({}))).await;
        let field = "metadata.status";
        assert_eq!(
            sorted(query(&env, &cond(field, "not_in", json!(["Ended"]))).await),
            sorted(vec![returning, none])
        );
        assert_eq!(
            query(&env, &cond(field, "eq", json!("Ended"))).await,
            vec![ended]
        );
        assert_eq!(
            query(&env, &cond(field, "in", json!(["Returning Series"]))).await,
            vec![returning]
        );
    }
}

// -- dates ---------------------------------------------------------------------

#[tokio::test]
async fn within_last_matches_items_inside_the_window_only() {
    for backend in backends() {
        let env = Env::new(backend).await;
        // The clock is 2026-12-01T12:00:00Z: the window starts 2026-11-01T12:00:00Z.
        let recent = env.item(movie("Copper Ridge")).await;
        let old = env
            .item(movie("Quiet Harvest").inserted("2026-09-02T12:00:00Z"))
            .await;
        let edge = env
            .item(movie("Edge").inserted("2026-11-01T12:00:00Z"))
            .await;
        let rules = cond("inserted_at", "within_last", json!(30));
        let ids = query(&env, &rules).await;
        assert_eq!(sorted(ids.clone()), sorted(vec![recent, edge]));
        assert!(!ids.contains(&old));

        // The window follows the clock.
        env.clock.advance(chrono::TimeDelta::days(1));
        assert_eq!(query(&env, &rules).await, vec![recent]);
    }
}

#[tokio::test]
async fn inserted_at_comparisons_use_iso_timestamps() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let early = env
            .item(movie("Early").inserted("2026-01-01T00:00:00Z"))
            .await;
        let late = env
            .item(movie("Late").inserted("2026-06-01T00:00:00Z"))
            .await;
        let field = "inserted_at";
        let at = json!("2026-03-01T00:00:00Z");
        assert_eq!(
            query(&env, &cond(field, "gte", at.clone())).await,
            vec![late]
        );
        assert_eq!(
            query(&env, &cond(field, "gt", at.clone())).await,
            vec![late]
        );
        assert_eq!(
            query(&env, &cond(field, "lte", at.clone())).await,
            vec![early]
        );
        assert_eq!(query(&env, &cond(field, "lt", at)).await, vec![early]);
        // An offset is honoured.
        assert_eq!(
            query(&env, &cond(field, "lt", json!("2026-01-01T03:00:00+02:00"))).await,
            vec![early]
        );
        assert!(
            query(&env, &cond(field, "lt", json!("2026-01-01T01:00:00+02:00")))
                .await
                .is_empty()
        );
        // Elixir's DateTime.from_iso8601 also takes a space separator, a
        // comma fraction and +HH / +HHMM offsets.
        assert_eq!(
            query(&env, &cond(field, "lt", json!("2026-01-01 03:00:00+02:00"))).await,
            vec![early]
        );
        assert_eq!(
            query(&env, &cond(field, "lt", json!("2026-01-01T03:00:00+0200"))).await,
            vec![early]
        );
        assert_eq!(
            query(
                &env,
                &cond(field, "gt", json!("2025-12-31T23:00:00,5+02:00"))
            )
            .await,
            vec![early, late]
        );
        // -00:00 is refused, so the condition falls back to true.
        assert_eq!(
            query(&env, &cond(field, "lt", json!("2026-01-01T00:00:00-00:00")))
                .await
                .len(),
            2
        );
    }
}

#[tokio::test]
async fn inserted_at_comparison_with_unparseable_value_matches_everything() {
    for backend in backends() {
        let env = Env::new(backend).await;
        env.item(movie("One")).await;
        env.item(movie("Two")).await;
        // `build_dynamic/3` falls back to `true` when the date does not parse.
        for value in [json!(42), json!("yesterday"), json!("2026-01-01")] {
            assert_eq!(
                query(&env, &cond("inserted_at", "gte", value.clone()))
                    .await
                    .len(),
                2,
                "{value}"
            );
        }
    }
}

#[test]
fn changeset_rules_check_requires_a_condition() {
    assert_eq!(
        rules::changeset_error(r#"{"conditions":[{"field":"year"}]}"#),
        None
    );
    assert_eq!(
        rules::changeset_error(r#"{"conditions":[]}"#),
        Some("smart collections require at least one rule condition")
    );
    assert_eq!(
        rules::changeset_error("{}"),
        Some("smart collections require at least one rule condition")
    );
    assert_eq!(rules::changeset_error("{bad"), Some("must be valid JSON"));
}
